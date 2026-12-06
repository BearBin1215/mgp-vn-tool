//! 萌百批量查询
//!
//! 分批与 continue 分页循环在此统一实现，调用方单次调用即获得整个查询结果。
//! 单批标题数上限按当前用户 `apihighlimits` 权限判定（500/50），每次查询任务开始时
//! 实时查询；批次间串行发送请求，避免萌百 API 对多并发敏感导致出错。
//!
//! 对外的 `moegirl_query_cv_index` 供声优模板弹窗使用；
//! 条目统计等流程经 [`MoegirlQuery`] 复用同一请求上下文完成查询。

use std::collections::{HashMap, HashSet};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::request::{
    build_request_context, form_params, send_with_context, MoegirlRequestContext,
};
use crate::error::ToolError;

/// 具备 apihighlimits 权限时的单批标题上限
const HIGH_LIMIT_BATCH_SIZE: usize = 500;
/// 普通用户的单批标题上限
const DEFAULT_BATCH_SIZE: usize = 50;

/// MediaWiki 响应的外壳：query 数据 + 顶层 continue 游标
#[derive(Deserialize)]
struct PagedResponse<Q> {
    query: Option<Q>,
    /// continue 对象的键名因 prop/list 而异，值原样透传给下一次请求
    #[serde(rename = "continue", default)]
    next: HashMap<String, ContinueValue>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ContinueValue {
    Text(String),
    Number(serde_json::Number),
    Bool(bool),
}

impl From<ContinueValue> for String {
    fn from(value: ContinueValue) -> Self {
        match value {
            ContinueValue::Text(text) => text,
            ContinueValue::Number(number) => number.to_string(),
            ContinueValue::Bool(flag) => flag.to_string(),
        }
    }
}

/// 将 MediaWiki 响应 JSON 解析为目标结构，失败时给出结构化错误
fn parse_response<T: serde::de::DeserializeOwned>(res: Value) -> Result<T, ToolError> {
    serde_json::from_value(res).map_err(|e| {
        ToolError::new(
            "moegirl_parse_failed",
            [("detail", json!(e.to_string()))],
            format!("萌百响应解析失败: {e}"),
        )
    })
}

/// 执行带续页的请求。游标由服务端生成，下一页原样传回。
async fn paged_query<Q, F>(
    ctx: &MoegirlRequestContext,
    params: &HashMap<String, String>,
    mut handle: F,
) -> Result<(), ToolError>
where
    Q: serde::de::DeserializeOwned,
    F: FnMut(Q) -> Result<(), ToolError>,
{
    let mut cursor = HashMap::new();
    loop {
        let mut request = params.clone();
        request.extend(cursor.clone());
        let response: PagedResponse<Q> = parse_response(send_with_context(ctx, &request).await?)?;
        let query = response
            .query
            .ok_or_else(|| ToolError::raw("萌百响应缺少查询结果"))?;
        handle(query)?;
        if response.next.is_empty() {
            return Ok(());
        }
        let next = response
            .next
            .into_iter()
            .map(|(key, value)| (key, value.into()))
            .collect();
        if next == cursor {
            return Err(ToolError::raw("萌百返回了重复的分页游标"));
        }
        cursor = next;
    }
}

/// 收集 MediaWiki 顶层的 redirects/converted/normalized 数组为 from → to 映射
fn collect_from_to(entries: &[FromTo], map: &mut HashMap<String, String>) {
    for entry in entries {
        if let (Some(from), Some(to)) = (&entry.from, &entry.to) {
            if !from.is_empty() && !to.is_empty() {
                map.insert(from.clone(), to.clone());
            }
        }
    }
}

/// prop=info/categories 或 prop=redirects/categories 查询的 query 数据
#[derive(Deserialize)]
struct PagesQuery {
    #[serde(default)]
    pages: Vec<PageEntry>,
    #[serde(default)]
    redirects: Vec<FromTo>,
    #[serde(default)]
    converted: Vec<FromTo>,
    #[serde(default)]
    normalized: Vec<FromTo>,
}

/// 单个页面条目
#[derive(Deserialize)]
struct PageEntry {
    pageid: Option<i64>,
    ns: Option<i32>,
    invalid: Option<bool>,
    title: Option<String>,
    missing: Option<bool>,
    #[serde(default)]
    categories: Vec<TitleEntry>,
    /// prop=redirects 时指向该页面的重定向列表（rdprop=title）
    #[serde(default)]
    redirects: Vec<TitleEntry>,
}

/// 顶层的 redirects/converted/normalized 数组元素
#[derive(Deserialize)]
struct FromTo {
    from: Option<String>,
    to: Option<String>,
}

/// 带 title 字段的数组元素（分类条目、重定向条目）
#[derive(Deserialize)]
struct TitleEntry {
    title: Option<String>,
}

/// 页面资料按请求标题索引，分类保留站点原值供业务判断。
#[derive(Clone, Default)]
pub(crate) struct PageInfo {
    pub(crate) page_id: Option<i64>,
    pub(crate) title: String,
    pub(crate) namespace: Option<i32>,
    pub(crate) categories: Vec<String>,
    pub(crate) redirect_to: Option<String>,
    pub(crate) page_redirects: Vec<String>,
    aliases: Vec<String>,
}

impl PageInfo {
    /// 萌百以「消歧义页」分类标记消歧义页。
    pub(crate) fn is_disambiguation(&self) -> bool {
        self.categories
            .iter()
            .any(|category| category == "消歧义页")
    }

