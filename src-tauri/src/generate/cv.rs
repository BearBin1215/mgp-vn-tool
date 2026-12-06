//! 声优条目生成
//!
//! 先发送批评空间原始记录与首版代码，再查询角色页补齐内链；
//! 萌百查询失败时保留首版结果并返回警告。

use std::collections::{HashMap, HashSet};

use chrono::Datelike;
use indexmap::{IndexMap, IndexSet};
use serde::Serialize;
use tauri::ipc::Channel;

use super::{
    build_japanese_name_template, current_year, format_date_cn, load_article_map,
    split_detail_names, wrap_lj, ArticleMap, GenerationResult,
};
use crate::erogamescape::PENDING_SELL_DATE;
use crate::erogamescape::{self, CreatorInfo, CreatorWorks, GameConnection, GameRecord};
use crate::error::ToolError;
use crate::moegirl::query::{MoegirlQuery, PageInfo};
use crate::text::normalize_title_punctuation;

/// 角色内链补齐前的预览。
#[derive(Serialize)]
pub struct CvPreview<'a> {
    wikitext: &'a str,
    data: &'a CreatorWorks,
}

/// 声优条目生成命令
#[tauri::command]
pub async fn generate_cv(
    app: tauri::AppHandle,
    creator_id: u64,
    channel: Channel<CvPreview<'_>>,
) -> Result<GenerationResult, ToolError> {
    let works = erogamescape::do_query_creator_works(&app, creator_id).await?;
    let mut warnings = Vec::new();
    let (article_map, mut map_warnings) = load_article_map(&app);
    warnings.append(&mut map_warnings);

    // 没有出演与音乐记录时不生成条目
    if works.acting.is_empty() && works.music.is_empty() {
        return Ok(GenerationResult {
            wikitext: String::new(),
            warnings,
        });
    }

    let initial = generate_wikitext(&works, &article_map, None);
    let _ = channel.send(CvPreview {
        wikitext: &initial,
        data: &works,
    });

    // 收集角色名，查询页面信息用于内链与消歧义提示
    let char_names = collect_character_names(&works);
    let mut page_info: Option<HashMap<String, PageInfo>> = None;
    if !char_names.is_empty() {
        match MoegirlQuery::new(&app).await {
            Ok(query) => match query.page_info(&char_names).await {
                Ok(pages) => page_info = Some(pages),
                Err(error) => warnings.push(error),
            },
            Err(error) => warnings.push(error),
        }
    }

    let final_text = match &page_info {
        Some(pages) => generate_wikitext(&works, &article_map, Some(pages)),
        None => initial,
    };

    Ok(GenerationResult {
        wikitext: final_text,
        warnings,
    })
}

/// 汇总出演记录中的角色名（去重，保留出现顺序）
fn collect_character_names(works: &CreatorWorks) -> Vec<String> {
    works
        .acting
        .iter()
        .flat_map(|record| split_detail_names(&record.shubetu_detail_name))
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect()
}

/// 根据关联列表构建按 subject 游戏名分组的映射
fn build_connections_map(connections: &[GameConnection]) -> HashMap<String, Vec<GameConnection>> {
    let mut map: HashMap<String, Vec<GameConnection>> = HashMap::new();
    for connection in connections {
        map.entry(normalize_title_punctuation(&connection.subject_game_name))
            .or_default()
            .push(connection.clone());
    }
    map
}

/// 解析单个游戏的显示文本
///
/// 优先自身条目，其次关联原作条目（FD/追加篇/重制版 管道内链），否则返回格式化后的名称。
fn resolve_game_display(
    game_name: &str,
    article_map: &ArticleMap,
    connections: Option<&HashMap<String, Vec<GameConnection>>>,
    format_display: impl Fn(&str) -> String,
) -> String {
    let normalized = normalize_title_punctuation(game_name);
    if let Some(article) = article_map.get(&normalized) {
        return format!("[[{article}]]");
    }
    if let Some(connections) = connections {
        if let Some(list) = connections.get(&normalized) {
            for connection in list {
                if let Some(article) =
                    article_map.get(&normalize_title_punctuation(&connection.object_game_name))
                {
                    return format!("[[{article}|{}]]", format_display(game_name));
                }
            }
        }
    }
    format_display(game_name)
}

/// 根据音乐作品生成 wikitable
fn generate_music_wikitable(
    records: &[GameRecord],
    article_map: &ArticleMap,
    connections: Option<&HashMap<String, Vec<GameConnection>>>,
) -> String {
    if records.is_empty() {
        return String::new();
    }
    let mut sorted = records.to_vec();
    sorted.sort_by(|a, b| a.sell_day.cmp(&b.sell_day));

    let mut lines = vec![
        "{| class=\"wikitable\"".to_string(),
        "|-".to_string(),
        "! 标题 !! 时间 !! 备注".to_string(),
    ];
    for record in sorted {
        let song_name = wrap_lj(&record.shubetu_detail_name);
        let date = if record.sell_day == PENDING_SELL_DATE {
            "待定".to_string()
        } else {
            format_date_cn(Some(&record.sell_day))
        };
        let game_display = resolve_game_display(
            &record.game_name,
            article_map,
            connections,
            normalize_title_punctuation,
        );
        lines.push("|-".to_string());
        lines.push(format!("| {song_name} || {date} || 《{game_display}》"));
    }
    lines.push("|}".to_string());
    lines.join("\n")
}

