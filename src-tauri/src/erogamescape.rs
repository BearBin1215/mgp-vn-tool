//! 批评空间（ErogameScape）数据查询模块
//!
//! 批评空间通过 POST 请求提交 SQL 语句，返回包含查询结果的 HTML 页面。

pub(crate) mod music;

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{json, Value};

use crate::error::ToolError;
use crate::settings;

/// 批评空间用该日期表示发售日待定。
pub(crate) const PENDING_SELL_DATE: &str = "2050-01-01";

/// 批评空间命令的统一响应。
#[derive(Serialize)]
#[serde(
    tag = "result",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum ErogamescapeResponse<T> {
    Success {
        status_code: String,
        response: T,
    },
    Fail {
        status_code: String,
        response: ErogamescapeFailure,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum ErogamescapeFailure {
    Error(ToolError),
    Message(String),
}

impl<T> ErogamescapeResponse<T> {
    fn success(status_code: impl Into<String>, data: T) -> Self {
        Self::Success {
            status_code: status_code.into(),
            response: data,
        }
    }

    fn failure(status_code: impl Into<String>, error: ToolError) -> Self {
        Self::Fail {
            status_code: status_code.into(),
            response: ErogamescapeFailure::Error(error),
        }
    }

    fn failure_message(status_code: impl Into<String>, message: String) -> Self {
        Self::Fail {
            status_code: status_code.into(),
            response: ErogamescapeFailure::Message(message),
        }
    }
}

/// 批评空间连接配置
struct ErogamescapeSettings {
    /// 批评空间地址（原站或镜像站）
    url: String,
    /// 镜像站登录凭证
    credentials: Option<MirrorCredentials>,
    /// 请求超时时长（秒）
    timeout: u64,
}

#[derive(serde::Deserialize)]
struct MirrorCredentials {
    username: String,
    password: String,
}

impl ErogamescapeSettings {
    /// 创建使用当前请求超时设置的客户端。
    fn client(&self) -> Result<reqwest::Client, reqwest::Error> {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(self.timeout))
            .build()
    }

    /// 已配置完整凭证时，为请求加上 Basic Auth。
    fn authenticate(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.credentials {
            Some(credentials) => {
                request.basic_auth(&credentials.username, Some(&credentials.password))
            }
            None => request,
        }
    }
}

/// 从同一份设置快照读取镜像站账号和密码。
fn read_settings(app: &tauri::AppHandle) -> Result<ErogamescapeSettings, ToolError> {
    let mut saved: HashMap<_, _> = settings::store(app)?.entries().into_iter().collect();
    let credentials = saved
        .remove("erogamescapeCredentials")
        .and_then(|value| serde_json::from_value(value).ok());
    let get_string = |key| saved.get(key).and_then(Value::as_str).map(str::to_owned);

    let url = get_string("erogamescapeUrl")
        .unwrap_or_else(|| "http://erogamescape.dyndns.org/~ap2/ero/toukei_kaiseki".to_string());
    let credentials = credentials.or_else(|| {
        Some(MirrorCredentials {
            username: get_string("erogamescapeUsername")?,
            password: get_string("erogamescapePassword")?,
        })
    });
    let timeout = saved
        .get("erogamescapeTimeout")
        .and_then(Value::as_f64)
        .map(|v| v.max(1.0) as u64)
        .unwrap_or(30);

    Ok(ErogamescapeSettings {
        url,
        credentials,
        timeout,
    })
}

/// 截取文本前500字符用于日志输出
fn log_snippet(text: &str) -> String {
    text.chars().take(500).collect()
}

/// 向批评空间 SQL 接口发送 POST 请求，返回原始 HTML 响应
async fn post_sql(app: &tauri::AppHandle, sql: &str) -> Result<(u16, String), ToolError> {
    let settings = read_settings(app)?;
    let sql_url = format!(
        "{}/sql_for_erogamer_form.php",
        settings.url.trim_end_matches('/')
    );
    let timeout = settings.timeout;

    let client = settings.client()?;
    let req = settings.authenticate(client.post(&sql_url).form(&[("sql", sql)]));
    let resp = req.send().await.map_err(|e| {
        let err = if e.is_timeout() {
            ToolError::new(
                "ero_timeout",
                [("seconds", json!(timeout))],
                format!("请求超时（{timeout}秒）"),
            )
        } else {
            ToolError::new(
                "ero_request_failed",
                [("detail", json!(e.to_string()))],
                format!("请求失败: {e}"),
            )
        };
        log::error!("批评空间请求失败\n  URL: {sql_url}\n  错误: {err}");
        err
    })?;
    let status = resp.status().as_u16();
    let text = resp.text().await?;
    if !(200..300).contains(&status) {
        let snippet = log_snippet(&text);
        log::error!("批评空间请求失败\n  URL: {sql_url}\n  SQL: {sql}\n  状态码: {status}\n  响应: {snippet}");
    }
    Ok((status, text))
}

/// 从 HTML 中解析 `#query_result_main` 内的结果表格，返回 (列名列表, 数据行列表)
///
/// `#query_result_main` 容器内仅有一个结果表格。若未找到数据表格但容器内存在错误提示，
/// 返回该提示文本作为错误，以便上层透传给前端。错误提示可能是 `<p>` 包裹的文本，
/// 也可能是未用 `<p>` 包裹的文本。
fn parse_result_table(html: &str) -> Result<(Vec<String>, Vec<Vec<String>>), ToolError> {
    let document = scraper::Html::parse_document(html);
    let container_selector = scraper::Selector::parse("#query_result_main")
        .map_err(|e| ToolError::raw(format!("{e:?}")))?;
    let tr_selector = scraper::Selector::parse("tr").unwrap();
    let th_selector = scraper::Selector::parse("th").unwrap();
    let td_selector = scraper::Selector::parse("td").unwrap();

    let Some(container) = document.select(&container_selector).next() else {
        return Ok((vec![], vec![]));
    };

    let rows: Vec<_> = container.select(&tr_selector).collect();
    let headers: Vec<String> = rows
        .first()
        .map(|row| {
            row.select(&th_selector)
                .map(|th| th.text().collect::<String>())
                .collect()
        })
        .unwrap_or_default();

    // 提取数据行，跳过表头行。统一 trim 单元格文本，保证返回数据无首尾空白
    let data_rows: Vec<Vec<String>> = rows
        .iter()
        .skip(1)
        .map(|row| {
            row.select(&td_selector)
                .map(|td| td.text().collect::<String>().trim().to_string())
                .collect::<Vec<String>>()
        })
        .filter(|cells| !headers.is_empty() && cells.len() == headers.len())
        .collect();

    if !headers.is_empty() && !data_rows.is_empty() {
        return Ok((headers, data_rows));
    }

    // 未找到有效数据表格时，检查容器内是否有错误提示。查询失败时的实际返回：
    // - 执行成本超限等：<div id="query_result_main"><p>错误信息</p></div>
    // - SQL 语法错误等：<div id="query_result_main">错误信息</div>（无 <p> 包裹）
    // 容器内无表格时，全部文本（无论是否被 <p> 包裹）均视为错误提示；容器为空则返回空结果
    let table_selector = scraper::Selector::parse("table").unwrap();
    if container.select(&table_selector).next().is_some() {
        return Ok((vec![], vec![]));
    }
    let msg = container.text().collect::<String>().trim().to_string();
    if !msg.is_empty() {
        // 上游错误提示为日文/英文原文，不翻译，直接透传展示
        return Err(ToolError::raw(msg));
    }

    Ok((vec![], vec![]))
}

/// 将列名列表构建为列名→索引的映射，供按名称取字段值使用
fn build_col_idx(columns: &[String]) -> HashMap<String, usize> {
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| (c.clone(), i))
        .collect()
}