    /// 已收录条目可能使用规范标题或任一别名。
    pub(crate) fn known_titles(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.title.as_str())
            .chain(self.aliases.iter().map(String::as_str))
            .chain(self.page_redirects.iter().map(String::as_str))
    }
}

pub(crate) type PageMap = HashMap<String, PageInfo>;

/// 从固定 API 响应构造候选测试用的页面资料。
#[cfg(test)]
pub(crate) fn test_page_map(titles: &[String], responses: Vec<Value>) -> PageMap {
    let mut pages = PageAccumulator::default();
    for response in responses {
        pages.collect(parse_response(response).unwrap()).unwrap();
    }
    pages.finish(titles).unwrap()
}

/// 在套用标题映射前汇总每页返回的分类和反向重定向。
#[derive(Default)]
struct PageAccumulator {
    canonical: PageMap,
    normalized: HashMap<String, String>,
    converted: HashMap<String, String>,
    redirects: HashMap<String, String>,
}

impl PageAccumulator {
    /// 同一页可以同时出现在多个分页响应中，每次只返回部分属性。
    fn collect(&mut self, query: PagesQuery) -> Result<(), ToolError> {
        collect_from_to(&query.normalized, &mut self.normalized);
        collect_from_to(&query.converted, &mut self.converted);
        collect_from_to(&query.redirects, &mut self.redirects);
        for page in query.pages {
            let title = page
                .title
                .ok_or_else(|| ToolError::raw("萌百页面响应缺少标题"))?;
            let entry = self
                .canonical
                .entry(title.clone())
                .or_insert_with(|| PageInfo {
                    title,
                    ..Default::default()
                });
            if page.invalid == Some(true) || page.missing == Some(true) {
                continue;
            }
            entry.page_id = page.pageid.or(entry.page_id);
            entry.namespace = page.ns.or(entry.namespace);
            entry
                .categories
                .extend(page.categories.into_iter().filter_map(|row| {
                    row.title
                        .map(|title| title.strip_prefix("Category:").unwrap_or(&title).to_owned())
                }));
            entry
                .page_redirects
                .extend(page.redirects.into_iter().filter_map(|row| row.title));
        }
        Ok(())
    }

    /// 所有查询标题都应有结果，缺页也应由服务端明确返回。
    fn finish(mut self, titles: &[String]) -> Result<PageMap, ToolError> {
        let keys: HashSet<&str> = titles
            .iter()
            .map(String::as_str)
            .chain(self.normalized.keys().map(String::as_str))
            .chain(self.converted.keys().map(String::as_str))
            .chain(self.redirects.keys().map(String::as_str))
            .collect();
        for key in keys {
            let (target, _) =
                resolve_title(key, &self.normalized, &self.converted, &self.redirects);
            if key != target {
                if let Some(page) = self.canonical.get_mut(&target) {
                    page.aliases.push(key.to_owned());
                }
            }
        }
        for page in self.canonical.values_mut() {
            page.categories.sort_unstable();
            page.categories.dedup();
            page.page_redirects.sort_unstable();
            page.page_redirects.dedup();
        }
        titles
            .iter()
            .map(|title| {
                let (target, redirected) =
                    resolve_title(title, &self.normalized, &self.converted, &self.redirects);
                let mut page = self
                    .canonical
                    .get(&target)
                    .cloned()
                    .ok_or_else(|| ToolError::raw(format!("萌百响应缺少页面「{target}」")))?;
                page.redirect_to = redirected.then_some(target);
                Ok((title.clone(), page))
            })
            .collect()
    }
}

/// logevents 查询的 query 数据
#[derive(Deserialize)]
struct LogEventsQuery {
    #[serde(default)]
    logevents: Vec<LogEventRaw>,
}