/// 判断角色页分类是否属于角色相关分类（XX角色、XX姓、XX瞳、XX发）
fn is_character_category(category: &str) -> bool {
    ["角色", "姓", "瞳", "发"]
        .iter()
        .any(|suffix| category.ends_with(suffix))
}

/// 根据出演记录生成 wikitext
fn build_acting_wikitext(
    records: &[GameRecord],
    article_map: &ArticleMap,
    page_info: Option<&HashMap<String, PageInfo>>,
    connections: Option<&HashMap<String, Vec<GameConnection>>>,
) -> String {
    if records.is_empty() {
        return String::new();
    }
    let mut sorted: Vec<_> = records.iter().collect();
    sorted.sort_by(|a, b| a.sell_day.cmp(&b.sell_day));

    let mut years: IndexMap<String, Vec<&GameRecord>> = IndexMap::new();
    for record in sorted {
        let year = if record.sell_day == PENDING_SELL_DATE {
            "待定".to_owned()
        } else {
            record.sell_day.chars().take(4).collect()
        };
        years.entry(year).or_default().push(record);
    }
    years.sort_keys();

    let mut lines: Vec<String> = Vec::new();
    for (year, year_records) in years {
        let heading = if year == "待定" {
            "'''待定'''".to_string()
        } else {
            format!("'''{year}年'''")
        };
        lines.push(heading);

        let mut by_game: IndexMap<&str, Vec<&GameRecord>> = IndexMap::new();
        for record in year_records {
            by_game.entry(&record.game_name).or_default().push(record);
        }

        for (game_name, chars) in by_game {
            let game_display = resolve_game_display(game_name, article_map, connections, wrap_lj);
            let non_pc: Vec<_> = chars
                .iter()
                .map(|record| record.model.as_str())
                .filter(|platform| !matches!(*platform, "" | "Windows" | "PC"))
                .collect::<IndexSet<_>>()
                .into_iter()
                .collect();
            let platform_tag = if non_pc.is_empty() {
                String::new()
            } else {
                format!("（{}）", non_pc.join("、"))
            };

            // 展开并去重角色（同一记录可能含多个用顿号分隔的角色）
            let mut all_chars: Vec<(String, bool)> = Vec::new();
            for record in &chars {
                for (index, name) in split_detail_names(&record.shubetu_detail_name)
                    .into_iter()
                    .enumerate()
                {
                    // 主要角色加粗；同一记录配音多个角色时只给第一个加粗
                    all_chars.push((name, record.shubetu_detail == "1" && index == 0));
                }
            }
            let mut seen = HashSet::new();
            let all_chars: Vec<(String, bool)> = all_chars
                .into_iter()
                .filter(|(name, _)| seen.insert(name.clone()))
                .collect();

            let mut has_disambiguation = false;
            let char_parts: Vec<String> = all_chars
                .iter()
                .map(|(name, bold)| {
                    let bold = *bold;
                    let display = match page_info.and_then(|pages| pages.get(name)) {
                        None => wrap_lj(name),
                        Some(info) if info.is_disambiguation() => {
                            has_disambiguation = true;
                            name.clone()
                        }
                        Some(info) if info.page_id.is_some() => {
                            if info
                                .categories
                                .iter()
                                .any(|category| is_character_category(category))
                            {
                                format!("[[{}]]", info.title.as_str())
                            } else {
                                wrap_lj(name)
                            }
                        }
                        Some(_) => wrap_lj(name),
                    };
                    if bold {
                        format!("'''{display}'''")
                    } else {
                        display
                    }
                })
                .collect();

            let char_str = char_parts.join("、");
            let has_mixed = char_parts.iter().any(|part| part.starts_with("'''"))
                && char_parts.iter().any(|part| !part.starts_with("'''"));
            let mut notes = String::new();
            if has_mixed {
                // 同一游戏的角色列表中既有主要也有次要角色时提示人工确认
                notes.push_str("<!-- 第二个角色是否为主要角色可能需要手动确认 -->");
            }
            if has_disambiguation {
                notes.push_str("<!-- 角色名链接是消歧义页 -->");
            }
            lines.push(format!(
                "* {char_str}————《{game_display}》{platform_tag}{notes}"
            ));
        }

        lines.push(String::new());
    }

    lines.join("\n")
}

