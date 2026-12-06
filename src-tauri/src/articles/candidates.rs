//! 根据萌百日志检测新增条目，并复核尚未录入飞书的候选。

use chrono::{DateTime, FixedOffset, NaiveDate, SecondsFormat, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};

use super::{
    display_categories,
    wikitext::{extract_brand, extract_ja, extract_release_date},
    Article,
};
use crate::{
    error::ToolError,
    moegirl::query::{LogEvent, MoegirlQuery, PageInfo, PageMap},
};

const STATS_UTC_OFFSET_SECS: i32 = 8 * 3600;
const GAME_CATEGORIES: &[&str] = &["视觉小说", "恋爱冒险游戏", "冒险游戏", "文字冒险游戏"];

/// 候选扫描进度与待审核候选
#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(in crate::articles) struct ScanState {
    /// 上次成功扫描的 UTC 终点；下次从该点继续并重查边界秒
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_end: Option<String>,
    /// 待审核候选
    #[serde(default)]
    pub candidates: Vec<UpdateCandidate>,
}

/// 供用户核对和编辑的条目资料。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRow {
    /// 日文原名（优先从条目源代码提取，提取不到时留空由用户补充）
    #[serde(default)]
    pub ja: String,
    /// 条目名（当前规范标题）
    pub title: String,
    /// 制作组织（优先从条目源代码提取，提取不到时留空由用户补充）
    #[serde(default)]
    pub brand: String,
    /// 游戏发行时间（优先从条目源代码提取，格式 YYYY-MM-DD）
    #[serde(default)]
    pub release_date: String,
    /// 条目创建时间（来自萌百日志，格式 YYYY-MM-DD）
    pub creation_date: String,
    /// 页面分类（已去除冗余分类）
    #[serde(default)]
    pub categories: Vec<String>,
    /// 页面身份或创建日期存疑，需用户核对后提交
    #[serde(default)]
    pub needs_review: bool,
}

/// 恢复待审核条目时，用页面 ID 确认它仍是同一个页面。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UpdateCandidate {
    #[serde(flatten)]
    pub row: ReviewRow,
    /// 萌百页面 ID，用于恢复待审核候选时复核页面身份
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<i64>,
}

/// 统计时区的固定 UTC+8 偏移
fn stats_offset() -> FixedOffset {
    FixedOffset::east_opt(STATS_UTC_OFFSET_SECS).expect("固定的统计时区偏移必须合法")
}

/// 将 `YYYY-MM-DD` 按统计时区解释为当日零点并换算为 UTC ISO 时间
fn stats_day_start_utc(date: &str) -> Result<String, ToolError> {
    let day = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|e| {
        ToolError::new(
            "article_creation_date_invalid",
            [("date", json!(date)), ("detail", json!(e.to_string()))],
            format!("创建时间格式无法解析: {date}"),
        )
    })?;
    let midnight = day.and_hms_opt(0, 0, 0).expect("固定的零点时间必须合法");
    let local = stats_offset()
        .from_local_datetime(&midnight)
        .single()
        .expect("统计时区的零点不会出现歧义");
    Ok(local
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Secs, true))
}

