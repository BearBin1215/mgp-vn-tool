//! 条目统计命令协调飞书写入、萌百查询和本地快照。

mod cache;
mod candidates;
mod feishu;
mod wikitext;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::ToolError;
use crate::moegirl::query::{MoegirlQuery, PageInfo, PageMap};
pub(crate) use cache::read_snapshot;
use cache::{now_stamp, read_snapshot_lenient, save_snapshot, ArticleSnapshot};
use candidates::{detect_candidates, is_valid_date, ReviewRow, ScanState};
use feishu::{AppendOutcome, AppendVerification, FeishuRow};

/// 条目数据
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Article {
    /// 日文原名
    pub ja: String,
    /// 条目名
    pub title: String,
    /// 制作组织
    #[serde(default)]
    pub brand: String,
    /// 游戏发行时间
    #[serde(default)]
    pub release_date: String,
    /// 条目创建时间
    #[serde(default)]
    pub creation_date: String,
    /// 分类
    #[serde(default)]
    pub categories: Vec<String>,
    /// 重定向目标（有值时表示该条目被重定向）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
    /// 重定向到该条目的页面列表
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redirects: Vec<String>,
}

/// 统计页面读取已保存的条目和同步时间。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleList {
    articles: Vec<Article>,
    updated_at: String,
}

impl From<ArticleSnapshot> for ArticleList {
    /// 扫描进度只供后端恢复审核。
    fn from(snapshot: ArticleSnapshot) -> Self {
        Self {
            articles: snapshot.articles,
            updated_at: snapshot.updated_at,
        }
    }
}

/// 刷新结果：已保存快照 + 降级警告
#[derive(Serialize)]
pub struct RefreshArticlesResult {
    pub snapshot: ArticleList,
    pub warnings: Vec<ToolError>,
}

/// 检查更新结果：已保存快照 + 待审核候选 + 检测失败原因
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckArticlesResult {
    pub snapshot: ArticleList,
    pub candidates: Vec<ReviewRow>,
    /// 检测未完成时的失败原因；此时候选沿用上次结果
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detection_failed: Option<ToolError>,
    pub warnings: Vec<ToolError>,
}

/// 追加确认与本地刷新分开报告，避免把已提交的行当成写入失败。
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum AppendArticlesResult {
    Written {
        written: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<ArticleList>,
        warnings: Vec<ToolError>,
    },
    Failed {
        failure: ToolError,
    },
    Unknown {
        failure: ToolError,
    },
}

/// 统计写命令的进程内互斥，串行化本地缓存与飞书写入
fn write_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &LOCK
}

