//! 会社条目生成
//!
//! 并行查询 VNDB 与 Bangumi，合并作品列表并渲染会社条目 wikitext；
//! Bangumi 为可选数据源，失败时仅以 VNDB 数据生成。

use std::collections::{HashMap, HashSet};

use chrono::Datelike;
use serde::Serialize;

use super::{format_date_cn, load_article_map, wrap_lj, ArticleMap};
use crate::bangumi::{self, BangumiCompany, BangumiWork};
use crate::error::ToolError;
use crate::moegirl::query::MoegirlQuery;
use crate::text::normalize_title_punctuation;
use crate::vndb::{self, VndbProducer, VndbProducerData, VndbWork};

/// 触发缩进的关联类型：本作的「原作」
///
/// 仅 `orig` 表示本作明确衍生自某原作，应缩进到原作下方。`preq`（前传）、
/// `seq`（续作）、`set`（同世界观）是平级主线关系，不缩进。
const DERIVED_RELATION: &str = "orig";

/// 会社条目生成与表格展示共用的站点资料。
#[derive(Serialize)]
struct CompanyData {
    vndb: VndbProducer,
    bangumi: Option<BangumiCompany>,
    galgames: Vec<VndbWork>,
    anime: Vec<BangumiWork>,
    music: Vec<BangumiWork>,
    book: Vec<BangumiWork>,
}

/// 会社匹配存疑信息，由前端询问用户是否继续
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanyMismatch {
    pub vndb: String,
    pub bgm: String,
}

/// 会社生成结果
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanyResult {
    data: CompanyData,
    pub wikitext: String,
    pub warnings: Vec<ToolError>,
    /// 会社匹配存疑时的信息；前端确认后才展示本次结果
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mismatch: Option<CompanyMismatch>,
}

/// 会社条目生成命令
#[tauri::command]
pub async fn generate_company(
    app: tauri::AppHandle,
    producer_id: u64,
    bangumi_person_id: Option<u64>,
) -> Result<CompanyResult, ToolError> {
    let mut warnings = Vec::new();

    // 并行查询两站；Bangumi 为可选数据源，失败时降级为仅 VNDB
    let (vndb_result, bangumi_result) =
        tokio::join!(vndb::fetch_producer_data(producer_id), async {
            match bangumi_person_id {
                Some(id) => Some(bangumi::fetch_company_data(&app, id).await),
                None => None,
            }
        });
    let VndbProducerData { producer, galgames } = vndb_result?;

    let mut bangumi_company = None;
    let mut anime = Vec::new();
    let mut music = Vec::new();
    let mut book = Vec::new();
    if let Some(result) = bangumi_result {
        match result {
            Ok(data) => {
                bangumi_company = Some(data.company);
                anime = data.anime;
                music = data.music;
                book = data.book;
            }
            Err(error) => {
                log::warn!("Bangumi 数据获取失败，仅以 VNDB 数据生成会社条目: {error}");
                warnings.push(error);
            }
        }
    }

    // 会社大家族模板：Template:{会社名} 存在时加入
    let family_template = resolve_family_template(&app, &producer.name, &mut warnings).await;
    let (article_map, mut map_warnings) = load_article_map(&app);
    warnings.append(&mut map_warnings);
    let mismatch = bangumi_company
        .as_ref()
        .and_then(|bgm| ensure_same_company(&producer, bgm));
    let data = CompanyData {
        vndb: producer,
        bangumi: bangumi_company,
        galgames,
        anime,
        music,
        book,
    };
    let wikitext = generate_wikitext(&data, &article_map, family_template.as_deref());

    Ok(CompanyResult {
        data,
        wikitext,
        warnings,
        mismatch,
    })
}

/// 查询 `Template:{名}` 是否存在，存在时返回 `{{名}}`
async fn resolve_family_template(
    app: &tauri::AppHandle,
    name: &str,
    warnings: &mut Vec<ToolError>,
) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let title = format!("Template:{name}");
    let query = match MoegirlQuery::new(app).await {
        Ok(query) => query,
        Err(error) => {
            warnings.push(error);
            return None;
        }
    };
    match query.page_info(std::slice::from_ref(&title)).await {
        Ok(pages) => pages
            .get(&title)
            .filter(|info| info.page_id.is_some())
            .map(|_| format!("{{{{{name}}}}}")),
        Err(error) => {
            warnings.push(error);
            None
        }
    }
}

