//! 条目生成：会社、声优与作品页面
//!
//! 生成流程在 Rust 内完成数据查询、匹配与 wikitext 渲染，前端只提交业务输入并展示结果；
//! 声优与作品通过 Tauri `Channel` 接收中间预览，最终文本以 `invoke` 返回值为准。

pub(crate) mod company;
pub(crate) mod cv;
mod platform;
pub(crate) mod work;

use std::collections::HashMap;

use chrono::Datelike;

use crate::articles::Article;
use crate::error::ToolError;

use crate::text::normalize_title_punctuation;
use serde::Serialize;

/// 生成结果包含可用的文本以及各数据源的降级原因。
#[derive(Serialize)]
pub struct GenerationResult {
    wikitext: String,
    warnings: Vec<ToolError>,
}

/// 文本是否包含假名
pub(crate) fn has_kana(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{3041}'..='\u{3096}').contains(&c) || ('\u{30a1}'..='\u{30f6}').contains(&c))
}

/// 包含假名的文本包装为 `{{lj|...}}`，同时统一全角标点
pub(crate) fn wrap_lj(text: &str) -> String {
    let normalized = normalize_title_punctuation(text);
    if has_kana(text) {
        format!("{{{{lj|{normalized}}}}}")
    } else {
        normalized
    }
}

/// 将 `YYYY-MM-DD` 格式化为 `YYYY年M月D日`；空值返回空字符串，无效日期原样返回
pub(crate) fn format_date_cn(date: Option<&str>) -> String {
    let Some(date) = date.filter(|date| !date.is_empty()) else {
        return String::new();
    };
    match chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") {
        Ok(parsed) => format!("{}年{}月{}日", parsed.year(), parsed.month(), parsed.day()),
        Err(_) => date.to_string(),
    }
}