/// logevents 单条日志的原始数据
#[derive(Deserialize)]
struct LogEventRaw {
    logid: Option<u64>,
    title: Option<String>,
    timestamp: Option<String>,
    /// 记录日志时的页面 ID；页面移动后仍指向同一页面，可用于跨日志匹配
    logpage: Option<i64>,
    params: Option<LogEventParamsRaw>,
}

/// move 日志详情
#[derive(Deserialize)]
struct LogEventParamsRaw {
    target_ns: Option<i64>,
    target_title: Option<String>,
}

/// logevents 单条日志
#[derive(Clone)]
pub(crate) struct LogEvent {
    pub logid: Option<u64>,
    /// 页面标题（move 日志为移动前标题）
    pub title: String,
    /// 时间戳（ISO 8601）
    pub timestamp: String,
    /// 记录日志时的页面 ID
    pub logpage: Option<i64>,
    pub params: Option<LogEventParams>,
}

/// move 日志详情
#[derive(Clone)]
pub(crate) struct LogEventParams {
    pub(crate) target_ns: Option<i64>,
    pub(crate) target_title: Option<String>,
}

/// prop=revisions 查询的 query 数据
#[derive(Deserialize)]
struct RevisionsQuery {
    #[serde(default)]
    pages: Vec<RevisionPageEntry>,
}

/// 单个页面条目
#[derive(Deserialize)]
struct RevisionPageEntry {
    title: Option<String>,
    #[serde(default)]
    revisions: Vec<RevisionEntry>,
}

/// 单条修订
#[derive(Deserialize)]
struct RevisionEntry {
    #[serde(default)]
    slots: RevisionSlots,
}

/// 修订内容槽
#[derive(Deserialize, Default)]
struct RevisionSlots {
    #[serde(default)]
    main: Option<SlotContent>,
}

/// main 槽内容
#[derive(Deserialize)]
struct SlotContent {
    content: Option<String>,
}

/// 一次统计任务内复用的萌百查询客户端：固定请求上下文和实际权限对应的批量上限
pub(crate) struct MoegirlQuery {
    ctx: MoegirlRequestContext,
    batch_size: usize,
}

impl MoegirlQuery {
    /// 构建查询上下文并实时查询当前账号的批量上限
    pub(crate) async fn new(app: &tauri::AppHandle) -> Result<Self, ToolError> {
        let ctx = build_request_context(app)?;
        let batch_size = query_batch_size(&ctx).await?;
        Ok(Self { ctx, batch_size })
    }

    /// 查询统计缓存所需的分类及反向重定向。
    pub(crate) async fn page_data(&self, titles: &[String]) -> Result<PageMap, ToolError> {
        self.query_pages(titles, true).await
    }

    /// 查询内链和候选筛选所需的页面信息。
    pub(crate) async fn page_info(&self, titles: &[String]) -> Result<PageMap, ToolError> {
        self.query_pages(titles, false).await
    }

    /// 页面结果会按输入标题回填，包括规范化、繁简转换和重定向前的标题。
    async fn query_pages(
        &self,
        titles: &[String],
        include_backlinks: bool,
    ) -> Result<PageMap, ToolError> {
        let mut pages = PageAccumulator::default();
        for chunk in titles.chunks(self.batch_size) {
            let props = if include_backlinks {
                "info|redirects|categories"
            } else {
                "info|categories"
            };
            let mut params = form_params([
                ("action", "query"),
                ("prop", props),
                ("titles", &chunk.join("|")),
                ("redirects", "1"),
                ("converttitles", "1"),
                ("cllimit", "max"),
                ("clshow", "!hidden"),
            ]);
            if include_backlinks {
                params.extend(form_params([("rdprop", "title"), ("rdlimit", "max")]));
            }
            paged_query(&self.ctx, &params, |query| pages.collect(query)).await?;
        }
        pages.finish(titles)
    }

    /// 取指定时段的创建或移动日志。日志从新到旧返回，lestart 为较晚时间。
    pub(crate) async fn log_events(
        &self,
        event_type: &str,
        start_iso: &str,
        end_iso: &str,
    ) -> Result<Vec<LogEvent>, ToolError> {
        let mut params = form_params([
            ("action", "query"),
            ("list", "logevents"),
            ("letype", event_type),
            ("lestart", end_iso),
            ("leend", start_iso),
            ("leprop", "ids|title|timestamp|details"),
            ("lelimit", "max"),
        ]);
        // 移动的源页面可能在主命名空间之外。
        if event_type == "create" {
            params.insert("lenamespace".into(), "0".into());
        }
        let mut events: Vec<LogEvent> = Vec::new();
        paged_query::<LogEventsQuery, _>(&self.ctx, &params, |query| {
            for ev in query.logevents {
                let (Some(title), Some(timestamp)) = (ev.title, ev.timestamp) else {
                    continue;
                };
                events.push(LogEvent {
                    logid: ev.logid,
                    title,
                    timestamp,
                    logpage: ev.logpage.filter(|id| *id > 0),
                    params: ev.params.map(|p| LogEventParams {
                        target_ns: p.target_ns,
                        target_title: p.target_title,
                    }),
                });
            }
            Ok(())
        })
        .await?;
        Ok(events)
    }

