//! 根据作品资料与萌百页面信息生成 wikitext。

use std::collections::HashMap;

use indexmap::{IndexMap, IndexSet};

use crate::erogamescape::{music::MusicCreatorDetail, StaffRecord, WorkDetail, PENDING_SELL_DATE};
use crate::moegirl::query::PageMap;
use crate::text::normalize_title_punctuation;

use super::super::platform::{platform_category, platform_link};
use super::super::{format_date_cn, has_kana, split_detail_names, wrap_lj};

/// 制作组织有效分类：内链解析时仅采纳属于这些分类的页面
const VALID_BRAND_CATEGORIES: &[&str] =
    &["Galgame公司", "日本游戏制作组织", "BL游戏公司", "同人社团"];

/// 声优有效分类
const VALID_VOICE_ACTOR_CATEGORIES: &[&str] = &["配音演员", "R-18作品配音演员"];

/// 音乐相关人员（歌手/作词/作曲/编曲）内链解析的有效分类
const MUSIC_CATEGORIES: &[&str] = &["作曲家", "作词家", "歌手", "音乐人"];

/// 标准音乐分类到中文标签的映射
fn music_category_label(category: &str) -> Option<&'static str> {
    match category {
        "OP" => Some("片头曲"),
        "ED" => Some("片尾曲"),
        "挿入歌" => Some("插曲"),
        "キャラソン" => Some("角色歌"),
        _ => None,
    }
}

/// STAFF 职种内链解析的有效分类；空数组表示不检查分类，页面存在即加内链
fn staff_categories(shubetu: &str) -> &'static [&'static str] {
    match shubetu {
        // 原画 / SD原画
        "1" => &["插画家", "原画师", "漫画家"],
        // 编剧
        "2" => &["编剧", "作家"],
        // 音乐
        "3" => MUSIC_CATEGORIES,
        // 其他职种
        _ => &[],
    }
}