/// 去除空白后按顿号拆分角色名或歌曲名，过滤空项
pub(crate) fn split_detail_names(value: &str) -> Vec<String> {
    let normalized: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    normalized
        .split('、')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// 片假名转平假名
fn kata_to_hira(text: &str) -> String {
    text.chars()
        .map(|c| {
            if ('\u{30a1}'..='\u{30f6}').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

/// 是否为汉字（含「々」「〇」）
fn is_kanji(c: char) -> bool {
    ('々'..='〇').contains(&c) || ('㐀'..='鿿').contains(&c)
}

/// 生成 `{{日本人名}}` 模板
///
/// 批评空间返回的假名不带空格：当声优名为「汉字姓＋假名名」时，
/// 按最后一个汉字切出假名尾缀，再从假名中剥离姓的读音；其余情况退化为
/// `{{日本人名|姓名|假名}}`。
pub(crate) fn build_japanese_name_template(name: &str, furigana: &str) -> String {
    let hira = kata_to_hira(furigana);
    let chars: Vec<char> = name.chars().collect();
    if let Some(last_kanji) = chars.iter().rposition(|c| is_kanji(*c)) {
        if last_kanji < chars.len() - 1 {
            let surname: String = chars[..=last_kanji].iter().collect();
            let given_kana = kata_to_hira(&chars[last_kanji + 1..].iter().collect::<String>());
            let hira_len = hira.chars().count();
            let given_len = given_kana.chars().count();
            if !given_kana.is_empty() && hira.ends_with(&given_kana) && hira_len > given_len {
                let surname_reading: String = hira.chars().take(hira_len - given_len).collect();
                return format!("{{{{日本人名|{surname}|{surname_reading}|{given_kana}}}}}");
            }
        }
    }
    format!("{{{{日本人名|{name}|{hira}}}}}")
}

/// 游戏名到条目名的映射，键经标点归一化
pub(crate) type ArticleMap = HashMap<String, String>;

/// 构建批评空间游戏名到条目名的映射
///
/// 跳过重定向页，以原名、条目名与各重定向名为键指向条目标题。
pub(crate) fn build_game_article_map(articles: &[Article]) -> ArticleMap {
    let mut map = ArticleMap::new();
    for article in articles {
        if article.redirect.is_some() {
            continue;
        }
        map.insert(
            normalize_title_punctuation(&article.ja),
            article.title.clone(),
        );
        map.insert(
            normalize_title_punctuation(&article.title),
            article.title.clone(),
        );
        for redirect in &article.redirects {
            map.insert(normalize_title_punctuation(redirect), article.title.clone());
        }
    }
    map
}

/// 读取条目快照并构建映射；缓存为空时仍可生成，读取出错时返回警告并跳过本地匹配
pub(crate) fn load_article_map(app: &tauri::AppHandle) -> (ArticleMap, Vec<ToolError>) {
    match crate::articles::read_snapshot(app) {
        Ok(snapshot) => (build_game_article_map(&snapshot.articles), Vec::new()),
        Err(error) => (ArticleMap::new(), vec![error]),
    }
}

/// 当前年份（本地时区），用于判断「长期关注及更新」模板
pub(crate) fn current_year() -> i32 {
    chrono::Local::now().year()
}

#[cfg(test)]
mod tests {
    use super::platform::{platform_category, platform_label, platform_link};
    use super::{
        build_game_article_map, build_japanese_name_template, format_date_cn,
        normalize_title_punctuation, wrap_lj,
    };
    use crate::articles::Article;

    /// 标点归一化与假名包装
    #[test]
    fn normalizes_punctuation_and_wrap() {
        assert_eq!(
            normalize_title_punctuation("Attack! Really?"),
            "Attack！ Really？"
        );
        assert_eq!(wrap_lj("あ!"), "{{lj|あ！}}");
        assert_eq!(wrap_lj("中文"), "中文");
    }

    /// 日期格式化与无效日期回退
    #[test]
    fn formats_dates() {
        assert_eq!(format_date_cn(Some("2016-09-30")), "2016年9月30日");
        assert_eq!(format_date_cn(Some("")), "");
        assert_eq!(format_date_cn(None), "");
        assert_eq!(format_date_cn(Some("未知")), "未知");
    }

    /// 日本人名模板按汉字姓＋假名名拆分
    #[test]
    fn builds_japanese_name_template() {
        assert_eq!(
            build_japanese_name_template("天季ひより", "アマキヒヨリ"),
            "{{日本人名|天季|あまき|ひより}}"
        );
        assert_eq!(
            build_japanese_name_template("水桂", "ミズカツ"),
            "{{日本人名|水桂|みずかつ}}"
        );
    }

    /// 平台定义覆盖显示名、内链与分类
    #[test]
    fn maps_platforms() {
        assert_eq!(platform_label("PSV"), "PlayStation Vita");
        assert_eq!(platform_label("未知平台"), "未知平台");
        assert_eq!(platform_link("PC"), "Windows");
        assert_eq!(platform_link("NS"), "[[Nintendo Switch]]");
        assert_eq!(platform_link("XB"), "[[Xbox娘|Xbox]]");
        assert_eq!(platform_category("MCD"), None);
        assert_eq!(platform_category("PC"), Some("Windows".to_string()));
        assert_eq!(platform_category("未知平台"), None);
    }

    /// 条目映射跳过重定向页，键经过标点归一化
    #[test]
    fn builds_article_map() {
        let articles = [
            Article {
                ja: "ゲーム!".to_string(),
                title: "游戏!".to_string(),
                brand: String::new(),
                release_date: String::new(),
                creation_date: String::new(),
                categories: Vec::new(),
                redirect: None,
                redirects: vec!["旧名".to_string()],
            },
            Article {
                ja: "重定向页".to_string(),
                title: "重定向页".to_string(),
                brand: String::new(),
                release_date: String::new(),
                creation_date: String::new(),
                categories: Vec::new(),
                redirect: Some("游戏".to_string()),
                redirects: Vec::new(),
            },
        ];
        let map = build_game_article_map(&articles);
        assert_eq!(map.get("游戏！").map(String::as_str), Some("游戏!"));
        assert_eq!(map.get("旧名").map(String::as_str), Some("游戏!"));
        assert!(!map.contains_key("重定向页"));
    }
}