/// 将 UTC ISO 时间换算为统计时区的 `YYYY-MM-DD`
fn stats_date(iso: &str) -> Option<String> {
    let parsed = DateTime::parse_from_rfc3339(iso).ok()?;
    Some(
        parsed
            .with_timezone(&stats_offset())
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// 是否为合法的 `YYYY-MM-DD` 日期
pub(super) fn is_valid_date(value: &str) -> bool {
    value.len() == 10
        && NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .is_ok_and(|date| date.format("%Y-%m-%d").to_string() == value)
}

/// 已收录条目的标题集合，用于排除重复候选
fn existing_title_keys(articles: &[Article]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for article in articles {
        for key in [article.ja.as_str(), article.title.as_str()] {
            if !key.is_empty() {
                keys.insert(key.to_lowercase());
            }
        }
        if let Some(redirect) = &article.redirect {
            keys.insert(redirect.to_lowercase());
        }
        for redirect in &article.redirects {
            keys.insert(redirect.to_lowercase());
        }
    }
    keys
}

/// 创建日志对应的当前页面
#[derive(Clone)]
struct ResolvedCreation {
    /// 沿移动记录追踪到的标题
    title: String,
    timestamp: String,
    logid: Option<u64>,
    logpage: Option<i64>,
    /// 缺少历史页面 ID，身份存疑
    needs_review: bool,
    main_namespace: bool,
}

/// 按时间和日志 ID 应用创建之后的移动记录。
fn resolve_creations(creates: &[LogEvent], moves: &[LogEvent]) -> Vec<ResolvedCreation> {
    let mut valid_moves: Vec<&LogEvent> = moves
        .iter()
        .filter(|event| {
            event.params.as_ref().is_some_and(|params| {
                params
                    .target_title
                    .as_deref()
                    .is_some_and(|title| !title.is_empty())
            })
        })
        .collect();
    valid_moves.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.logid.cmp(&b.logid)));

    creates
        .iter()
        .map(|create| {
            let mut current = create.title.clone();
            let mut main_namespace = true;
            let mut needs_review = create.logpage.is_none();
            for event in &valid_moves {
                let after_creation = event.timestamp > create.timestamp
                    || (event.timestamp == create.timestamp
                        && event.logid.unwrap_or(0) > create.logid.unwrap_or(0));
                if !after_creation {
                    continue;
                }
                // 双方都有历史页面 ID 时按 ID 判定同一页面，否则按当前标题推断
                let same_page = match (create.logpage, event.logpage) {
                    (Some(created), Some(moved)) => created == moved,
                    _ => event.title == current,
                };
                if !same_page {
                    continue;
                }
                let Some(target) = event
                    .params
                    .as_ref()
                    .and_then(|params| params.target_title.clone())
                else {
                    continue;
                };
                // 移动事件按时间只应用一次，页面可移回曾用名（A → B → A → C）
                current = target;
                main_namespace =
                    event.params.as_ref().and_then(|params| params.target_ns) == Some(0);
                needs_review |= event.logpage.is_none();
            }
            ResolvedCreation {
                title: current,
                timestamp: create.timestamp.clone(),
                logid: create.logid,
                logpage: create.logpage,
                needs_review,
                main_namespace,
            }
        })
        .collect()
}

/// 检测新增候选，并用最新的页面身份复核待审核记录。
pub(super) async fn detect_candidates(
    query: &MoegirlQuery,
    articles: &[Article],
    previous: &ScanState,
) -> Result<ScanState, ToolError> {
    let start = match previous.last_end.clone() {
        Some(last_end) => last_end,
        None => {
            let latest = articles
                .iter()
                .map(|article| article.creation_date.as_str())
                .filter(|date| is_valid_date(date))
                .max()
                .ok_or_else(|| {
                    ToolError::new(
                        "article_creation_date_baseline_missing",
                        [],
                        "表格中没有可用的创建时间基准，无法确定增量起点",
                    )
                })?;
            stats_day_start_utc(latest)?
        }
    };
    // 本次扫描固定 UTC 终点，创建与移动日志使用同一时间范围
    let end = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);

    let creates = query.log_events("create", &start, &end).await?;
    let moves = query.log_events("move", &start, &end).await?;

    let resolved = resolve_creations(&creates, &moves);
    let mut titles: Vec<String> = resolved
        .iter()
        .filter(|entry| entry.main_namespace)
        .map(|entry| entry.title.clone())
        .collect();
    let pending = pending_titles(&previous.candidates, &moves);
    titles.extend(pending.iter().map(|(_, title)| title.clone()));
    titles.sort_unstable();
    titles.dedup();

    let pages = query.page_data(&titles).await?;
    let mut candidates = reconcile_candidates(articles, &pages, &pending, resolved);
    let titles: Vec<String> = candidates
        .iter()
        .map(|candidate| &candidate.row)
        .filter(|row| row.ja.is_empty() && row.brand.is_empty() && row.release_date.is_empty())
        .map(|row| row.title.clone())
        .collect();
    let wikitexts = query.page_wikitexts(&titles).await?;
    for candidate in &mut candidates {
        let row = &mut candidate.row;
        if let Some(wikitext) = wikitexts.get(&row.title) {
            row.ja = extract_ja(wikitext);
            row.brand = extract_brand(wikitext);
            row.release_date = extract_release_date(wikitext);
        }
    }

    Ok(ScanState {
        last_end: Some(end),
        candidates,
    })
}