/// 作品行输入：从 VNDB / Bangumi 作品归一化而来
struct WorkLineInput {
    original_title: String,
    chinese_title: Option<String>,
    date: Option<String>,
    note: Option<String>,
}

fn from_vndb(work: &VndbWork) -> WorkLineInput {
    WorkLineInput {
        original_title: work.original_title.clone(),
        chinese_title: work.chinese_title.clone(),
        date: work.date.clone(),
        note: None,
    }
}

fn from_bangumi(work: &BangumiWork) -> WorkLineInput {
    WorkLineInput {
        original_title: work.name.clone(),
        chinese_title: work.name_cn.clone(),
        date: work.date.clone(),
        note: work
            .date_lookup_failed
            .then(|| "<!-- Bangumi 条目信息获取失败，日期缺失 -->".to_string()),
    }
}

/// 解析译名显示文本（含内链）
fn resolve_chinese_display(chinese: &str, article_map: &ArticleMap) -> String {
    match article_map.get(&normalize_title_punctuation(chinese)) {
        Some(article) => format!("[[{article}]]"),
        None => chinese.to_string(),
    }
}

/// 解析原名显示文本（含内链），仅用于无中文译名时的回退
fn resolve_original_display_with_link(title: &str, article_map: &ArticleMap) -> String {
    match article_map.get(&normalize_title_punctuation(title)) {
        Some(article) if article == title => format!("[[{article}]]"),
        Some(article) => format!("[[{article}|{}]]", wrap_lj(title)),
        None => wrap_lj(title),
    }
}

/// 生成单个作品行：`*《原名》（译名）（日期）`
///
/// `forced_note` 非空时替换作品自带的日期备注。
fn build_work_line(
    work: &WorkLineInput,
    article_map: &ArticleMap,
    depth: usize,
    forced_note: &str,
) -> String {
    let prefix = "*".repeat(depth);
    let has_chinese = work
        .chinese_title
        .as_deref()
        .is_some_and(|chinese| !chinese.is_empty() && chinese != work.original_title);
    // 有译名：原名纯展示，译名位置生成内链；无译名：原名位置生成内链
    let title_text = if has_chinese {
        wrap_lj(&work.original_title)
    } else {
        resolve_original_display_with_link(&work.original_title, article_map)
    };
    let mut line = format!("{prefix} 《{title_text}》");
    if let Some(chinese) = work.chinese_title.as_deref().filter(|_| has_chinese) {
        line.push_str(&format!(
            "（{}）",
            resolve_chinese_display(chinese, article_map)
        ));
    }
    let date = format_date_cn(work.date.as_deref());
    if !date.is_empty() {
        line.push_str(&format!("（{date}）"));
    }
    let work_note = if forced_note.is_empty() {
        work.note.as_deref().unwrap_or("")
    } else {
        forced_note
    };
    if !work_note.is_empty() {
        line.push_str(&format!(" {work_note}"));
    }
    line
}

/// 主作品 + 衍生作品分组
struct WorkGroup {
    main: VndbWork,
    derived: Vec<VndbWork>,
    /// 主作品是否关联多部原作，需追加人工确认注释
    main_needs_note: bool,
}