/// 将结果包装为统一的 `{ statusCode, result, response }` JSON
///
/// HTTP 状态类错误（`ero_http_status`）从参数中提取状态码作为 statusCode，其余记为 0。
async fn wrap_response<T, F, Fut>(f: F) -> ErogamescapeResponse<T>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, ToolError>>,
{
    match f().await {
        Ok(data) => ErogamescapeResponse::success("200", data),
        Err(e) => {
            let status_code = if e.code == "ero_http_status" {
                e.params
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0")
                    .to_string()
            } else {
                "0".to_string()
            };
            log::error!("批评空间查询失败: {e}");
            ErogamescapeResponse::failure(status_code, e)
        }
    }
}

/// 检查 HTTP 状态码，非 2xx 时返回带状态码的错误信息
fn check_status(status: u16) -> Result<(), ToolError> {
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(ToolError::new(
            "ero_http_status",
            [("status", json!(status.to_string()))],
            format!("HTTP {status}"),
        ))
    }
}

/// 转义用户输入用于 SQL LIKE 子句
///
/// 单引号转义为 `''` 防止注入。批评空间后端不支持 `ESCAPE` 子句，故不对 `%`/`_`
/// 做字面量转义（用户输入通配符时按通配符语义匹配，可接受）。
fn escape_sql_like(keyword: &str) -> String {
    keyword.replace('\'', "''")
}