    /// 批量获取页面 wikitext 源代码，返回标题到源代码的映射（缺失或已删除的页面不在结果中）
    pub(crate) async fn page_wikitexts(
        &self,
        titles: &[String],
    ) -> Result<HashMap<String, String>, ToolError> {
        if titles.is_empty() {
            return Ok(HashMap::new());
        }

        let mut result: HashMap<String, String> = HashMap::new();
        for chunk in titles.chunks(self.batch_size) {
            let params = form_params([
                ("action", "query"),
                ("prop", "revisions"),
                ("rvprop", "content"),
                ("rvslots", "main"),
                ("titles", &chunk.join("|")),
            ]);
            paged_query::<RevisionsQuery, _>(&self.ctx, &params, |query| {
                for page in query.pages {
                    let Some(title) = page.title else { continue };
                    let content = page
                        .revisions
                        .into_iter()
                        .next()
                        .and_then(|r| r.slots.main)
                        .and_then(|m| m.content);
                    let Some(content) = content else { continue };
                    if content.is_empty() {
                        continue;
                    }
                    result.insert(title, content);
                }
                Ok(())
            })
            .await?;
        }
        Ok(result)
    }
}

/// 沿规范化、繁简转换与重定向链解析标题，返回最终标题与重定向目标
fn resolve_title(
    title: &str,
    normalized: &HashMap<String, String>,
    converted: &HashMap<String, String>,
    redirects: &HashMap<String, String>,
) -> (String, bool) {
    let mut current = title;
    let mut redirected = false;
    let mut visited = HashSet::new();
    while visited.insert(current) {
        if let Some(next) = normalized
            .get(current)
            .filter(|next| next.as_str() != current)
            .or_else(|| {
                converted
                    .get(current)
                    .filter(|next| next.as_str() != current)
            })
        {
            current = next;
        } else if let Some(next) = redirects
            .get(current)
            .filter(|next| next.as_str() != current)
        {
            current = next;
            redirected = true;
        } else {
            break;
        }
    }
    (current.to_owned(), redirected)
}

/// R-18作品声优索引中的红链条目
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CvIndexEntry {
    /// 模板中的显示名（声优名）
    pub name: String,
    /// 链接指向的条目标题（已解码）
    pub title: String,
}