/// 日期排序键，空或无效日期排末尾
fn date_key(work: &VndbWork) -> i64 {
    work.date
        .as_deref()
        .and_then(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
        .map(|date| date.num_days_from_ce() as i64)
        .unwrap_or(i64::MAX)
}

/// 按关联关系将作品分组为「主作品 + 其衍生」，保证两级层级且无丢失
fn group_works_by_relation(works: &[VndbWork]) -> Vec<WorkGroup> {
    let id_set: HashSet<&str> = works.iter().map(|work| work.id.as_str()).collect();
    let mut parent_of: HashMap<&str, Option<&str>> = HashMap::new();
    let mut multi_orig: HashSet<&str> = HashSet::new();
    for work in works {
        let origs: Vec<&str> = work
            .relations
            .iter()
            .filter(|relation| relation.relation == DERIVED_RELATION && relation.id != work.id)
            .map(|relation| relation.id.as_str())
            .collect();
        if origs.len() == 1 && id_set.contains(origs[0]) {
            parent_of.insert(&work.id, Some(origs[0]));
        } else {
            parent_of.insert(&work.id, None);
            if origs.len() >= 2 {
                multi_orig.insert(&work.id);
            }
        }
    }

    // 主作品：无父作品，或父作品本身也是衍生（链条时提升，避免超过两级）
    let is_root = |id: &str| -> bool {
        match parent_of.get(id).copied().flatten() {
            None => true,
            Some(parent) => parent_of.get(parent).copied().flatten().is_some(),
        }
    };

    let mut roots: Vec<&VndbWork> = works.iter().filter(|work| is_root(&work.id)).collect();
    let derived: Vec<&VndbWork> = works.iter().filter(|work| !is_root(&work.id)).collect();
    let mut derived_by_parent: HashMap<&str, Vec<&VndbWork>> = HashMap::new();
    for work in derived {
        if let Some(Some(parent)) = parent_of.get(work.id.as_str()) {
            derived_by_parent.entry(parent).or_default().push(work);
        }
    }
    roots.sort_by_key(|work| date_key(work));
    for list in derived_by_parent.values_mut() {
        list.sort_by_key(|work| date_key(work));
    }

    roots
        .into_iter()
        .map(|main| WorkGroup {
            main: main.clone(),
            derived: derived_by_parent
                .get(main.id.as_str())
                .map(|list| list.iter().map(|work| (*work).clone()).collect())
                .unwrap_or_default(),
            main_needs_note: multi_orig.contains(main.id.as_str()),
        })
        .collect()
}

/// 生成「作品列表」章节，空分类为「暂无」
fn build_works(data: &CompanyData, article_map: &ArticleMap) -> String {
    let galgame_body = if data.galgames.is_empty() {
        "暂无".to_string()
    } else {
        group_works_by_relation(&data.galgames)
            .iter()
            .flat_map(|group| {
                let main_note = if group.main_needs_note {
                    "<!-- 关联多部原作，需要手动确认 -->"
                } else {
                    ""
                };
                let mut lines = vec![build_work_line(
                    &from_vndb(&group.main),
                    article_map,
                    1,
                    main_note,
                )];
                lines.extend(
                    group
                        .derived
                        .iter()
                        .map(|work| build_work_line(&from_vndb(work), article_map, 2, "")),
                );
                lines
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let flat_sections: [(&str, &[BangumiWork]); 3] = [
        ("游戏衍生动画", &data.anime),
        ("游戏衍生音乐", &data.music),
        ("游戏衍生书籍", &data.book),
    ];
    let flat_parts: Vec<String> = flat_sections
        .iter()
        .map(|(title, works)| {
            let body = if works.is_empty() {
                "暂无".to_string()
            } else {
                works
                    .iter()
                    .map(|work| build_work_line(&from_bangumi(work), article_map, 1, ""))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            format!("=== {title} ===\n\n{body}")
        })
        .collect();

    let mut parts = vec![format!("=== Galgame ===\n\n{galgame_body}")];
    parts.extend(flat_parts);
    format!("== 作品列表 ==\n\n{}", parts.join("\n\n"))
}

/// 生成「外部链接」章节（官网、X、YouTube）
fn build_external_links(vndb: &VndbProducer) -> String {
    let mut links = Vec::new();
    if let Some(website) = &vndb.official_website {
        links.push(format!("* [{website} {}官方网站]", vndb.name));
    }
    if let Some(twitter) = &vndb.twitter {
        links.push(format!("* [{twitter} X（原twitter）]"));
    }
    if let Some(youtube) = &vndb.youtube {
        links.push(format!("* [{youtube} YouTube]"));
    }
    links.join("\n")
}

/// 生成完整的会社条目 wikitext
fn generate_wikitext(
    data: &CompanyData,
    article_map: &ArticleMap,
    family_template: Option<&str>,
) -> String {
    let vndb = &data.vndb;
    let bangumi = data.bangumi.as_ref();

    // 合并去重别名（VNDB + Bangumi），用顿号连接
    let mut aliases: Vec<String> = Vec::new();
    for alias in vndb.aliases.iter().chain(
        bangumi
            .map(|company| company.aliases.iter())
            .into_iter()
            .flatten(),
    ) {
        if !aliases.contains(alias) {
            aliases.push(alias.clone());
        }
    }
    let aliases = aliases.join("、");

    // 官网：VNDB 优先，回退 Bangumi
    let website = vndb
        .official_website
        .clone()
        .or_else(|| bangumi.and_then(|company| company.official_website.clone()));
    let website_text = website
        .map(|website| format!("[{website} {}官方网站]", vndb.name))
        .unwrap_or_default();

    let mut sections: Vec<String> = Vec::new();
    sections.push("{{欢迎编辑}}".to_string());
    sections.push("{{长期关注及更新}}".to_string());

    sections.extend(
        [
            "{{Company Infobox".to_string(),
            format!("|标题         = {}", vndb.name),
            "|image        =".to_string(),
            "|图片信息     =".to_string(),
            "|tabs         =".to_string(),
            format!("|公司名称     = {}", vndb.name),
            format!("|公司别名     = {aliases}"),
            "|公司类型     = Galgame会社".to_string(),
            "|前身         =".to_string(),
            "|后继         =".to_string(),
            "|成立时间     =".to_string(),
            "|结束时间     =".to_string(),
            "|总部地址     =".to_string(),
            "|员工人数     =".to_string(),
            "|母公司       =".to_string(),
            "|子公司       =".to_string(),
            "|主要作品     =".to_string(),
            "|创办人       =".to_string(),
            "|相关人物     =".to_string(),
            "|相关公司     =".to_string(),
            format!("|网址         = {website_text}"),
            "}}".to_string(),
            String::new(),
            format!("'''[[{}]]'''是日本的一家[[Galgame]]制作会社。", vndb.name),
            String::new(),
            "== 简介 ==".to_string(),
            String::new(),
            vndb.description.clone(),
            String::new(),
            build_works(data, article_map),
            String::new(),
        ]
        .into_iter()
        .chain(family_template.map(str::to_string))
        .chain([
            "{{Galgame公司}}".to_string(),
            String::new(),
            "== 外部链接与注释 ==".to_string(),
            String::new(),
            format!("{{{{到VNDB|p{}={}}}}}", vndb.id, vndb.name),
            "<references />".to_string(),
            build_external_links(vndb),
            String::new(),
            "[[Category:Galgame公司]]".to_string(),
        ]),
    );

    sections.join("\n")
}

/// 归一化名称用于一致性比对：转小写、去空白与常见分隔符
fn normalize_name(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !"-_・･.,，。".contains(*c))
        .collect()
}

/// 比较官网时按域名和路径识别站点。路径可能区分大小写。
fn normalize_website(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(value)
        .ok()
        .filter(|url| url.host_str().is_some())
        .or_else(|| reqwest::Url::parse(&format!("https://{value}")).ok())?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let port = url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    let query = url
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    Some(format!("{host}{port}{path}{query}"))
}

/// 校验 VNDB 与 Bangumi 是否同一主体
///
/// 名称集合相交或官网归一化相等即通过；否则返回提示信息，由用户决定是否继续。
fn ensure_same_company(vndb: &VndbProducer, bangumi: &BangumiCompany) -> Option<CompanyMismatch> {
    let vndb_names: HashSet<String> = std::iter::once(&vndb.name)
        .chain(vndb.aliases.iter())
        .map(|name| normalize_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    let bgm_names: HashSet<String> = std::iter::once(&bangumi.name)
        .chain(bangumi.aliases.iter())
        .map(|name| normalize_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    let name_match = vndb_names.intersection(&bgm_names).next().is_some();
    let website_match = match (&vndb.official_website, &bangumi.official_website) {
        (Some(vndb_url), Some(bgm_url)) => normalize_website(vndb_url)
            .is_some_and(|url| normalize_website(bgm_url).as_deref() == Some(&url)),
        _ => false,
    };
    if name_match || website_match {
        return None;
    }
    Some(CompanyMismatch {
        vndb: vndb.name.clone(),
        bgm: bangumi.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        build_external_links, ensure_same_company, generate_wikitext, group_works_by_relation,
        normalize_website, CompanyData,
    };
    use crate::bangumi::BangumiCompany;
    use crate::vndb::{VndbApiRelation, VndbProducer, VndbWork};

    fn work(id: &str, date: Option<&str>, relations: Vec<(&str, &str)>) -> VndbWork {
        VndbWork {
            original_title: format!("作品{id}"),
            chinese_title: None,
            date: date.map(str::to_string),
            id: id.to_string(),
            relations: relations
                .into_iter()
                .map(|(relation, id)| VndbApiRelation {
                    relation: relation.to_string(),
                    id: id.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn generates_company_wikitext() {
        let data = CompanyData {
            vndb: VndbProducer {
                id: 1,
                name: "示例会社".into(),
                aliases: vec!["示例社".into()],
                description: "会社简介。".into(),
                official_website: Some("https://example.com".into()),
                twitter: None,
                youtube: None,
            },
            bangumi: None,
            galgames: vec![
                work("v1", Some("2020-01-01"), vec![]),
                work("v2", Some("2021-01-01"), vec![("orig", "v1")]),
            ],
            anime: Vec::new(),
            music: Vec::new(),
            book: Vec::new(),
        };
        let text = generate_wikitext(&data, &Default::default(), Some("{{示例会社}}"));
        assert_eq!(
            text,
            include_str!("fixtures/company.wiki").trim_end_matches('\n')
        );
        let tables = serde_json::to_value(&data).unwrap();
        assert_eq!(tables["vndb"]["official_website"], "https://example.com");
        assert!(tables["vndb"].get("description").is_none());
        assert_eq!(
            tables["galgames"][1],
            serde_json::json!({
                "id": "v2",
                "original_title": "作品v2",
                "chinese_title": null,
                "date": "2021-01-01",
            })
        );
    }

    /// 唯一原作在列表内时衍生作品缩进到原作下方
    #[test]
    fn groups_derived_works() {
        let works = vec![
            work("v1", Some("2020-01-01"), vec![]),
            work("v2", Some("2021-01-01"), vec![("orig", "v1")]),
            work("v3", Some("2019-01-01"), vec![("seq", "v1")]),
        ];
        let groups = group_works_by_relation(&works);
        assert_eq!(groups.len(), 2);
        let main = groups.iter().find(|g| g.main.id == "v1").unwrap();
        assert_eq!(main.derived.len(), 1);
        assert_eq!(main.derived[0].id, "v2");
    }

    /// 多部原作时主作品不缩进并标记人工确认
    #[test]
    fn marks_multi_orig_works() {
        let works = vec![
            work("v1", Some("2020-01-01"), vec![]),
            work("v2", Some("2020-02-01"), vec![]),
            work(
                "v3",
                Some("2021-01-01"),
                vec![("orig", "v1"), ("orig", "v2")],
            ),
        ];
        let groups = group_works_by_relation(&works);
        let group = groups.iter().find(|g| g.main.id == "v3").unwrap();
        assert!(group.main_needs_note);
        assert!(group.derived.is_empty());
    }

    /// 官网归一化忽略协议、www 与尾斜杠
    #[test]
    fn normalizes_websites() {
        assert_eq!(
            normalize_website("https://www.Example.com/").as_deref(),
            Some("example.com")
        );
        assert_ne!(
            normalize_website("https://example.com/Key"),
            normalize_website("https://example.com/key")
        );
    }

    /// 名称或官网一致时通过，否则返回提示
    #[test]
    fn checks_company_identity() {
        let vndb = VndbProducer {
            id: 1,
            name: "Key".to_string(),
            aliases: vec!["Key社".to_string()],
            description: String::new(),
            official_website: Some("https://key.visualarts.gr.jp".to_string()),
            twitter: None,
            youtube: None,
        };
        let same = BangumiCompany {
            id: 2,
            name: "key".to_string(),
            aliases: Vec::new(),
            official_website: None,
        };
        assert!(ensure_same_company(&vndb, &same).is_none());

        let other = BangumiCompany {
            id: 3,
            name: "Leaf".to_string(),
            aliases: Vec::new(),
            official_website: Some("https://leaf.example.com".to_string()),
        };
        assert!(ensure_same_company(&vndb, &other).is_some());
    }

    /// 外部链接按非空字段逐行生成
    #[test]
    fn builds_external_links() {
        let producer = VndbProducer {
            id: 1,
            name: "Key".to_string(),
            aliases: Vec::new(),
            description: String::new(),
            official_website: Some("https://example.com".to_string()),
            twitter: Some("https://x.com/key".to_string()),
            youtube: None,
        };
        let links = build_external_links(&producer);
        assert!(links.contains("* [https://example.com Key官方网站]"));
        assert!(links.contains("* [https://x.com/key X（原twitter）]"));
        assert!(!links.contains("YouTube"));
    }
}