/// 检测批评空间连通性
#[tauri::command]
pub async fn check_connectivity(
    app: tauri::AppHandle,
) -> Result<ErogamescapeResponse<String>, ToolError> {
    let settings = read_settings(&app)?;

    let client = settings.client()?;

    // 向 SQL 执行页而非主页发请求，降低服务器压力并减少响应体积
    let sql_url = format!(
        "{}/sql_for_erogamer_form.php",
        settings.url.trim_end_matches('/')
    );
    let req = settings.authenticate(client.get(&sql_url));

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let err = if e.is_timeout() {
                ToolError::new(
                    "ero_timeout",
                    [("seconds", json!(settings.timeout))],
                    format!("请求超时（{}秒）", settings.timeout),
                )
            } else {
                ToolError::raw(e.to_string())
            };
            log::error!("批评空间连通性检测失败\n  URL: {sql_url}\n  错误: {err}");
            return Ok(ErogamescapeResponse::failure("0", err));
        }
    };

    let status = resp.status();
    let code = status.as_u16();
    // 响应内容，成功时不返回，失败显示完整内容用于分析等
    let response = if status.is_success() {
        String::new()
    } else {
        let text = resp.text().await.unwrap_or_default();
        let snippet = log_snippet(&text);
        log::error!(
            "批评空间连通性检测失败\n  URL: {sql_url}\n  状态码: {code}\n  响应: {snippet}"
        );
        text
    };

    if status.is_success() {
        Ok(ErogamescapeResponse::success(code.to_string(), response))
    } else {
        Ok(ErogamescapeResponse::failure_message(
            code.to_string(),
            response,
        ))
    }
}

/// 批评空间创作者参与单部作品的记录（出演/音乐）
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameRecord {
    /// 担当区分：1=主要，2=次要，3=其他
    pub(crate) shubetu_detail: String,
    /// 参与详情，例如声优配音角色名或歌曲名
    pub(crate) shubetu_detail_name: String,
    /// 游戏名
    pub(crate) game_name: String,
    /// 发售日期
    pub(crate) sell_day: String,
    /// 平台
    pub(crate) model: String,
}

/// 批评空间创作者信息
#[derive(Default)]
pub(crate) struct CreatorInfo {
    pub(crate) name: String,
    /// 假名
    pub(crate) furigana: String,
    /// 个人主页地址
    pub(crate) url: String,
    /// X 用户名
    pub(crate) twitter_username: String,
    /// 个人博客地址
    pub(crate) blog: String,
    /// Pixiv ID
    pub(crate) pixiv: String,
}

/// 游戏关联（Fan Disk / 追加篇 / 重制版）
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameConnection {
    pub(crate) kind: String,
    pub(crate) subject_game_name: String,
    pub(crate) object_game_name: String,
}

/// 批评空间创作者作品查询结果。序列化时只返回表格数据。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatorWorks {
    pub(crate) acting: Vec<GameRecord>,
    pub(crate) music: Vec<GameRecord>,
    #[serde(skip_serializing)]
    pub(crate) creator_info: CreatorInfo,
    pub(crate) game_connections: Vec<GameConnection>,
}

/// 批评空间作品移植版信息
pub(crate) struct WorkTransplant {
    /// 移植版平台（批评空间 model）
    pub(crate) model: String,
    /// 移植版发售日期
    pub(crate) sellday: String,
    /// 移植版制作组织名
    pub(crate) brand: String,
}

/// 批评空间 STAFF/CAST 记录
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StaffRecord {
    /// 职种：1=原画 2=编剧 3=音乐 5=声优 6=歌手 7=其他
    pub(crate) shubetu: String,
    /// 担当区分：1=主要 2=次要 3=其他
    pub(crate) shubetu_detail: String,
    /// 职种细分名（声优为角色名，歌手为 `OP曲「曲名」` 格式）
    pub(crate) shubetu_detail_name: String,
    /// 创作者名
    pub(crate) name: String,
}

/// 批评空间作品详情
pub(crate) struct WorkDetail {
    pub(crate) gamename: String,
    pub(crate) sellday: String,
    pub(crate) model: String,
    pub(crate) shoukai: String,
    pub(crate) dlsite_id: String,
    pub(crate) dlsite_domain: String,
    pub(crate) twitter: String,
    pub(crate) brand: String,
    pub(crate) transplants: Vec<WorkTransplant>,
    pub(crate) sequels: Vec<String>,
    pub(crate) staff: Vec<StaffRecord>,
}