/// 用扫描期间的移动日志找到待审核条目。移动时可能未保留旧标题的重定向。
fn pending_titles<'a>(
    candidates: &'a [UpdateCandidate],
    moves: &[LogEvent],
) -> Vec<(&'a UpdateCandidate, String)> {
    let mut latest: HashMap<i64, &LogEvent> = HashMap::new();
    let moves = moves.iter().filter(|event| {
        event
            .params
            .as_ref()
            .and_then(|params| params.target_title.as_deref())
            .is_some_and(|title| !title.is_empty())
    });
    for event in moves {
        if let Some(id) = event.logpage {
            let previous = latest.entry(id).or_insert(event);
            if (&event.timestamp, event.logid) > (&previous.timestamp, previous.logid) {
                *previous = event;
            }
        }
    }
    candidates
        .iter()
        .map(|candidate| {
            let title = candidate
                .page_id
                .and_then(|id| latest.get(&id))
                .and_then(|event| event.params.as_ref())
                .and_then(|params| params.target_title.as_ref())
                .unwrap_or(&candidate.row.title);
            (candidate, title.clone())
        })
        .collect()
}

/// 分类判定使用萌百原始分类，写入候选时再去掉展示无需的分类。
fn reconcile_candidates(
    articles: &[Article],
    pages: &PageMap,
    pending: &[(&UpdateCandidate, String)],
    resolved: Vec<ResolvedCreation>,
) -> Vec<UpdateCandidate> {
    let existing_titles = existing_title_keys(articles);
    let eligible = |page: &&PageInfo| {
        page.page_id.is_some()
            && page.namespace == Some(0)
            && !page.is_disambiguation()
            && page
                .categories
                .iter()
                .any(|category| category == "日本游戏作品")
            && page
                .categories
                .iter()
                .any(|category| GAME_CATEGORIES.contains(&category.as_str()))
            && !page
                .known_titles()
                .any(|title| existing_titles.contains(&title.to_lowercase()))
    };
    let mut candidates: HashMap<String, UpdateCandidate> = HashMap::new();
    for (candidate, title) in pending {
        let Some(page) = pages.get(title).filter(eligible) else {
            continue;
        };
        let mut restored = (*candidate).clone();
        if restored.page_id != page.page_id {
            // 同名重建后，旧页面的日期和预填字段不能用于当前页面。
            if restored.page_id.is_some() {
                continue;
            }
            restored.row.creation_date.clear();
            restored.row.ja.clear();
            restored.row.brand.clear();
            restored.row.release_date.clear();
            restored.row.needs_review = true;
        }
        restored.row.title = page.title.clone();
        restored.page_id = page.page_id;
        restored.row.categories = display_categories(page);
        candidates.insert(page.title.to_lowercase(), restored);
    }

    // 同一规范标题下，优先采纳身份一致的日志，再比较创建时间。
    let mut resolved = resolved;
    resolved.sort_by(|a, b| (&a.timestamp, a.logid).cmp(&(&b.timestamp, b.logid)));
    for entry in resolved.into_iter().filter(|entry| entry.main_namespace) {
        let Some(page) = pages.get(&entry.title).filter(eligible) else {
            continue;
        };
        if entry.logpage.is_some() && entry.logpage != page.page_id {
            continue;
        }
        let Some(date) = stats_date(&entry.timestamp) else {
            continue;
        };
        let uncertain = entry.needs_review || entry.logpage.is_none();
        let key = page.title.to_lowercase();
        if let Some(existing) = candidates.get(&key).map(|candidate| &candidate.row) {
            let keep = match (existing.needs_review, uncertain) {
                (false, true) => true,
                (true, false) => false,
                _ => !existing.creation_date.is_empty() && existing.creation_date <= date,
            };
            if keep {
                continue;
            }
        }
        candidates.insert(
            key,
            UpdateCandidate {
                row: ReviewRow {
                    ja: String::new(),
                    title: page.title.clone(),
                    brand: String::new(),
                    release_date: String::new(),
                    creation_date: date,
                    categories: display_categories(page),
                    needs_review: uncertain,
                },
                page_id: page.page_id,
            },
        );
    }

    let mut candidates: Vec<_> = candidates.into_values().collect();
    candidates.sort_by(|a, b| {
        (&a.row.creation_date, &a.row.title).cmp(&(&b.row.creation_date, &b.row.title))
    });
    candidates
}

#[cfg(test)]
mod tests {
    use super::{
        reconcile_candidates, resolve_creations, stats_date, stats_day_start_utc, UpdateCandidate,
    };
    use crate::moegirl::query::{test_page_map, LogEvent, LogEventParams};
    use serde_json::json;