/// 从创作者信息生成外部链接列表
fn generate_external_links_wikitext(info: &CreatorInfo) -> String {
    let mut lines = Vec::new();
    if !info.url.is_empty() {
        lines.push(format!("* [{} 个人主页]", info.url));
    }
    if !info.twitter_username.is_empty() {
        lines.push(format!(
            "* [https://x.com/{} X（原twitter）]",
            info.twitter_username
        ));
    }
    if !info.pixiv.is_empty() {
        lines.push(format!(
            "* [https://www.pixiv.net/users/{} pixiv]",
            info.pixiv
        ));
    }
    if !info.blog.is_empty() {
        lines.push(format!("* [{} 个人博客]", info.blog));
    }
    lines.join("\n")
}

/// 年份解析，用于「长期关注及更新」模板
fn record_year(record: &GameRecord) -> Option<i32> {
    chrono::NaiveDate::parse_from_str(&record.sell_day, "%Y-%m-%d")
        .ok()
        .map(|date| date.year())
}

/// 组装声优条目完整 wikitext
fn generate_wikitext(
    works: &CreatorWorks,
    article_map: &ArticleMap,
    page_info: Option<&HashMap<String, PageInfo>>,
) -> String {
    let mut sections: Vec<String> = Vec::new();
    sections.push("{{欢迎编辑}}".to_string());

    // 长期关注及更新：最近 2 年内超过 3 部作品，且最近 1 年内至少 1 部
    let current = current_year();
    let count_recent = |years_ago: i32| {
        works
            .acting
            .iter()
            .chain(works.music.iter())
            .filter(|record| record_year(record).is_some_and(|year| year >= current - years_ago))
            .count()
    };
    if count_recent(2) > 3 && count_recent(1) >= 1 {
        sections.push("{{长期关注及更新}}".to_string());
    }

    let info = &works.creator_info;
    let connections = build_connections_map(&works.game_connections);
    let name_with_furigana = if info.furigana.is_empty() {
        info.name.clone()
    } else {
        build_japanese_name_template(&info.name, &info.furigana)
    };
    sections.extend([
        "{{声优信息".to_string(),
        format!("|姓名={name_with_furigana}"),
        "|image=".to_string(),
        "|图片信息=".to_string(),
        "|其它艺名=".to_string(),
        "|昵称=".to_string(),
        "|性别=女".to_string(),
        "|国籍=日本".to_string(),
        "|配演语言=日语".to_string(),
        "|出身地区=".to_string(),
        "|所属公司=".to_string(),
        "|出道角色=".to_string(),
        "|代表角色=".to_string(),
        "|本体=".to_string(),
        "}}".to_string(),
        format!(
            "'''{}'''是日本的女性声优，多从事[[成人游戏]]的配音工作。",
            info.name
        ),
        String::new(),
    ]);
    if !works.acting.is_empty() {
        sections.push("== 出演作品 ==".to_string());
        sections.push("主要角色以'''粗体'''显示。".to_string());
        sections.push(String::new());
        sections.push("=== 游戏 ===".to_string());
        sections.push(build_acting_wikitext(
            &works.acting,
            article_map,
            page_info,
            Some(&connections),
        ));
    }

    let music_text = generate_music_wikitable(&works.music, article_map, Some(&connections));
    if !music_text.is_empty() {
        sections.push("== 音乐作品 ==".to_string());
        sections.push(music_text);
    }

    sections.push(String::new());
    sections.push("{{R-18作品声优索引|女}}".to_string());
    sections.push(String::new());
    sections.push("== 注释及外部链接 ==".to_string());
    sections.push("<references />".to_string());
    let external_links = generate_external_links_wikitext(info);
    if !external_links.is_empty() {
        sections.push(external_links);
    }

    sections.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{generate_wikitext, CvPreview};
    use crate::erogamescape::{CreatorInfo, CreatorWorks, GameRecord};

    fn record(game: &str, detail_name: &str, sell_day: &str) -> GameRecord {
        GameRecord {
            shubetu_detail: "1".to_string(),
            shubetu_detail_name: detail_name.to_string(),
            game_name: game.to_string(),
            sell_day: sell_day.to_string(),
            model: "PC".to_string(),
        }
    }

    #[test]
    fn generates_cv_wikitext() {
        let works = CreatorWorks {
            acting: vec![
                record("ゲームA", "角色甲", "2016-09-30"),
                record("ゲームA", "角色乙", "2016-09-30"),
                record("ゲームB", "角色丙", "2050-01-01"),
            ],
            music: Vec::new(),
            creator_info: CreatorInfo {
                name: "水桂".to_string(),
                furigana: "ミズカツ".to_string(),
                url: String::new(),
                twitter_username: String::new(),
                blog: String::new(),
                pixiv: String::new(),
            },
            game_connections: Vec::new(),
        };
        let wikitext = generate_wikitext(&works, &Default::default(), None);
        assert_eq!(
            wikitext,
            include_str!("fixtures/cv.wiki").trim_end_matches('\n')
        );
        let preview = serde_json::to_value(CvPreview {
            wikitext: &wikitext,
            data: &works,
        })
        .unwrap();
        assert_eq!(preview["data"]["acting"][0]["gameName"], "ゲームA");
        assert_eq!(preview["data"]["gameConnections"], serde_json::json!([]));
        assert!(preview["data"].get("creatorInfo").is_none());
    }
}