/// 根据创作者 ID 查询其参与的作品，按职种分组返回
///
/// 职业类型（shubetu）编码：5=出演作品（声优），6=音乐。
/// 每条作品记录同时返回担当区分、角色名/歌曲名、游戏名、发售日与平台。
pub(crate) async fn do_query_creator_works(
    app: &tauri::AppHandle,
    creator_id: u64,
) -> Result<CreatorWorks, ToolError> {
    // 查询创作者信息及参与作品
    // game_id 仅后端内部使用，用于追加 Fan Disk/追加篇/重制版 关联查询，不输出到前端 GameRecord
    let sql = format!(
        "SELECT c.name, c.furigana, c.url, c.twitter_username, c.blog, c.pixiv, \
         s.shubetu, s.shubetu_detail, s.shubetu_detail_name, \
         g.id AS game_id, g.gamename, g.sellday, g.model \
         FROM createrlist c \
         LEFT JOIN shokushu s ON c.id = s.creater \
         LEFT JOIN gamelist g ON s.game = g.id \
         WHERE c.id = {creator_id};"
    );

    let (status, html) = post_sql(app, &sql).await?;
    check_status(status)?;
    let (columns, rows) = parse_result_table(&html)?;

    let col_idx = build_col_idx(&columns);

    // 从第一行提取创作者信息（所有行的 c.* 字段相同）
    let creator_info = rows
        .first()
        .map(|row| {
            let get = |field: &str| -> String {
                col_idx
                    .get(field)
                    .and_then(|&i| row.get(i))
                    .cloned()
                    .unwrap_or_default()
            };
            CreatorInfo {
                name: get("name"),
                furigana: get("furigana"),
                url: get("url"),
                twitter_username: get("twitter_username"),
                blog: get("blog"),
                pixiv: get("pixiv"),
            }
        })
        .unwrap_or_default();

    // 提取参与作品
    let shubetu_idx = col_idx.get("shubetu").copied().unwrap_or(0);
    let game_id_idx = col_idx.get("game_id").copied();
    let mut acting = Vec::new();
    let mut music = Vec::new();
    // 收集本次结果集中的游戏 ID（去重），用于追加 Fan Disk/追加篇/重制版 关联查询
    let mut game_ids: Vec<String> = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for row in &rows {
        if row.get(shubetu_idx).map(|s| s.as_str()) == Some("") {
            continue;
        }

        // 收集非空游戏 ID（去重）
        if let Some(id) = game_id_idx.and_then(|idx| row.get(idx)) {
            if !id.is_empty() && seen_ids.insert(id.clone()) {
                game_ids.push(id.clone());
            }
        }

        // 直接从 col_idx 查找字段，避免每行构建临时 HashMap
        let get = |field: &str| -> &str {
            col_idx
                .get(field)
                .and_then(|&i| row.get(i))
                .map(|s| s.as_str())
                .unwrap_or("")
        };

        let record = GameRecord {
            shubetu_detail: get("shubetu_detail").to_string(),
            shubetu_detail_name: get("shubetu_detail_name").to_string(),
            game_name: get("gamename").to_string(),
            sell_day: get("sellday").to_string(),
            model: get("model").to_string(),
        };

        match row.get(shubetu_idx).map(|s| s.as_str()) {
            Some("5") => acting.push(record),
            Some("6") => music.push(record),
            _ => {}
        }
    }

    // 查询 Fan Disk/追加篇/重制版 关联（subject=衍生作品，object=原作）
    let game_connections = query_game_connections(app, &game_ids).await;

    Ok(CreatorWorks {
        acting,
        music,
        creator_info,
        game_connections,
    })
}

/// 查询给定游戏 ID 列表的 Fan Disk / 追加篇 / 重制版 关联
///
/// 关联方向：subject=衍生作品，object=原作。
/// 查询失败时记录日志并返回空数组，不阻断主流程。
async fn query_game_connections(
    app: &tauri::AppHandle,
    game_ids: &[String],
) -> Vec<GameConnection> {
    if game_ids.is_empty() {
        return Vec::new();
    }

    // 每个 id 经 parse::<u64> 校验后重新序列化，确保 IN 子句中均为纯数字，无 SQL 注入风险
    let ids_list = game_ids
        .iter()
        .map(|id| id.parse::<u64>().unwrap_or(0).to_string())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT c.kind, g1.gamename AS subject_name, g2.gamename AS object_name \
         FROM connection_between_lists_of_games c \
         JOIN gamelist g1 ON c.game_subject = g1.id \
         JOIN gamelist g2 ON c.game_object = g2.id \
         WHERE c.kind IN ('fandisk','apend','remake') AND c.game_subject IN ({ids_list});"
    );

    let result = async {
        let (status, html) = post_sql(app, &sql).await?;
        check_status(status)?;
        let (columns, rows) = parse_result_table(&html)?;
        let col_idx = build_col_idx(&columns);

        let kind_idx = col_idx.get("kind").copied();
        let subject_idx = col_idx.get("subject_name").copied();
        let object_idx = col_idx.get("object_name").copied();

        let connections: Vec<GameConnection> = rows
            .iter()
            .filter_map(|row| {
                let kind = kind_idx.and_then(|i| row.get(i))?;
                let subject = subject_idx.and_then(|i| row.get(i))?;
                let object = object_idx.and_then(|i| row.get(i))?;
                Some(GameConnection {
                    kind: kind.clone(),
                    subject_game_name: subject.clone(),
                    object_game_name: object.clone(),
                })
            })
            .collect();
        Ok::<Vec<GameConnection>, ToolError>(connections)
    }
    .await;

    match result {
        Ok(conns) => conns,
        Err(e) => {
            log::warn!("游戏关联查询失败，跳过管道内链生成: {e}");
            Vec::new()
        }
    }
}

/// 按名称搜索创作者，返回匹配的 id 和 name 列表
///
/// 使用 LIKE 进行模糊匹配，最多返回 10 条结果
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatorSearchResult {
    id: String,
    name: String,
    voice_count: Option<String>,
    music_count: Option<String>,
}