/// 解析 `{{R-18作品声优索引}}` 中的红链，返回声优显示名与条目标题
#[tauri::command]
pub async fn moegirl_query_cv_index(app: tauri::AppHandle) -> Result<Vec<CvIndexEntry>, ToolError> {
    let ctx = build_request_context(&app)?;
    let res = send_with_context(
        &ctx,
        &form_params([
            ("action", "parse"),
            ("text", "{{R-18作品声优索引}}"),
            ("prop", "text"),
            ("contentmodel", "wikitext"),
        ]),
    )
    .await?;
    let html = res
        .pointer("/parse/text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    parse_cv_index(html)
}

/// 从解析后的模板 HTML 中提取 `a.new` 红链的显示名与条目标题
fn parse_cv_index(html: &str) -> Result<Vec<CvIndexEntry>, ToolError> {
    let selector = scraper::Selector::parse("a.new")
        .map_err(|e| ToolError::raw(format!("红链选择器解析失败: {e}")))?;
    let document = scraper::Html::parse_document(html);
    let mut entries = Vec::new();
    for anchor in document.select(&selector) {
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Some(title) = title_from_href(href) else {
            continue;
        };
        let name = anchor.text().collect::<String>().trim().to_string();
        if name.is_empty() || title.is_empty() {
            continue;
        }
        entries.push(CvIndexEntry { name, title });
    }
    Ok(entries)
}

/// 从站内链接（如 `/index.php?title=...&action=edit&redlink=1`）中取出解码后的条目标题
fn title_from_href(href: &str) -> Option<String> {
    let base = Url::parse("https://mzh.moegirl.org.cn").ok()?;
    let url = base.join(href).ok()?;
    url.query_pairs()
        .find(|(key, _)| key == "title")
        .map(|(_, value)| value.into_owned())
        .filter(|title| !title.is_empty())
}

/// 查询当前用户是否具有 apihighlimits 权限，返回批量查询单批标题上限
async fn query_batch_size(ctx: &MoegirlRequestContext) -> Result<usize, ToolError> {
    #[derive(Deserialize)]
    struct UserinfoQuery {
        userinfo: Userinfo,
    }
    #[derive(Deserialize)]
    struct Userinfo {
        #[serde(default)]
        rights: Vec<String>,
    }

    let params = form_params([
        ("action", "query"),
        ("meta", "userinfo"),
        ("uiprop", "rights"),
    ]);
    let res = send_with_context(ctx, &params).await?;
    let parsed: PagedResponse<UserinfoQuery> = parse_response(res)?;
    let has_high_limits = parsed
        .query
        .map(|q| q.userinfo.rights.iter().any(|r| r == "apihighlimits"))
        .unwrap_or(false);
    Ok(if has_high_limits {
        HIGH_LIMIT_BATCH_SIZE
    } else {
        DEFAULT_BATCH_SIZE
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{parse_cv_index, resolve_title, PageAccumulator};

    /// 同一标题可以顺次经过规范化、繁简转换和多次重定向。
    #[test]
    fn resolves_title_chain() {
        let normalized = HashMap::from([("ａ".to_string(), "a".to_string())]);
        let converted = HashMap::from([("a".to_string(), "A".to_string())]);
        let redirects = HashMap::from([("A".to_string(), "B".to_string())]);

        assert_eq!(
            resolve_title("ａ", &normalized, &converted, &redirects),
            ("B".to_string(), true)
        );
        // 非重定向仅规范化时不记录重定向目标
        assert_eq!(
            resolve_title("ａ", &normalized, &converted, &HashMap::new()),
            ("A".to_string(), false)
        );
        assert_eq!(
            resolve_title("未知", &normalized, &converted, &redirects),
            ("未知".to_string(), false)
        );
    }

    /// 分类和反向重定向跨页返回时，别名也能查到完整资料。
    #[test]
    fn merges_page_properties_before_resolving_aliases() {
        let mut pages = PageAccumulator::default();
        for raw in [
            serde_json::json!({
                "normalized": [{"from": "game_", "to": "Game"}],
                "redirects": [{"from": "Game", "to": "作品"}, {"from": "别名", "to": "作品"}],
                "pages": [{"pageid": 42, "ns": 0, "title": "作品",
                    "categories": [{"title": "Category:日本游戏作品"}]}]
            }),
            serde_json::json!({"pages": [{"pageid": 42, "ns": 0, "title": "作品",
                "categories": [{"title": "Category:视觉小说"}],
                "redirects": [{"title": "别的译名"}]}]}),
            serde_json::json!({"pages": [{"pageid": 42, "title": "作品",
                "redirects": [{"title": "早期译名"}]}]}),
        ] {
            pages.collect(serde_json::from_value(raw).unwrap()).unwrap();
        }
        let result = pages.finish(&["game_".into(), "别名".into()]).unwrap();
        let page = &result["game_"];
        assert_eq!(page.categories, ["日本游戏作品", "视觉小说"]);
        assert_eq!(page.redirect_to.as_deref(), Some("作品"));
        assert_eq!(page.page_redirects, ["别的译名", "早期译名"]);
        assert!(page.known_titles().any(|title| title == "别名"));
    }

    /// 验证从模板红链中提取显示名与解码后的条目标题
    #[test]
    fn parses_cv_index_red_links() {
        let html = r#"
            <div class="mw-parser-output">
              <a class="new" href="/index.php?title=%E6%B0%B4%E6%A1%82&amp;action=edit&amp;redlink=1">水桂</a>
              <a class="new" href="/index.php?title=%E5%8F%B6%E6%9C%88%E9%9B%AA&amp;action=edit&amp;redlink=1">叶月雪</a>
              <a href="/index.php?title=%E5%B7%B2%E5%88%9B%E5%BB%BA">已创建</a>
              <a class="new" href="https://mzh.moegirl.org.cn/index.php?title=%E5%B8%A6%E5%9F%9F%E5%90%8D">带域名</a>
              <a class="new">缺少链接</a>
            </div>
        "#;
        let entries = parse_cv_index(html).unwrap();
        let pairs: Vec<(String, String)> = entries
            .into_iter()
            .map(|entry| (entry.name, entry.title))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("水桂".to_string(), "水桂".to_string()),
                ("叶月雪".to_string(), "叶月雪".to_string()),
                ("带域名".to_string(), "带域名".to_string()),
            ]
        );
    }
}