/// 收集需要查询页面信息的名称：制作组织、声优、STAFF、曲名与会社大家族模板
pub(super) fn collect_page_names(detail: &WorkDetail, music: &[MusicEntry<'_>]) -> Vec<String> {
    let mut names = IndexSet::new();
    names.insert(detail.brand.clone());
    names.extend(detail.transplants.iter().map(|row| row.brand.clone()));
    for staff in &detail.staff {
        match staff.shubetu.as_str() {
            "5" => {
                names.insert(staff.name.clone());
            }
            "1" | "2" | "3" | "6" => {
                names.insert(parse_staff_name(&staff.name));
            }
            _ => {}
        }
    }
    names.extend(music.iter().map(|song| song.name.clone()));
    if !detail.brand.is_empty() {
        names.insert(format!("Template:{}", detail.brand));
    }
    names.into_iter().filter(|name| !name.is_empty()).collect()
}

/// 按萌百页面信息返回规范标题
fn resolve_title(title: &str, pages: Option<&PageMap>, categories: &[&str]) -> String {
    if title.is_empty() {
        return String::new();
    }
    if let Some(info) = pages.and_then(|pages| pages.get(title)) {
        let category_match = categories.is_empty()
            || info
                .categories
                .iter()
                .any(|category| categories.contains(&category.as_str()));
        if info.page_id.is_some() && category_match {
            return info.title.as_str().to_string();
        }
    }
    title.to_string()
}

/// 固定添加内链（不管页面是否存在）
fn resolve_internal_link(title: &str, pages: Option<&PageMap>, categories: &[&str]) -> String {
    if title.is_empty() {
        return String::new();
    }
    format!("[[{}]]", resolve_title(title, pages, categories))
}

/// 按页面信息可选添加内链；页面不存在或分类不匹配时仅返回包装后的显示文本
fn resolve_optional_internal_link(
    title: &str,
    pages: Option<&PageMap>,
    categories: &[&str],
) -> String {
    let info = match pages.and_then(|pages| pages.get(title)) {
        Some(info) => info,
        None => return wrap_lj(title),
    };
    if info.page_id.is_none() {
        return wrap_lj(title);
    }
    if !categories.is_empty()
        && !info
            .categories
            .iter()
            .any(|category| categories.contains(&category.as_str()))
    {
        return wrap_lj(title);
    }
    format!("[[{}]]", info.title.as_str())
}

/// 生成发行商字段文本：原作制作组织在前，移植版按制作组织分组列出平台代码
fn build_publisher_text(detail: &WorkDetail, pages: Option<&PageMap>) -> String {
    let mut parts = vec![resolve_internal_link(
        &detail.brand,
        pages,
        VALID_BRAND_CATEGORIES,
    )];
    let mut port_brands: IndexMap<&str, IndexSet<&str>> = IndexMap::new();
    for transplant in detail
        .transplants
        .iter()
        .filter(|row| !row.brand.is_empty() && row.brand != detail.brand)
    {
        let codes = port_brands.entry(transplant.brand.as_str()).or_default();
        if !transplant.model.is_empty() {
            codes.insert(transplant.model.as_str());
        }
    }
    for (brand, codes) in port_brands {
        parts.push(format!(
            "{}（{}）",
            resolve_internal_link(brand, pages, VALID_BRAND_CATEGORIES),
            codes.into_iter().collect::<Vec<_>>().join("、")
        ));
    }
    parts.join("<br>")
}

/// 格式化发售日期，待定哨兵值显示为「待定」
fn format_sell_day(sellday: &str) -> String {
    if sellday.is_empty() || sellday == PENDING_SELL_DATE {
        return "待定".to_string();
    }
    format_date_cn(Some(sellday))
}

/// 生成发行时间字段文本：原作发售日在前，移植版各带平台代码
fn build_release_date_text(detail: &WorkDetail) -> String {
    let mut entries: Vec<(&str, Option<&str>)> = vec![(detail.sellday.as_str(), None)];
    entries.extend(
        detail
            .transplants
            .iter()
            .filter(|t| !t.sellday.is_empty() && t.sellday != PENDING_SELL_DATE)
            .map(|t| (t.sellday.as_str(), Some(t.model.as_str()))),
    );
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries
        .into_iter()
        .map(|(date, model)| match model {
            Some(model) => format!("{}（{model}）", format_sell_day(date)),
            None => format_sell_day(date),
        })
        .collect::<Vec<_>>()
        .join("<br>")
}

/// 生成序言中各移植版的发行说明行
fn build_publisher_lines(detail: &WorkDetail, pages: Option<&PageMap>) -> String {
    let mut groups: IndexMap<(&str, &str), IndexSet<&str>> = IndexMap::new();
    for transplant in detail
        .transplants
        .iter()
        .filter(|row| !row.model.is_empty() && !row.brand.is_empty())
    {
        groups
            .entry((&transplant.brand, &transplant.sellday))
            .or_default()
            .insert(&transplant.model);
    }
    if groups.is_empty() {
        return String::new();
    }
    groups.sort_by(|(_, left), _, (_, right), _| left.cmp(right));
    let sentences: Vec<String> = groups
        .into_iter()
        .map(|((brand, sellday), codes)| {
            let brand_link = resolve_internal_link(brand, pages, VALID_BRAND_CATEGORIES);
            let head = format!(
                "{}版由{brand_link}代理",
                codes.into_iter().collect::<Vec<_>>().join("、")
            );
            if sellday.is_empty() || sellday == PENDING_SELL_DATE {
                head
            } else {
                format!("{head}，于{}发行", format_sell_day(sellday))
            }
        })
        .collect();
    format!("\n{}。\n", sentences.join("；"))
}

/// 生成 Video Game Infobox 段
fn build_infobox(detail: &WorkDetail, article_name: &str, pages: Option<&PageMap>) -> String {
    let mut platforms: Vec<String> = Vec::new();
    let mut push_platform = |model: &str| {
        let mapped = platform_link(model);
        if !mapped.is_empty() && !platforms.contains(&mapped) {
            platforms.push(mapped);
        }
    };
    push_platform(&detail.model);
    for transplant in &detail.transplants {
        push_platform(&transplant.model);
    }

    let sequel_text = detail
        .sequels
        .iter()
        .map(|sequel| normalize_title_punctuation(sequel))
        .collect::<Vec<_>>()
        .join("<br>");

    [
        "{{Video Game Infobox".to_string(),
        format!("|标题         = {article_name}"),
        "|image        =".to_string(),
        "|图片大小     =".to_string(),
        "|图片信息     =".to_string(),
        "|tabs         =".to_string(),
        format!("|原名         = {}", wrap_lj(&detail.gamename)),
        "|官方译名     =".to_string(),
        "|常用译名     =".to_string(),
        "|类型         = [[ADV]]".to_string(),
        format!("|平台         = {}", platforms.join("<br>")),
        "|分级         =".to_string(),
        "|适龄提示     =".to_string(),
        format!(
            "|开发         = {}",
            resolve_internal_link(&detail.brand, pages, VALID_BRAND_CATEGORIES)
        ),
        format!(
            "|发行         = {}<!-- 不一定和开发相同 -->",
            build_publisher_text(detail, pages)
        ),
        "|总监         =".to_string(),
        "|制作人       =".to_string(),
        "|设计师       =".to_string(),
        "|角色设计     =".to_string(),
        "|编剧         =".to_string(),
        "|程序         =".to_string(),
        "|美工         =".to_string(),
        "|音乐         =".to_string(),
        "|引擎         =".to_string(),
        format!("|发行时间     = {}", build_release_date_text(detail)),
        "|改编载体     =".to_string(),
        format!("|相关作品     = {sequel_text}")
            .trim_end()
            .to_owned(),
        "}}".to_string(),
    ]
    .join("\n")
}

/// 拆分创作者名的主名：`主名(别名1、别名2)` 取括号前部分
fn parse_staff_name(name: &str) -> String {
    let trimmed = name.trim();
    if let Some(open) = trimmed.find('(') {
        if trimmed.ends_with(')') {
            let main = trimmed[..open].trim();
            if !main.is_empty() {
                return main.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// 从歌手记录的细分名解析分类标签与曲名
fn parse_music_staff_name(detail_name: &str) -> ParsedMusicName {
    let Some((raw_category, song_name)) = split_bracketed(detail_name) else {
        return ParsedMusicName {
            category_label: String::new(),
            song_name: detail_name.to_string(),
        };
    };
    let category = raw_category.strip_suffix('曲').unwrap_or(&raw_category);
    if let Some(label) = music_category_label(category) {
        return ParsedMusicName {
            category_label: label.to_string(),
            song_name: song_name.to_string(),
        };
    }
    ParsedMusicName {
        category_label: category.to_string(),
        song_name: song_name.to_string(),
    }
}

/// 按最后一个「」拆分分类前缀与曲名
fn split_bracketed(value: &str) -> Option<(String, String)> {
    let open = value.rfind('「')?;
    let category = &value[..open];
    let song = value[open + '「'.len_utf8()..].strip_suffix('」')?;
    if category.is_empty() || song.is_empty() {
        return None;
    }
    Some((category.to_string(), song.to_string()))
}

/// 解析后的音乐记录名称
struct ParsedMusicName {
    category_label: String,
    song_name: String,
}

/// 批评空间职种表中的曲名、分类和歌手。
pub(super) struct MusicEntry<'a> {
    category_label: String,
    name: String,
    singers: Vec<&'a str>,
}

/// 每首曲目保留首条记录的分类，并按出现顺序汇总歌手。
pub(super) fn collect_music(staff: &[StaffRecord]) -> Vec<MusicEntry<'_>> {
    let mut songs: IndexMap<String, MusicEntry<'_>> = IndexMap::new();
    for record in staff.iter().filter(|record| record.shubetu == "6") {
        let parsed = parse_music_staff_name(&record.shubetu_detail_name);
        let entry = songs
            .entry(parsed.song_name.clone())
            .or_insert_with(|| MusicEntry {
                category_label: parsed.category_label,
                name: parsed.song_name,
                singers: Vec::new(),
            });
        entry.singers.push(&record.name);
    }
    songs.into_values().collect()
}

/// 将多个音乐相关人员名各自解析内链后用顿号连接
fn join_music_names<'a>(names: impl Iterator<Item = &'a str>, pages: Option<&PageMap>) -> String {
    names
        .map(|name| {
            resolve_optional_internal_link(&parse_staff_name(name), pages, MUSIC_CATEGORIES)
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// 生成相关音乐章节
fn build_music(
    entries: &[MusicEntry<'_>],
    pages: Option<&PageMap>,
    details: Option<&[MusicCreatorDetail]>,
) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut lines = vec!["== 相关音乐 ==".to_string()];

    // 按分类标签分组，保持原始顺序
    let mut creators_by_song = HashMap::new();
    for entry in details.into_iter().flatten() {
        creators_by_song
            .entry(entry.song_name.as_str())
            .or_insert(entry);
    }
    let mut groups: IndexMap<&str, Vec<&MusicEntry<'_>>> = IndexMap::new();
    for entry in entries {
        let label = if entry.category_label.is_empty() {
            "其他"
        } else {
            &entry.category_label
        };
        groups.entry(label).or_default().push(entry);
    }

    for (label, items) in groups {
        for entry in items {
            // 曲名内链：页面存在且分类含「音乐」时添加
            let song_link = match pages.and_then(|pages| pages.get(&entry.name)) {
                Some(info)
                    if info.page_id.is_some()
                        && info.categories.iter().any(|c| c.contains("音乐")) =>
                {
                    format!("[[{}]]", info.title.as_str())
                }
                _ => wrap_lj(&entry.name),
            };
            lines.push(format!("* {label}《{song_link}》"));
            // 演唱优先用 music.php 详情的歌手名
            let creators = creators_by_song.get(entry.name.as_str());
            let singers = match creators {
                Some(detail) => join_music_names(detail.singer.iter().map(String::as_str), pages),
                None => join_music_names(entry.singers.iter().copied(), pages),
            };
            lines.push(format!(":演唱：{singers}"));
            if let Some(creators) = creators {
                if !creators.composer.is_empty() {
                    lines.push(format!(
                        ":作曲：{}",
                        join_music_names(creators.composer.iter().map(String::as_str), pages)
                    ));
                }
                if !creators.lyricist.is_empty() {
                    lines.push(format!(
                        ":作词：{}",
                        join_music_names(creators.lyricist.iter().map(String::as_str), pages)
                    ));
                }
                if !creators.arranger.is_empty() {
                    lines.push(format!(
                        ":编曲：{}",
                        join_music_names(creators.arranger.iter().map(String::as_str), pages)
                    ));
                }
            }
            // 已请求 music.php 但失败或未匹配到时加注释提示
            if details.is_some() && creators.is_none() {
                lines.push("<!-- 作曲、作词信息获取失败 -->".to_string());
            }
            lines.push(String::new());
        }
    }

    lines.join("\n")
}

/// 生成注释及外部链接章节的外部链接行
fn build_external_links(detail: &WorkDetail) -> Vec<String> {
    let mut links = Vec::new();
    if !detail.shoukai.is_empty() {
        links.push(format!("* [{} 官方网站]", detail.shoukai));
    }
    if !detail.dlsite_id.is_empty() {
        let domain = if detail.dlsite_domain.is_empty() {
            "maniax"
        } else {
            detail.dlsite_domain.as_str()
        };
        links.push(format!(
            "* [https://www.dlsite.com/{domain}/work/=/product_id/{}.html DLsite作品页面]",
            detail.dlsite_id
        ));
    }
    if !detail.twitter.is_empty() {
        links.push(format!(
            "* [https://x.com/{} 作品X（原twitter）]",
            detail.twitter
        ));
    }
    links
}

/// 生成制作组织分类行
fn build_brand_categories(detail: &WorkDetail, pages: Option<&PageMap>) -> String {
    let title = resolve_title(&detail.brand, pages, VALID_BRAND_CATEGORIES);
    if title.is_empty() {
        String::new()
    } else {
        format!("[[分类:{title}作品]]")
    }
}

/// 生成平台分类行（多个 `[[分类:XX游戏]]` 同行拼接）
fn build_platform_categories(detail: &WorkDetail) -> String {
    let mut categories: Vec<String> = Vec::new();
    let mut push_category = |model: &str| {
        if let Some(name) = platform_category(model) {
            if !name.is_empty() && !categories.contains(&name) {
                categories.push(name);
            }
        }
    };
    push_category(&detail.model);
    for transplant in &detail.transplants {
        push_category(&transplant.model);
    }
    categories
        .into_iter()
        .map(|category| format!("[[分类:{category}游戏]]"))
        .collect()
}

/// 生成完整作品条目 wikitext
pub(super) fn generate_wikitext(
    detail: &WorkDetail,
    article_name: &str,
    pages: Option<&PageMap>,
    music: &[MusicEntry<'_>],
    music_details: Option<&[MusicCreatorDetail]>,
) -> String {
    let mut sections: Vec<String> = Vec::new();

    let publisher_lines = build_publisher_lines(detail, pages);
    let cast_text = build_cast(detail, pages);
    let staff_text = build_staff(detail, pages);
    let music_text = build_music(music, pages, music_details);
    let external_links = build_external_links(detail);
    let platform_categories = build_platform_categories(detail);
    let brand_categories = build_brand_categories(detail, pages);
    const FAMILY_TEMPLATE_MISSING: &str = "<!-- 未获取到对应会社的大家族模板，需要手动确认 -->";
    let family_template = resolve_family_template(&detail.brand, pages)
        .unwrap_or_else(|| FAMILY_TEMPLATE_MISSING.to_string());

    sections.push("{{欢迎编辑}}".to_string());
    sections.push(build_infobox(detail, article_name, pages));
    sections.push(String::new());
    sections.push(
        "{{Cquote|<!-- 此处填入官网首页的引言，添加与否视需要而定，不需要则删除此行。 -->}}"
            .to_string(),
    );
    sections.push(String::new());

    // 一句话介绍：仅原名含假名且与条目名不同时追加 {{lang-ja}}
    let lang_ja_part = if has_kana(&detail.gamename) && article_name != detail.gamename {
        format!("（{{{{lang-ja|'''{}'''}}}}）", detail.gamename)
    } else {
        String::new()
    };
    sections.push(format!(
        "《'''{}'''》{lang_ja_part}是由{}制作发行的一款恋爱[[冒险游戏]]，于{}发售。",
        wrap_lj(article_name),
        resolve_internal_link(&detail.brand, pages, VALID_BRAND_CATEGORIES),
        format_sell_day(&detail.sellday)
    ));
    sections.push(publisher_lines);

    sections.push("== 简介 ==".to_string());
    sections.push("<!-- 此处通常记录 官方 所介绍的剧情简介".to_string());
    sections.push(String::new());
    sections.push("也可以另外介绍作品的其他相关内容，如作品的地位等。 -->".to_string());
    sections.push(String::new());

    if cast_text.is_empty() {
        sections.push("== CAST ==".to_string());
        sections.push("<!-- 未获取到声优信息，需要自行确认 -->".to_string());
    } else {
        sections.push(cast_text);
    }
    sections.push(String::new());

    if staff_text.is_empty() {
        sections.push("== STAFF ==".to_string());
        sections.push("<!-- 未获取到制作人员信息，需要自行确认 -->".to_string());
    } else {
        sections.push(staff_text);
    }
    sections.push(String::new());

    if music_text.is_empty() {
        sections.push("== 相关音乐 ==".to_string());
        sections.push("* 片头曲：".to_string());
        sections.push(":演唱：".to_string());
        sections.push(":编曲：".to_string());
        sections.push(":作词：".to_string());
        sections.push(String::new());
        sections.push("* 片尾曲：".to_string());
        sections.push(":演唱：".to_string());
        sections.push(":作曲：".to_string());
        sections.push(":作词：".to_string());
        sections.push(String::new());
        sections.push("* 插曲：".to_string());
        sections.push(":演唱：".to_string());
        sections.push(":作曲：".to_string());
        sections.push(":作词：".to_string());
        sections.push(String::new());
    } else {
        sections.push(music_text);
    }

    sections.push("== 衍生作品 ==".to_string());
    sections.push(String::new());
    sections.push(String::new());
    sections.push("== 评价 ==".to_string());
    sections.push(String::new());
    sections.push(String::new());
    sections.push(family_template);
    sections.push(String::new());
    sections.push("== 注释及外部链接 ==".to_string());
    sections.push("<references />".to_string());
    if external_links.is_empty() {
        sections.push("<!-- 未获取到官网链接 -->".to_string());
    } else {
        sections.extend(external_links);
    }
    sections.push(String::new());
    sections.push("[[分类:日本游戏作品]]".to_string());
    if platform_categories.is_empty() {
        sections.push("<!-- 未获取到操作系统/平台信息 -->".to_string());
    } else {
        sections.push(platform_categories);
    }
    if brand_categories.is_empty() {
        sections.push("<!-- 未获取到制作组织信息 -->".to_string());
    } else {
        sections.push(brand_categories);
    }
    sections.push(format!("[[分类:{article_name}|*]]"));
    sections.push("<!-- 类型分类 -->".to_string());
    sections.push("<!-- 题材分类 -->".to_string());

    sections.join("\n")
}

/// 解析大家族模板：`Template:{name}` 存在时返回 `{{name}}`
fn resolve_family_template(name: &str, pages: Option<&PageMap>) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let info = pages?.get(&format!("Template:{name}"))?;
    info.page_id.is_some().then(|| format!("{{{{{name}}}}}"))
}

/// 生成 CAST 章节
fn build_cast(detail: &WorkDetail, pages: Option<&PageMap>) -> String {
    let cast: Vec<&StaffRecord> = detail
        .staff
        .iter()
        .filter(|staff| staff.shubetu == "5")
        .collect();
    if cast.is_empty() {
        return String::new();
    }

    // 角色名缺失的声优单独收集，其余按担当区分排序：1 主要、2 次要、3 其他
    let mut sorted: Vec<&StaffRecord> = cast
        .iter()
        .copied()
        .filter(|staff| !staff.shubetu_detail_name.is_empty())
        .collect();
    sorted.sort_by_key(|staff| staff.shubetu_detail.parse::<i64>().unwrap_or(4));
    let mut lines: Vec<String> = sorted
        .iter()
        .map(|staff| {
            let va_link = resolve_internal_link(&staff.name, pages, VALID_VOICE_ACTOR_CATEGORIES);
            let characters: Vec<String> = split_detail_names(&staff.shubetu_detail_name)
                .into_iter()
                .map(|character| format!("[[{character}]]"))
                .collect();
            format!("* {}：{va_link}", characters.join("、"))
        })
        .collect();

    let others: Vec<&StaffRecord> = cast
        .iter()
        .copied()
        .filter(|staff| staff.shubetu_detail_name.is_empty())
        .collect();
    if !others.is_empty() {
        let va_links = others
            .iter()
            .map(|staff| resolve_internal_link(&staff.name, pages, VALID_VOICE_ACTOR_CATEGORIES))
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("* 其他：{va_links}"));
    }

    let mut sections = vec!["== CAST ==".to_string()];
    sections.extend(lines);
    sections.join("\n")
}

/// 生成 STAFF 章节
fn build_staff(detail: &WorkDetail, pages: Option<&PageMap>) -> String {
    let staff: Vec<&StaffRecord> = detail
        .staff
        .iter()
        .filter(|staff| ["1", "2", "3", "7"].contains(&staff.shubetu.as_str()))
        .collect();
    if staff.is_empty() {
        return String::new();
    }

    let mut lines = vec!["== STAFF ==".to_string()];
    let mut build_line = |label: &str, shubetu: &str, persons: Vec<&StaffRecord>| {
        if persons.is_empty() {
            return;
        }
        let categories = staff_categories(shubetu);
        let links = persons
            .iter()
            .map(|person| {
                resolve_optional_internal_link(&parse_staff_name(&person.name), pages, categories)
            })
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("* {label}：{links}"));
    };

    build_line(
        "编剧",
        "2",
        staff.iter().copied().filter(|s| s.shubetu == "2").collect(),
    );
    build_line(
        "原画",
        "1",
        staff
            .iter()
            .copied()
            .filter(|s| s.shubetu == "1" && s.shubetu_detail_name != "SD原画")
            .collect(),
    );
    build_line(
        "SD原画",
        "1",
        staff
            .iter()
            .copied()
            .filter(|s| s.shubetu == "1" && s.shubetu_detail_name == "SD原画")
            .collect(),
    );
    build_line(
        "音乐",
        "3",
        staff.iter().copied().filter(|s| s.shubetu == "3").collect(),
    );

    let mut other_groups: IndexMap<&str, Vec<&StaffRecord>> = IndexMap::new();
    for person in staff.iter().copied().filter(|record| {
        record.shubetu == "7"
            && record.shubetu_detail == "1"
            && !record.shubetu_detail_name.is_empty()
    }) {
        other_groups
            .entry(&person.shubetu_detail_name)
            .or_default()
            .push(person);
    }
    for (label, persons) in other_groups {
        build_line(label, "7", persons);
    }

    if lines.len() == 1 {
        return String::new();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{
        collect_music, generate_wikitext, parse_music_staff_name, parse_staff_name, split_bracketed,
    };
    use crate::erogamescape::{StaffRecord, WorkDetail, WorkTransplant};

    fn staff(shubetu: &str, detail: &str, detail_name: &str, name: &str) -> StaffRecord {
        StaffRecord {
            shubetu: shubetu.to_string(),
            shubetu_detail: detail.to_string(),
            shubetu_detail_name: detail_name.to_string(),
            name: name.to_string(),
        }
    }

    fn detail() -> WorkDetail {
        WorkDetail {
            gamename: "テストゲーム".to_string(),
            sellday: "2016-09-30".to_string(),
            model: "PC".to_string(),
            shoukai: String::new(),
            dlsite_id: String::new(),
            dlsite_domain: String::new(),
            twitter: String::new(),
            brand: "Key".to_string(),
            transplants: vec![WorkTransplant {
                model: "NS".to_string(),
                sellday: "2019-06-20".to_string(),
                brand: "PROTOTYPE".to_string(),
            }],
            sequels: Vec::new(),
            staff: vec![
                staff("5", "1", "角色甲、角色乙", "声优A"),
                staff("5", "2", "", "声优B"),
                staff("1", "1", "原画", "画师A"),
                staff("2", "1", "", "编剧A(别名)"),
                staff("6", "1", "OP曲「主题曲」", "歌手A"),
            ],
        }
    }

    /// 拆分创作者名与音乐记录名
    #[test]
    fn parses_names() {
        assert_eq!(parse_staff_name("编剧A(别名)"), "编剧A");
        assert_eq!(parse_staff_name("无别名"), "无别名");

        let music = parse_music_staff_name("OP曲「主题曲」");
        assert_eq!(music.category_label, "片头曲");
        assert_eq!(music.song_name, "主题曲");
        assert!(split_bracketed("无括号").is_none());
    }

    #[test]
    fn generates_work_wikitext() {
        let detail = detail();
        let music = collect_music(&detail.staff);
        let wikitext = generate_wikitext(&detail, "测试游戏", None, &music, None);
        assert_eq!(
            wikitext,
            include_str!("../fixtures/work.wiki").trim_end_matches('\n')
        );
    }
}