#[tauri::command]
pub async fn search_creators(
    app: tauri::AppHandle,
    keyword: String,
) -> Result<ErogamescapeResponse<Vec<CreatorSearchResult>>, ToolError> {
    Ok(wrap_response(|| do_search_creators(&app, &keyword)).await)
}

async fn do_search_creators(
    app: &tauri::AppHandle,
    keyword: &str,
) -> Result<Vec<CreatorSearchResult>, ToolError> {
    // 转义单引号（关键词由用户输入）
    let safe_keyword = escape_sql_like(keyword);
    // 同时统计出演和音乐记录。声优搜索只返回有出演记录的创作者。
    let sql = format!(
        "SELECT c.id, c.name, \
            SUM(CASE WHEN s.shubetu = 5 THEN 1 ELSE 0 END) AS voice_count, \
            SUM(CASE WHEN s.shubetu = 6 THEN 1 ELSE 0 END) AS music_count \
         FROM createrlist c \
         JOIN shokushu s ON s.creater = c.id AND s.shubetu IN (5, 6) \
         WHERE c.name LIKE '%{safe_keyword}%' \
         GROUP BY c.id, c.name \
         HAVING SUM(CASE WHEN s.shubetu = 5 THEN 1 ELSE 0 END) >= 1 \
         LIMIT 10;"
    );

    let (status, html) = post_sql(app, &sql).await?;
    check_status(status)?;
    let (columns, rows) = parse_result_table(&html)?;

    let col_idx = build_col_idx(&columns);

    let results: Vec<CreatorSearchResult> = rows
        .iter()
        .filter_map(|row| {
            Some(CreatorSearchResult {
                id: col_idx.get("id").and_then(|&i| row.get(i))?.clone(),
                name: col_idx.get("name").and_then(|&i| row.get(i))?.clone(),
                voice_count: col_idx
                    .get("voice_count")
                    .and_then(|&i| row.get(i))
                    .cloned(),
                music_count: col_idx
                    .get("music_count")
                    .and_then(|&i| row.get(i))
                    .cloned(),
            })
        })
        .collect();

    Ok(results)
}