    /// 构造日志事件
    fn event(
        title: &str,
        timestamp: &str,
        logid: u64,
        logpage: Option<i64>,
        target: Option<(&str, i64)>,
    ) -> LogEvent {
        LogEvent {
            logid: Some(logid),
            title: title.to_string(),
            timestamp: timestamp.to_string(),
            logpage,
            params: target.map(|(target_title, target_ns)| LogEventParams {
                target_ns: Some(target_ns),
                target_title: Some(target_title.to_string()),
            }),
        }
    }

    /// 按历史页面 ID 追踪标题，可处理移回曾用名
    #[test]
    fn resolves_move_chains() {
        let creates = vec![event("A", "2026-01-01T00:00:00Z", 1, Some(10), None)];
        let moves = vec![
            event("A", "2026-01-02T00:00:00Z", 2, Some(10), Some(("B", 0))),
            event("B", "2026-01-03T00:00:00Z", 3, Some(10), Some(("A", 0))),
            event("A", "2026-01-04T00:00:00Z", 4, Some(10), Some(("C", 0))),
        ];
        let resolved = resolve_creations(&creates, &moves);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].title, "C");
        assert!(!resolved[0].needs_review);
    }

    /// 创建和移动处在同一秒时，按日志 ID 追踪跨命名空间的移动。
    #[test]
    fn follows_moves_out_and_back_to_main_namespace() {
        let time = "2026-01-02T00:00:00Z";
        let creates = [event("作品", time, 1, Some(42), None)];
        let moves = [
            event("作品", time, 2, Some(42), Some(("用户:作品", 2))),
            event("用户:作品", time, 3, Some(42), Some(("新标题", 0))),
        ];
        let resolved = resolve_creations(&creates, &moves);
        assert_eq!(resolved[0].title, "新标题");
        assert!(resolved[0].main_namespace);
    }

    /// 原始分类用于筛选，同名重建后使用新页面的创建记录。
    #[test]
    fn detects_candidate_from_paginated_response_after_title_reuse() {
        let title = String::from("作品甲");
        let pages = test_page_map(
            std::slice::from_ref(&title),
            vec![
                json!({"pages": [{"title": title, "pageid": 42, "ns": 0,
                "categories": [{"title": "Category:日本游戏作品"}]}]}),
                json!({"pages": [{"title": title, "pageid": 42,
                "categories": [{"title": "Category:视觉小说"}]}]}),
            ],
        );
        let pending: UpdateCandidate = serde_json::from_value(json!({
            "title": title, "pageId": 10, "creationDate": "2026-01-01", "ja": "已删除的旧页面"
        }))
        .unwrap();
        let creates = [
            event(&title, "2026-01-01T10:00:00Z", 1, Some(10), None),
            event(&title, "2026-01-03T10:00:00Z", 2, Some(42), None),
        ];
        let candidates = reconcile_candidates(
            &[],
            &pages,
            &[(&pending, title.clone())],
            resolve_creations(&creates, &[]),
        );
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].page_id, Some(42));
        assert_eq!(candidates[0].row.creation_date, "2026-01-03");
        assert_eq!(candidates[0].row.categories, ["视觉小说"]);
        assert!(candidates[0].row.ja.is_empty());
        assert!(!candidates[0].row.needs_review);
    }

    /// 缺少历史页面 ID 时按标题推断并标记待核对，并记录最终命名空间
    #[test]
    fn resolves_title_without_log_page() {
        let creates = vec![event("A", "2026-01-01T00:00:00Z", 1, None, None)];
        let moves = vec![
            event("A", "2026-01-02T00:00:00Z", 2, None, Some(("B", 0))),
            event("B", "2026-01-03T00:00:00Z", 3, None, Some(("C", 1))),
        ];
        let resolved = resolve_creations(&creates, &moves);
        assert_eq!(resolved[0].title, "C");
        assert!(!resolved[0].main_namespace);
        assert!(resolved[0].needs_review);
    }

    /// 统计时区按 Asia/Shanghai 换算查询起点与创建日期
    #[test]
    fn converts_stats_timezone() {
        assert_eq!(
            stats_day_start_utc("2026-01-02").unwrap(),
            "2026-01-01T16:00:00Z"
        );
        assert_eq!(
            stats_date("2026-01-01T15:59:59Z").as_deref(),
            Some("2026-01-01")
        );
        assert_eq!(
            stats_date("2026-01-01T16:00:00Z").as_deref(),
            Some("2026-01-02")
        );
    }
}