/// 将飞书行转换为条目，按标题继承上一份快照的萌百资料
fn merge_feishu_rows(rows: Vec<FeishuRow>, previous: &ArticleSnapshot) -> Vec<Article> {
    let cache: HashMap<&str, &Article> = previous
        .articles
        .iter()
        .map(|article| (article.title.as_str(), article))
        .collect();
    rows.into_iter()
        .map(|row| {
            let cached = cache.get(row.title.as_str());
            Article {
                ja: row.original_name,
                title: row.title,
                brand: row.brand,
                release_date: row.release_date,
                creation_date: row.creation_date,
                categories: cached.map(|a| a.categories.clone()).unwrap_or_default(),
                redirect: cached.and_then(|a| a.redirect.clone()),
                redirects: cached.map(|a| a.redirects.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

/// 读取并保存飞书列表，同时保留已缓存的萌百资料和扫描进度。
async fn sync_from_feishu(
    app: &tauri::AppHandle,
    previous: ArticleSnapshot,
) -> Result<ArticleSnapshot, ToolError> {
    let rows = feishu::fetch_sheet(app).await?;
    let snapshot = ArticleSnapshot {
        articles: merge_feishu_rows(rows, &previous),
        updated_at: now_stamp(),
        scan: previous.scan,
    };
    save_snapshot(app, &snapshot)?;
    Ok(snapshot)
}

/// 统计表省略以「作品」结尾的分类，以及与去掉消歧义后缀的条目标题同名的分类。
fn display_categories(page: &PageInfo) -> Vec<String> {
    let base = base_title(&page.title);
    page.categories
        .iter()
        .filter(|category| !category.ends_with("作品") && category.as_str() != base)
        .cloned()
        .collect()
}

fn base_title(title: &str) -> &str {
    let trimmed = title.trim();
    trimmed
        .strip_suffix(')')
        .and_then(|base| base.split_once('('))
        .map_or(trimmed, |(base, _)| base.trim())
}

/// 更新本次确认查询过的条目。明确缺页也包含在查询结果中。
fn apply_page_data(articles: &mut [Article], data: &PageMap) {
    for article in articles {
        if let Some(entry) = data.get(&article.title) {
            article.categories = display_categories(entry);
            article.redirect.clone_from(&entry.redirect_to);
            article.redirects.clone_from(&entry.page_redirects);
        }
    }
}

/// 读取本地条目快照，供应用启动与离线浏览
#[tauri::command]
pub async fn load_articles(app: tauri::AppHandle) -> Result<ArticleList, ToolError> {
    read_snapshot(&app).map(Into::into)
}

/// 追加和增量检查只补齐缺分类的条目。
fn page_data_titles(articles: &[Article], full: bool) -> Vec<String> {
    articles
        .iter()
        .filter(|article| full || article.categories.is_empty())
        .map(|article| article.title.clone())
        .collect()
}

/// 查询成功并保存后才替换调用方持有的快照。
async fn save_page_data(
    app: &tauri::AppHandle,
    query: &MoegirlQuery,
    snapshot: &mut ArticleSnapshot,
    titles: &[String],
) -> Result<(), ToolError> {
    let data = query.page_data(titles).await?;
    let mut updated = snapshot.clone();
    apply_page_data(&mut updated.articles, &data);
    save_snapshot(app, &updated)?;
    *snapshot = updated;
    Ok(())
}

/// 有待更新的标题时才向萌百查询。
async fn refresh_page_data(
    app: &tauri::AppHandle,
    snapshot: &mut ArticleSnapshot,
    full: bool,
) -> Result<(), ToolError> {
    let titles = page_data_titles(&snapshot.articles, full);
    if titles.is_empty() {
        return Ok(());
    }
    let query = MoegirlQuery::new(app).await?;
    save_page_data(app, &query, snapshot, &titles).await
}

/// 读取飞书列表并刷新萌百分类和重定向。
#[tauri::command]
pub async fn refresh_articles(app: tauri::AppHandle) -> Result<RefreshArticlesResult, ToolError> {
    let _guard = write_lock().lock().await;
    let mut warnings = Vec::new();
    let previous = read_snapshot_lenient(&app, &mut warnings);
    let mut snapshot = sync_from_feishu(&app, previous).await?;
    if let Err(error) = refresh_page_data(&app, &mut snapshot, true).await {
        warnings.push(error);
    }
    Ok(RefreshArticlesResult {
        snapshot: snapshot.into(),
        warnings,
    })
}

/// 补齐缺少的资料并检查新增条目，扫描进度和候选随同一份快照保存。
async fn scan_articles(
    app: &tauri::AppHandle,
    snapshot: &mut ArticleSnapshot,
) -> Result<(), ToolError> {
    let query = MoegirlQuery::new(app).await?;
    let titles = page_data_titles(&snapshot.articles, false);
    if !titles.is_empty() {
        save_page_data(app, &query, snapshot, &titles).await?;
    }
    let empty_scan = ScanState::default();
    let previous = snapshot.scan.as_ref().unwrap_or(&empty_scan);
    let scan = detect_candidates(&query, &snapshot.articles, previous).await?;
    let previous = snapshot.scan.replace(scan);
    if let Err(error) = save_snapshot(app, snapshot) {
        snapshot.scan = previous;
        return Err(error);
    }
    Ok(())
}

/// 同步统计表并检查新增候选。失败时返回上次保存的候选及原因。
#[tauri::command]
pub async fn check_new_articles(app: tauri::AppHandle) -> Result<CheckArticlesResult, ToolError> {
    let _guard = write_lock().lock().await;
    let mut warnings = Vec::new();
    let previous = read_snapshot_lenient(&app, &mut warnings);
    let mut snapshot = sync_from_feishu(&app, previous).await?;
    let detection_failed = scan_articles(&app, &mut snapshot).await.err();
    let mut candidates = snapshot.scan.take().unwrap_or_default().candidates;
    if detection_failed.is_some() && !candidates.is_empty() {
        // 沿用上次候选时，排除本次从飞书读到的新入表条目。
        let recorded: HashSet<_> = snapshot
            .articles
            .iter()
            .map(|article| article.title.to_lowercase())
            .collect();
        candidates.retain(|candidate| !recorded.contains(&candidate.row.title.to_lowercase()));
    }
    let candidates = candidates
        .into_iter()
        .map(|candidate| candidate.row)
        .collect();
    Ok(CheckArticlesResult {
        snapshot: snapshot.into(),
        candidates,
        detection_failed,
        warnings,
    })
}

fn clean_append_rows(rows: Vec<FeishuRow>) -> Result<Vec<FeishuRow>, ToolError> {
    let cleaned: Vec<FeishuRow> = rows
        .into_iter()
        .map(|row| FeishuRow {
            original_name: row.original_name.trim().to_string(),
            title: row.title.trim().to_string(),
            brand: row.brand.trim().to_string(),
            release_date: row.release_date.trim().to_string(),
            creation_date: row.creation_date.trim().to_string(),
        })
        .collect();
    if cleaned.is_empty() {
        return Err(ToolError::new(
            "article_append_empty",
            [],
            "没有要提交的条目",
        ));
    }
    for row in &cleaned {
        if row.original_name.is_empty() || row.title.is_empty() {
            return Err(ToolError::new(
                "article_append_field_missing",
                [("title", json!(row.title))],
                "原名和条目名不能为空",
            ));
        }
        if !is_valid_date(&row.creation_date) {
            return Err(ToolError::new(
                "article_append_creation_date_invalid",
                [("title", json!(row.title))],
                format!("条目「{}」的创建日期无效，请填写 YYYY-MM-DD", row.title),
            ));
        }
        if !row.release_date.is_empty() && !is_valid_date(&row.release_date) {
            return Err(ToolError::new(
                "article_append_release_date_invalid",
                [("title", json!(row.title))],
                format!("条目「{}」的发行时间无效，请填写 YYYY-MM-DD", row.title),
            ));
        }
    }
    Ok(cleaned)
}

/// 回读飞书统计表，核对结果不明的提交批次。
#[tauri::command]
pub async fn verify_article_append(
    app: tauri::AppHandle,
    rows: Vec<FeishuRow>,
) -> Result<AppendVerification, ToolError> {
    let cleaned = clean_append_rows(rows)?;
    let _guard = write_lock().lock().await;
    feishu::verify_append(&app, &cleaned).await
}

/// 提交用户确认的行。确认写入后更新缓存并移除对应候选。
#[tauri::command]
pub async fn append_articles(
    app: tauri::AppHandle,
    rows: Vec<FeishuRow>,
) -> Result<AppendArticlesResult, ToolError> {
    let mut cleaned = clean_append_rows(rows)?;
    cleaned.sort_by(|a, b| a.creation_date.cmp(&b.creation_date));
    let _guard = write_lock().lock().await;
    match feishu::append_rows(&app, &cleaned).await? {
        AppendOutcome::Failed(failure) => Ok(AppendArticlesResult::Failed { failure }),
        AppendOutcome::Unknown(failure) => Ok(AppendArticlesResult::Unknown { failure }),
        AppendOutcome::Written { mut warnings } => {
            let written: Vec<_> = cleaned.into_iter().map(|row| row.title).collect();
            let mut previous = read_snapshot_lenient(&app, &mut warnings);
            if let Some(scan) = previous.scan.as_mut() {
                let written_keys: HashSet<_> = written.iter().collect();
                scan.candidates
                    .retain(|candidate| !written_keys.contains(&candidate.row.title));
                if let Err(error) = save_snapshot(&app, &previous) {
                    warnings.push(error);
                }
            }

            let snapshot = match sync_from_feishu(&app, previous).await {
                Ok(mut snapshot) => {
                    if let Err(error) = refresh_page_data(&app, &mut snapshot, false).await {
                        warnings.push(error);
                    }
                    Some(snapshot.into())
                }
                Err(error) => {
                    warnings.push(ToolError::new(
                        "articles_refresh_failed",
                        [("detail", json!(error.detail))],
                        format!(
                            "数据已写入，但刷新本地缓存失败，请手动更新: {}",
                            error.detail
                        ),
                    ));
                    None
                }
            };

            Ok(AppendArticlesResult::Written {
                written,
                snapshot,
                warnings,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        base_title, display_categories, merge_feishu_rows, page_data_titles, Article,
        ArticleSnapshot, FeishuRow,
    };
    use crate::moegirl::query::test_page_map;

    #[test]
    fn strips_paren_suffix() {
        assert_eq!(base_title("雫(Leaf)"), "雫");
        assert_eq!(base_title("a(b)c(d)"), "a");
        assert_eq!(base_title("无括号"), "无括号");
        assert_eq!(base_title("  空白  "), "空白");
        assert_eq!(base_title("只有尾括号("), "只有尾括号(");
    }

    #[test]
    fn excludes_redundant_categories() {
        let title = "雫(Leaf)";
        let pages = test_page_map(
            &[title.into()],
            vec![serde_json::json!({
                "pages": [{
                    "title": title, "pageid": 1, "ns": 0, "categories": [
                        {"title": "Category:日本游戏作品"},
                        {"title": "Category:Leaf作品"},
                        {"title": "Category:雫"},
                        {"title": "Category:视觉小说"},
                        {"title": "Category:消歧义页"}
                    ]
                }]
            })],
        );
        assert_eq!(display_categories(&pages[title]), ["消歧义页", "视觉小说"]);
    }

    #[test]
    fn append_keeps_cached_categories_and_queries_new_titles() {
        let old_titles: Vec<_> = (0..871).map(|i| format!("条目{i}")).collect();
        let snapshot = ArticleSnapshot {
            articles: old_titles
                .iter()
                .map(|title| Article {
                    title: title.clone(),
                    ja: title.clone(),
                    categories: vec!["视觉小说".into()],
                    brand: String::new(),
                    release_date: String::new(),
                    creation_date: String::new(),
                    redirect: None,
                    redirects: Vec::new(),
                })
                .collect(),
            ..Default::default()
        };
        let rows = old_titles
            .into_iter()
            .chain(["新增".into()])
            .map(|title| FeishuRow {
                original_name: title.clone(),
                title,
                brand: String::new(),
                release_date: String::new(),
                creation_date: "2026-12-06".into(),
            })
            .collect();
        let articles = merge_feishu_rows(rows, &snapshot);

        assert_eq!(page_data_titles(&articles, false), ["新增"]);
        assert_eq!(page_data_titles(&articles, true).len(), 872);
        assert!(page_data_titles(&snapshot.articles, false).is_empty());
    }
}