/// 按名称搜索作品（游戏），返回匹配的 id、游戏名、发售日、制作组织名列表
///
/// gamelist.brandname 是 brandlist.id 的外键，需 JOIN brandlist 取制作组织名称。
/// 使用 LIKE 对 gamename 进行模糊匹配，最多返回 10 条结果
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameSearchResult {
    id: String,
    gamename: String,
    sellday: String,
    brandname: Option<String>,
    default_title: String,
    date_status: GameDateStatus,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum GameDateStatus {
    Known,
    Pending,
    Unknown,
}

#[tauri::command]
pub async fn search_games(
    app: tauri::AppHandle,
    keyword: String,
) -> Result<ErogamescapeResponse<Vec<GameSearchResult>>, ToolError> {
    Ok(wrap_response(|| do_search_games(&app, &keyword)).await)
}

async fn do_search_games(
    app: &tauri::AppHandle,
    keyword: &str,
) -> Result<Vec<GameSearchResult>, ToolError> {
    // 转义单引号（关键词由用户输入）
    let safe_keyword = escape_sql_like(keyword);
    let sql = format!(
        "SELECT g.id, g.gamename, g.sellday, b.brandname AS brand \
         FROM gamelist g \
         LEFT JOIN brandlist b ON g.brandname = b.id \
         WHERE g.gamename LIKE '%{safe_keyword}%' \
         LIMIT 10;"
    );

    let (status, html) = post_sql(app, &sql).await?;
    check_status(status)?;
    let (columns, rows) = parse_result_table(&html)?;

    let col_idx = build_col_idx(&columns);

    let results: Vec<GameSearchResult> = rows
        .iter()
        .filter_map(|row| {
            let id = col_idx.get("id").and_then(|&i| row.get(i))?;
            let gamename = col_idx.get("gamename").and_then(|&i| row.get(i))?;
            let sellday = col_idx
                .get("sellday")
                .and_then(|&i| row.get(i))
                .cloned()
                .unwrap_or_default();
            let brandname = col_idx.get("brand").and_then(|&i| row.get(i)).cloned();
            // 将批评空间的待定日期转换为独立状态，保留原日期供排序。
            let date_status = if sellday == PENDING_SELL_DATE {
                GameDateStatus::Pending
            } else if sellday.is_empty() {
                GameDateStatus::Unknown
            } else {
                GameDateStatus::Known
            };
            Some(GameSearchResult {
                id: id.clone(),
                gamename: gamename.clone(),
                sellday,
                brandname,
                default_title: crate::text::normalize_title_punctuation(gamename),
                date_status,
            })
        })
        .collect();

    Ok(results)
}

/// 根据作品 ID 查询作品详情，用于作品条目生成
///
/// 返回作品自身信息（gamename/sellday/model/brand）及关联作品：
/// - transplants: 类型为 transplant 的移植作品（本作品为原作 game_object，移植版为 game_subject），
///   提供其平台 model 与制作组织 brand，用于补充平台与发行商字段
/// - sequels: 类型为 sequel 的续作（本作品为原作 game_object，续作为 game_subject）的游戏名列表
pub(crate) async fn do_query_work_detail(
    app: &tauri::AppHandle,
    work_id: u64,
) -> Result<WorkDetail, ToolError> {
    // 作品自身信息：gamename/sellday/model/brand（brandlist JOIN 取制作组织名）
    // 额外取 shoukai(官网URL)/dlsite_id/dlsite_domain/twitter 用于外部链接章节
    let own_sql = format!(
        "SELECT g.gamename, g.sellday, g.model, g.shoukai, g.dlsite_id, g.dlsite_domain, g.twitter, b.brandname AS brand \
         FROM gamelist g \
         LEFT JOIN brandlist b ON g.brandname = b.id \
         WHERE g.id = {work_id};"
    );
    let (status, html) = post_sql(app, &own_sql).await?;
    check_status(status)?;
    let (columns, rows) = parse_result_table(&html)?;

    if rows.is_empty() {
        return Err(ToolError::new(
            "ero_work_not_found",
            [("work_id", json!(work_id))],
            format!("未找到作品 id={work_id} 的信息"),
        ));
    }

    let col_idx = build_col_idx(&columns);

    let get = |field: &str| -> String {
        rows.first()
            .and_then(|row| col_idx.get(field).and_then(|&i| row.get(i)).cloned())
            .unwrap_or_default()
    };
    let gamename = get("gamename");
    let sellday = get("sellday");
    let model = get("model");
    let shoukai = get("shoukai");
    let dlsite_id = get("dlsite_id");
    let dlsite_domain = get("dlsite_domain");
    let twitter = get("twitter");
    let brand = get("brand");

    // 关联作品：transplant（移植）与 sequel（续作），本作品为原作 game_object
    let conn_sql = format!(
        "SELECT c.kind, g.gamename, g.model, g.sellday, b.brandname AS brand \
         FROM connection_between_lists_of_games c \
         JOIN gamelist g ON c.game_subject = g.id \
         LEFT JOIN brandlist b ON g.brandname = b.id \
         WHERE c.kind IN ('transplant','sequel') AND c.game_object = {work_id};"
    );
    // 关联查询为辅助信息，失败时不阻断主流程
    let transplants_and_sequels = async {
        let (status, html) = post_sql(app, &conn_sql).await?;
        check_status(status)?;
        let (columns, rows) = parse_result_table(&html)?;
        let col_idx = build_col_idx(&columns);
        let kind_idx = col_idx.get("kind").copied();
        let gamename_idx = col_idx.get("gamename").copied();
        let model_idx = col_idx.get("model").copied();
        let sellday_idx = col_idx.get("sellday").copied();
        let brand_idx = col_idx.get("brand").copied();

        let mut transplants: Vec<WorkTransplant> = Vec::new();
        let mut sequels: Vec<String> = Vec::new();
        for row in &rows {
            let kind = kind_idx
                .and_then(|i| row.get(i))
                .map(|s| s.as_str())
                .unwrap_or("");
            match kind {
                "transplant" => {
                    let m = model_idx
                        .and_then(|i| row.get(i))
                        .cloned()
                        .unwrap_or_default();
                    let s = sellday_idx
                        .and_then(|i| row.get(i))
                        .cloned()
                        .unwrap_or_default();
                    let b = brand_idx
                        .and_then(|i| row.get(i))
                        .cloned()
                        .unwrap_or_default();
                    transplants.push(WorkTransplant {
                        model: m,
                        sellday: s,
                        brand: b,
                    });
                }
                "sequel" => {
                    let name = gamename_idx
                        .and_then(|i| row.get(i))
                        .cloned()
                        .unwrap_or_default();
                    if !name.is_empty() {
                        sequels.push(name);
                    }
                }
                _ => {}
            }
        }
        Ok::<(Vec<WorkTransplant>, Vec<String>), ToolError>((transplants, sequels))
    }
    .await;

    let (transplants, sequels) = match transplants_and_sequels {
        Ok(v) => v,
        Err(e) => {
            log::warn!("作品关联查询失败 (work_id={work_id})，跳过移植/续作信息: {e}");
            (Vec::new(), Vec::new())
        }
    };

    // STAFF/CAST/歌手：合并查询 shubetu IN (1原画,2编剧,3音乐,5声优,6歌手,7其他)，
    // 前端按 shubetu 分流到 STAFF、CAST 与音乐（歌手）。一次请求减少 HTTP 往返、保证数据一致。
    let staff_sql = format!(
        "SELECT s.shubetu, s.shubetu_detail, s.shubetu_detail_name, c.name AS staff_name \
         FROM shokushu s \
         JOIN createrlist c ON s.creater = c.id \
         WHERE s.game = {work_id} AND s.shubetu IN (1,2,3,5,6,7);"
    );
    let staff = async {
        let (status, html) = post_sql(app, &staff_sql).await?;
        check_status(status)?;
        let (columns, rows) = parse_result_table(&html)?;
        let col_idx = build_col_idx(&columns);
        let shubetu_idx = col_idx.get("shubetu").copied();
        let detail_idx = col_idx.get("shubetu_detail").copied();
        let detail_name_idx = col_idx.get("shubetu_detail_name").copied();
        let name_idx = col_idx.get("staff_name").copied();
        let staff: Vec<StaffRecord> = rows
            .iter()
            .filter_map(|row| {
                let shubetu = shubetu_idx.and_then(|i| row.get(i))?.clone();
                let name = name_idx.and_then(|i| row.get(i))?.clone();
                if shubetu.is_empty() || name.is_empty() {
                    return None;
                }
                let shubetu_detail = detail_idx
                    .and_then(|i| row.get(i))
                    .cloned()
                    .unwrap_or_default();
                let shubetu_detail_name = detail_name_idx
                    .and_then(|i| row.get(i))
                    .cloned()
                    .unwrap_or_default();
                Some(StaffRecord {
                    shubetu,
                    shubetu_detail,
                    shubetu_detail_name,
                    name,
                })
            })
            .collect();
        Ok::<Vec<StaffRecord>, ToolError>(staff)
    }
    .await;
    let staff = match staff {
        Ok(v) => v,
        Err(e) => {
            log::warn!("作品 STAFF/CAST 查询失败 (work_id={work_id})，跳过 STAFF/CAST 信息: {e}");
            Vec::new()
        }
    };

    Ok(WorkDetail {
        gamename,
        sellday,
        model,
        shoukai,
        dlsite_id,
        dlsite_domain,
        twitter,
        brand,
        transplants,
        sequels,
        staff,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        parse_result_table, CreatorSearchResult, ErogamescapeResponse, GameDateStatus,
        GameSearchResult,
    };
    use crate::error::ToolError;

    /// 验证结构化结果保留既有 camelCase IPC 字段及明确的值类型。
    #[test]
    fn serializes_typed_search_response() {
        let creators = ErogamescapeResponse::success(
            "200",
            vec![CreatorSearchResult {
                id: "123".into(),
                name: "创作者".into(),
                voice_count: Some("4".into()),
                music_count: None,
            }],
        );
        assert_eq!(
            serde_json::to_value(creators).unwrap(),
            serde_json::json!({
                "statusCode": "200",
                "result": "success",
                "response": [{
                    "id": "123",
                    "name": "创作者",
                    "voiceCount": "4",
                    "musicCount": null
                }]
            })
        );

        let games = ErogamescapeResponse::success(
            "200",
            vec![GameSearchResult {
                id: "456".into(),
                gamename: "作品".into(),
                sellday: String::new(),
                brandname: None,
                default_title: "作品".into(),
                date_status: GameDateStatus::Unknown,
            }],
        );
        let value = serde_json::to_value(games).unwrap();
        assert_eq!(value["response"][0]["brandname"], serde_json::Value::Null);
        assert_eq!(value["response"][0]["defaultTitle"], "作品");
        assert_eq!(value["response"][0]["dateStatus"], "unknown");

        let failure = ErogamescapeResponse::<Vec<CreatorSearchResult>>::failure(
            "0",
            ToolError::raw("查询失败"),
        );
        let failure = serde_json::to_value(failure).unwrap();
        assert_eq!(failure["result"], "fail");
        assert_eq!(failure["statusCode"], "0");
        assert_eq!(failure["response"]["detail"], "查询失败");

        let connectivity_failure =
            ErogamescapeResponse::<String>::failure_message("502", "网关错误".into());
        let connectivity_failure = serde_json::to_value(connectivity_failure).unwrap();
        assert_eq!(connectivity_failure["result"], "fail");
        assert_eq!(connectivity_failure["response"], "网关错误");
    }

    /// 列数与表头不一致的数据行应被过滤
    #[test]
    fn parse_result_table_filters_mismatched_rows() {
        let html = r#"<div id="query_result_main"><table>
<tr><th>gamename</th><th>median</th></tr>
<tr><td>正常行</td><td>90</td></tr>
<tr><td>多列行</td><td>80</td><td>多余</td></tr>
</table></div>"#;
        let (headers, rows) = parse_result_table(html).unwrap();
        assert_eq!(headers, vec!["gamename", "median"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], "正常行");
    }

    /// 真实响应：创作者参与作品查询（多行结果，LEFT JOIN 未命中的列为空单元格）
    #[test]
    fn parse_result_table_creator_works() {
        // createrlist/shokushu/gamelist 三表 LEFT JOIN，13 列
        let html = r#"<div id="query_result_main"><table>
<tbody><tr><th>name</th><th>furigana</th><th>url</th><th>twitter_username</th><th>blog</th><th>pixiv</th><th>shubetu</th><th>shubetu_detail</th><th>shubetu_detail_name</th><th>game_id</th><th>gamename</th><th>sellday</th><th>model</th></tr>
<tr><td>澤田なつ</td><td>サワダナツ</td><td></td><td></td><td></td><td></td><td>5</td><td>2</td><td>槇喜屋 華澄</td><td>13870</td><td>With Ribbon</td><td>2011-02-25</td><td>PC</td></tr>
<tr><td>澤田なつ</td><td>サワダナツ</td><td></td><td></td><td></td><td></td><td>5</td><td>1</td><td>天ヶ瀬 奈月</td><td>18941</td><td>カルマルカ＊サークル</td><td>2013-09-27</td><td>PC</td></tr>
</tbody></table>
</div>"#;
        let (headers, rows) = parse_result_table(html).unwrap();
        assert_eq!(headers.len(), 13);
        // AS 别名保留在表头中
        assert_eq!(headers[9], "game_id");
        assert_eq!(rows.len(), 2);
        // NULL 单元格渲染为空 td，解析结果为空字符串
        let row = &rows[0];
        assert_eq!(row[0], "澤田なつ");
        assert_eq!(row[2], "");
        assert_eq!(row[8], "槇喜屋 華澄");
        assert_eq!(row[10], "With Ribbon");
        assert_eq!(row[11], "2011-02-25");
        assert_eq!(row[12], "PC");
    }

    /// 真实响应：作品名搜索（普通多行结果）
    #[test]
    fn parse_result_table_search_games() {
        let html = r#"<div id="query_result_main"><table>
<tbody><tr><th>id</th><th>gamename</th><th>sellday</th><th>brand</th></tr>
<tr><td>14813</td><td>ましろ色シンフォニー *mutsu-no-hana</td><td>2011-06-30</td><td>COMFORT</td></tr>
<tr><td>33109</td><td>ましろ色シンフォニー -Love is pure white- Remake for FHD</td><td>2023-06-23</td><td>ぱれっと</td></tr>
</tbody></table>
</div>"#;
        let (headers, rows) = parse_result_table(html).unwrap();
        assert_eq!(headers, vec!["id", "gamename", "sellday", "brand"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[1],
            vec![
                "33109",
                "ましろ色シンフォニー -Love is pure white- Remake for FHD",
                "2023-06-23",
                "ぱれっと"
            ]
        );
    }

    /// 真实响应：作品详情（单行结果，含空值单元格）
    #[test]
    fn parse_result_table_work_detail() {
        let html = r#"<div id="query_result_main"><table>
<tbody><tr><th>gamename</th><th>sellday</th><th>model</th><th>shoukai</th><th>dlsite_id</th><th>dlsite_domain</th><th>twitter</th><th>brand</th></tr>
<tr><td>WHITE ALBUM2 ～introductory chapter～</td><td>2010-03-26</td><td>PC</td><td>https://leaf.aquaplus.jp/product/wa2ic/</td><td></td><td></td><td></td><td>Leaf</td></tr>
</tbody></table>
</div>"#;
        let (headers, rows) = parse_result_table(html).unwrap();
        assert_eq!(headers.len(), 8);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row[0], "WHITE ALBUM2 ～introductory chapter～");
        // dlsite_id/dlsite_domain/twitter 为空单元格
        assert_eq!(row[4], "");
        assert_eq!(row[5], "");
        assert_eq!(row[6], "");
        assert_eq!(row[7], "Leaf");
    }

    /// 真实响应：查询无结果时容器完全为空，返回空结果
    #[test]
    fn parse_result_table_empty_result() {
        let html = r#"<div id="query_result_main"></div>"#;
        let (headers, rows) = parse_result_table(html).unwrap();
        assert!(headers.is_empty());
        assert!(rows.is_empty());
    }

    /// 真实响应：SQL 语法错误时容器内是未用 <p> 包裹的文本，应透传为错误
    #[test]
    fn parse_result_table_syntax_error() {
        let html = r#"<div id="query_result_main">ERROR:  syntax error at or near "WHERE"
LINE 1: EXPLAIN SELECT FROM WHERE;
 ^</div>"#;
        let err = parse_result_table(html).unwrap_err();
        assert!(err.detail.contains("syntax error at or near \"WHERE\""));
    }

    /// 真实响应：执行成本超限时容器内是 <p> 包裹的日文提示，应透传为错误
    #[test]
    fn parse_result_table_cost_exceeded_error() {
        let html = r#"<div id="query_result_main"><p>SQLの実行コストが150000を超えています。実行するとサーバーに負荷がかかかるので、実行しませんでした。</p></div>"#;
        let err = parse_result_table(html).unwrap_err();
        assert_eq!(
            err.detail,
            "SQLの実行コストが150000を超えています。実行するとサーバーに負荷がかかかるので、実行しませんでした。"
        );
    }
}
