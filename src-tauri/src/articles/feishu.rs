//! 飞书表格数据读写模块
//!
//! 通过飞书开放平台 API 读取 Galgame 条目统计表内容并向其追加行，
//! 自动获取并使用 tenant_access_token 鉴权

use std::{collections::HashMap, time::Duration};

use chrono::NaiveDate;
use serde_json::json;

use crate::error::ToolError;
use crate::settings;

/// Galgame 条目统计表的 spreadsheet_token
const SPREADSHEET_TOKEN: &str = "shtcnTQQ5n5HkdGwiiYEtE1FHZ9";

/// Galgame 条目统计表的工作表 ID
const SHEET_ID: &str = "0rCQAp";

/// 飞书请求超时时间（秒）
const REQUEST_TIMEOUT_SECS: u64 = 30;

/// 飞书统计表应用默认 App ID，与前端 `constants.ts` 的 `DEFAULT_FEISHU_APP_ID` 保持一致
const DEFAULT_APP_ID: &str = "cli_a4586356dbfa100c";

/// 从 Tauri Store 读取飞书应用凭证
///
/// App ID 缺失时回退默认值（与前端设置页行为一致）；App Secret 缺失属于配置错误，
/// 返回带错误码的结构化错误，由前端按错误码翻译展示。
fn read_feishu_credentials(app: &tauri::AppHandle) -> Result<(String, String), ToolError> {
    let store = settings::store(app)?;

    let app_id = store
        .get("feishuStatsTableAppId")
        .and_then(|v| v.as_str().map(String::from))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_APP_ID.to_string());

    let app_secret = store
        .get("feishuStatsTableAppSecret")
        .and_then(|v| v.as_str().map(String::from))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolError::new(
                "feishu_credentials_missing",
                [],
                "未配置飞书统计表 App Secret，请先在设置页面填写",
            )
        })?;

    Ok((app_id, app_secret))
}

/// 按 HTTP 状态分类飞书请求错误，保留服务端返回的业务错误信息。
///
/// 错误码反映失败类别，操作名与上游详情作为插值参数透传；
/// `detail` 保持简体原文，供日志与简体界面展示。
fn format_feishu_error(
    operation: &str,
    status: reqwest::StatusCode,
    code: Option<i64>,
    msg: &str,
    permission_hint: &str,
) -> ToolError {
    // 上游未返回错误码时省略该段，避免把 Option 的 Debug 形式（如 Some(10014)）透传给前端
    let detail = match code {
        Some(c) => format!("{msg}（HTTP {status}，错误码 {c}）"),
        None => format!("{msg}（HTTP {status}）"),
    };
    let params = [
        ("operation", json!(operation)),
        ("detail", json!(detail)),
        ("hint", json!(permission_hint)),
    ];
    match status {
        reqwest::StatusCode::UNAUTHORIZED => ToolError::new(
            "feishu_unauthorized",
            params,
            format!("{operation}失败：飞书访问凭证无效或已过期。{detail}"),
        ),
        reqwest::StatusCode::FORBIDDEN => ToolError::new(
            "feishu_forbidden",
            params,
            format!("{operation}失败：{permission_hint}。{detail}"),
        ),
        reqwest::StatusCode::NOT_FOUND => ToolError::new(
            "feishu_not_found",
            params,
            format!("{operation}失败：目标飞书表格或工作表不存在，请检查配置。{detail}"),
        ),
        reqwest::StatusCode::TOO_MANY_REQUESTS => ToolError::new(
            "feishu_rate_limited",
            params,
            format!("{operation}失败：飞书接口请求过于频繁，请稍后重试。{detail}"),
        ),
        status if status.is_server_error() => ToolError::new(
            "feishu_server_error",
            params,
            format!("{operation}失败：飞书服务暂时异常，请稍后重试。{detail}"),
        ),
        _ => ToolError::new("feishu_error", params, format!("{operation}失败：{detail}")),
    }
}

/// 校验飞书响应：HTTP 非 2xx 或业务 code 非 0 时返回结构化错误
fn feishu_response_error(
    operation: &str,
    status: reqwest::StatusCode,
    data: &serde_json::Value,
    permission_hint: &str,
) -> Option<ToolError> {
    let code = data["code"].as_i64();
    if status.is_success() && code == Some(0) {
        return None;
    }
    let msg = data["msg"].as_str().unwrap_or("未知错误");
    Some(format_feishu_error(
        operation,
        status,
        code,
        msg,
        permission_hint,
    ))
}

/// 飞书追加结果：区分已写入、明确失败与结果不明
pub(super) enum AppendOutcome {
    /// 数据已写入；序号公式或样式降级时通过警告返回
    Written { warnings: Vec<ToolError> },
    /// 服务端明确拒绝，数据未写入
    Failed(ToolError),
    /// 请求已发出但无法确认结果（超时、连接中断、响应无法解析等）
    Unknown(ToolError),
}

/// 统计表 A 至 E 列的业务数据。
#[derive(PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeishuRow {
    pub original_name: String,
    pub title: String,
    pub brand: String,
    pub release_date: String,
    pub creation_date: String,
}

/// 读取飞书统计表内容（自动获取 token 并请求表格）
///
/// 返回已解析为业务字段的结构化行：过滤原名为空的行、条目名回退原名、
/// 日期由 Excel 序列号转为 YYYY-MM-DD，调用方无需感知物理列布局。
pub(super) async fn fetch_sheet(app: &tauri::AppHandle) -> Result<Vec<FeishuRow>, ToolError> {
    fetch_sheet_cells(app).await.map(parse_sheet_rows)
}

/// 读取 A–E 列原始单元格，跳过表头。
async fn fetch_sheet_cells(app: &tauri::AppHandle) -> Result<Vec<Vec<String>>, ToolError> {
    let (app_id, app_secret) = read_feishu_credentials(app)?;
    let client = crate::http::build_client(Duration::from_secs(REQUEST_TIMEOUT_SECS))?;
    let token = feishu_get_token_inner(&app_id, &app_secret, &client).await?;
    read_sheet_range(&token, "A2:E", &client).await
}

#[derive(serde::Serialize)]
pub struct AppendVerification {
    matched: Vec<String>,
    missing: Vec<String>,
    conflicts: Vec<String>,
}

/// 回读统计表并核对提交的行。
pub(super) async fn verify_append(
    app: &tauri::AppHandle,
    expected: &[FeishuRow],
) -> Result<AppendVerification, ToolError> {
    Ok(compare_sheet_rows(&fetch_sheet_cells(app).await?, expected))
}

/// 区分缺失、内容一致和同名冲突。
fn compare_sheet_rows(actual: &[Vec<String>], expected: &[FeishuRow]) -> AppendVerification {
    // 同名多行时只需标记冲突，不必保留各行。
    let mut rows_by_title = HashMap::new();
    for row in actual {
        let title = sheet_cell(row, 1).trim();
        // 历史行的条目名可能为空，统计表用原名定位。此类行仍需人工确认。
        let title = if title.is_empty() {
            sheet_cell(row, 0).trim()
        } else {
            title
        };
        if !title.is_empty() {
            rows_by_title
                .entry(title.to_lowercase())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(row.as_slice()));
        }
    }

    let mut result = AppendVerification {
        matched: Vec::new(),
        missing: Vec::new(),
        conflicts: Vec::new(),
    };
    for row in expected {
        let output = match rows_by_title.get(&row.title.to_lowercase()) {
            None => &mut result.missing,
            Some(Some(cells)) if matches_sheet_row(cells, row) => &mut result.matched,
            Some(_) => &mut result.conflicts,
        };
        output.push(row.title.clone());
    }
    result
}

/// 向统计表末尾追加行数据（自动获取 token 并写入）
///
/// rows 为按创建时间升序排列的业务字段；后端负责组装 A-E 五列值，
/// 并在拿到追加响应的实际写入范围后回写 F 列序号公式、设置新增行样式。
/// 数据确认写入但公式或样式失败时通过警告返回，不回滚已写入的数据。
pub(super) async fn append_rows(
    app: &tauri::AppHandle,
    rows: &[FeishuRow],
) -> Result<AppendOutcome, ToolError> {
    let (app_id, app_secret) = read_feishu_credentials(app)?;
    let client = crate::http::build_client(Duration::from_secs(REQUEST_TIMEOUT_SECS))?;
    // 凭证或 token 获取失败属于明确失败，此时尚未发起写入
    let token = feishu_get_token_inner(&app_id, &app_secret, &client).await?;
    Ok(feishu_append_rows_inner(&token, rows, &client).await)
}

/// 将原始表格行解析为业务字段行
///
/// 列布局：A 原名、B 条目名、C 制作组织、D 发行时间、E 创建时间。
/// 原名为空的行（历史遗留空行）直接过滤；条目名为空时回退使用原名；
/// 日期列的 Excel 序列号统一转为 YYYY-MM-DD，无法解析的值原样保留。
fn parse_sheet_rows(rows: Vec<Vec<String>>) -> Vec<FeishuRow> {
    rows.into_iter()
        .filter_map(|row| {
            let cell = |index| sheet_cell(&row, index).trim().to_string();
            let original_name = cell(0);
            if original_name.is_empty() {
                return None;
            }
            let title = {
                let raw = cell(1);
                if raw.is_empty() {
                    original_name.clone()
                } else {
                    raw
                }
            };
            Some(FeishuRow {
                brand: cell(2),
                release_date: excel_serial_to_date_string(&cell(3)),
                creation_date: excel_serial_to_date_string(&cell(4)),
                original_name,
                title,
            })
        })
        .collect()
}

/// 先追加业务数据，再核对飞书返回的实际位置以填写序号和设置样式。
async fn feishu_append_rows_inner(
    token: &str,
    rows: &[FeishuRow],
    client: &reqwest::Client,
) -> AppendOutcome {
    let url = format!(
        "https://open.feishu.cn/open-apis/sheets/v2/spreadsheets/{SPREADSHEET_TOKEN}/values_append"
    );
    // 追加范围从表头下一行开始，覆盖数据区的 A–E 列。
    let values: Vec<Vec<serde_json::Value>> = rows
        .iter()
        .map(|row| {
            vec![
                json!(row.original_name),
                json!(row.title),
                json!(row.brand),
                date_to_excel_value(&row.release_date),
                date_to_excel_value(&row.creation_date),
            ]
        })
        .collect();
    let row_count = values.len();
    let body = serde_json::json!({
        "valueRange": {
            "range": format!("{SHEET_ID}!A2:E"),
            "values": values,
        }
    });

    let resp = match client
        .post(&url)
        .query(&[("insertDataOption", "INSERT_ROWS")])
        .header("Authorization", format!("Bearer {token}"))
        .json(&body)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            log::error!("飞书追加行请求失败（结果不明）\n  URL: {url}\n  错误: {e}");
            return AppendOutcome::Unknown(append_unknown_error(&e.to_string()));
        }
    };

    let status = resp.status();
    let text = match resp.text().await {
        Ok(text) => text,
        Err(e) => {
            log::error!("飞书追加行响应读取失败（结果不明）\n  URL: {url}\n  错误: {e}");
            return AppendOutcome::Unknown(append_unknown_error(&e.to_string()));
        }
    };
    let data: serde_json::Value = match serde_json::from_str(&text) {
        Ok(data) => data,
        Err(e) => {
            log::error!("飞书追加行响应无法解析（结果不明）: HTTP {status}, {e}");
            return AppendOutcome::Unknown(append_unknown_error(&format!("响应无法解析: {e}")));
        }
    };
    if let Err(outcome) = append_confirmation(status, &data) {
        return outcome;
    }

    // 数据已写入；公式或样式失败不回滚数据，但通过返回值通知调用方。
    // 飞书 v2 values_append 的成功响应中，实际写入范围位于 data.updates.updatedRange
    let updated_range = data["data"]["updates"]["updatedRange"]
        .as_str()
        .map(str::to_string);
    log::info!(
        "飞书统计表追加成功（{row_count} 行，写入范围: {}）",
        updated_range.as_deref().unwrap_or("未知")
    );

    let mut warnings = Vec::new();
    let coordinates = updated_range
        .as_deref()
        .and_then(|range| append_range(range, row_count));
    if let Some((start_row, end_row)) = coordinates {
        // 其他客户端可能在追加和回写之间移动行。核对失败时由用户补录。
        match verify_appended_rows(token, start_row, end_row, rows, client).await {
            Ok(()) => {
                if let Err(error) = write_sequence_formulas(token, start_row, end_row, client).await
                {
                    warnings.push(formula_pending(&error));
                }
                if let Err(error) = set_new_row_style_inner(token, start_row, end_row, client).await
                {
                    warnings.push(error);
                }
            }
            Err(error) => warnings.push(formula_pending(&error)),
        }
    } else {
        warnings.push(ToolError::new(
            "feishu_missing_updated_range",
            [],
            "追加成功，但飞书响应缺少可用的实际写入范围，无法回写序号和设置样式",
        ));
    }
    for warning in &warnings {
        log::warn!("飞书数据已追加，后续处理失败: {warning}");
    }
    AppendOutcome::Written { warnings }
}

/// 只有明确的服务端拒绝才允许直接重试追加。
fn append_confirmation(
    status: reqwest::StatusCode,
    data: &serde_json::Value,
) -> Result<(), AppendOutcome> {
    let code = data["code"].as_i64();
    if status.is_success() && code == Some(0) {
        return Ok(());
    }
    let message = data["msg"].as_str().unwrap_or("响应缺少业务状态");
    if status.is_server_error() || status.is_redirection() || code.is_none() || code == Some(0) {
        return Err(AppendOutcome::Unknown(append_unknown_error(&format!(
            "HTTP {status}: {message}"
        ))));
    }
    Err(AppendOutcome::Failed(format_feishu_error(
        "追加统计表数据",
        status,
        code,
        message,
        "应用没有该表格的编辑权限，请开通 sheets:spreadsheet 权限并将应用添加为表格协作者",
    )))
}

/// 写入成功后，序号或范围校验失败需要人工补录。
fn formula_pending(error: &ToolError) -> ToolError {
    ToolError::new(
        "feishu_formula_pending",
        [("detail", json!(error.detail))],
        format!("制作组织序号公式待补，请手动填写 F 列: {}", error.detail),
    )
}

/// 核对追加响应的位置仍包含本批数据，再写入该范围的公式和样式。
async fn verify_appended_rows(
    token: &str,
    start_row: i64,
    end_row: i64,
    expected: &[FeishuRow],
    client: &reqwest::Client,
) -> Result<(), ToolError> {
    let range = format!("A{start_row}:E{end_row}");
    let actual = read_sheet_range(token, &range, client).await?;
    if same_appended_rows(&actual, expected) {
        Ok(())
    } else {
        Err(ToolError::raw("飞书实际写入范围已变化，请核对新增行及样式"))
    }
}

/// 核对实际单元格。常规读表会把空条目名补成原名，核对时保留差异。
fn same_appended_rows(actual: &[Vec<String>], expected: &[FeishuRow]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(cells, row)| matches_sheet_row(cells, row))
}

fn sheet_cell(cells: &[String], index: usize) -> &str {
    cells.get(index).map(String::as_str).unwrap_or_default()
}

fn matches_sheet_row(cells: &[String], row: &FeishuRow) -> bool {
    sheet_cell(cells, 0) == row.original_name
        && sheet_cell(cells, 1) == row.title
        && sheet_cell(cells, 2) == row.brand
        && excel_serial_to_date_string(sheet_cell(cells, 3)) == row.release_date
        && excel_serial_to_date_string(sheet_cell(cells, 4)) == row.creation_date
}

/// 请求可能已写入，审核弹窗可以回读飞书表格核对。
fn append_unknown_error(detail: &str) -> ToolError {
    ToolError::new(
        "feishu_append_unknown",
        [("detail", json!(detail))],
        format!("无法确认飞书是否已写入数据，请核对写入结果：{detail}"),
    )
}

/// 核对工作表、列和行数，提取本批追加的首尾行。
fn append_range(range: &str, row_count: usize) -> Option<(i64, i64)> {
    let (sheet, cells) = range.split_once('!')?;
    if sheet != SHEET_ID {
        return None;
    }
    let (first, last) = cells.split_once(':')?;
    let start: i64 = first.strip_prefix('A')?.parse().ok()?;
    let end: i64 = last.strip_prefix('E')?.parse().ok()?;
    let rows = end.checked_sub(start)?.checked_add(1)?;
    (start >= 2 && usize::try_from(rows).ok() == Some(row_count)).then_some((start, end))
}

/// 按实际写入的起始行回写 F 列制作组织序号公式
///
/// 公式以当前行号为基准统计制作组织出现次数；使用批量更新接口一次提交全部行。
async fn write_sequence_formulas(
    token: &str,
    start_row: i64,
    end_row: i64,
    client: &reqwest::Client,
) -> Result<(), ToolError> {
    let resp = sequence_formula_request(client, token, start_row, end_row)
        .send()
        .await
        .map_err(|e| {
            log::error!("飞书回写序号公式请求失败\n  错误: {e}");
            ToolError::raw(e.to_string())
        })?;

    let status = resp.status();
    let raw = resp.text().await.map_err(|e| {
        log::error!("飞书回写序号公式响应读取失败: {e}");
        ToolError::raw(e.to_string())
    })?;
    let data: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
    if let Some(error) = feishu_response_error(
        "回写制作组织序号",
        status,
        &data,
        "应用没有该表格的编辑权限，请开通 sheets:spreadsheet 权限并将应用添加为表格协作者",
    ) {
        log::error!(
            "飞书回写序号公式失败\n  状态码: {status}\n  错误: {}",
            data["msg"].as_str().unwrap_or("未知错误")
        );
        return Err(error);
    }

    Ok(())
}

/// 按飞书批量写入接口构造 F 列更新请求。
fn sequence_formula_request(
    client: &reqwest::Client,
    token: &str,
    start_row: i64,
    end_row: i64,
) -> reqwest::RequestBuilder {
    let url = format!(
        "https://open.feishu.cn/open-apis/sheets/v2/spreadsheets/{SPREADSHEET_TOKEN}/values_batch_update"
    );
    let values: Vec<Vec<serde_json::Value>> = (start_row..=end_row)
        .map(|row| {
            vec![serde_json::json!({
                "type": "formula",
                "text": format!("=COUNTIF(C$2:C{row},C{row})")
            })]
        })
        .collect();
    let body = serde_json::json!({
        "valueRanges": [{
            "range": format!("{SHEET_ID}!F{start_row}:F{end_row}"),
            "values": values,
        }]
    });

    client
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .json(&body)
}

/// 将 YYYY-MM-DD 日期转换为飞书日期单元格使用的 Excel 序列号。
/// 空白日期写为空单元格。
fn date_to_excel_value(date: &str) -> serde_json::Value {
    if date.is_empty() {
        return serde_json::Value::String(String::new());
    }
    let Ok(parsed) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return serde_json::Value::String(date.to_string());
    };
    let epoch = NaiveDate::from_ymd_opt(1899, 12, 30).expect("固定的 Excel 日期基准必须有效");
    serde_json::Value::Number((parsed - epoch).num_days().into())
}

/// 将 Excel 序列号（字符串形式）转为 YYYY-MM-DD，是 `date_to_excel_value` 的逆变换。
/// 空值、非数值或非正数原样返回，带时间的小数部分截断到所在日。
fn excel_serial_to_date_string(value: &str) -> String {
    let Ok(serial) = value.parse::<f64>() else {
        return value.to_string();
    };
    if !serial.is_finite() || serial <= 0.0 {
        return value.to_string();
    }
    // 与写入侧使用同一 Excel 日期基准（1899-12-30）
    let epoch = NaiveDate::from_ymd_opt(1899, 12, 30).expect("固定的 Excel 日期基准必须有效");
    chrono::Duration::try_days(serial.trunc() as i64)
        .and_then(|days| epoch.checked_add_signed(days))
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| value.to_string())
}

/// 根据实际写入的首尾行号对新增行设置样式，使其与手动输入的单元格观感一致：
///   - D:E 设日期格式（yyyy/MM/dd 左对齐）
///   - A:F 设置右边框，补齐 A~F 列之间及 F 列右侧的竖向边框
///   - F 列设常规格式并居中，与表格已有行观感一致
///
/// 使用批量「设置单元格样式」接口，在一次请求中提交全部范围。
///
/// F 列由后端以飞书公式对象写入，飞书会自动计算制作组织序号；此处保持常规格式并居中。
///
/// 飞书追加接口不会自动继承已有单元格的日期格式，新行的 D、E 列默认为「常规」，
/// 若只写入数值型序列号会显示为纯数字；显式设置日期格式后才会渲染为日期。
/// 飞书 formatter 仅支持 yyyy/MM/dd 等有限枚举，不支持中文「年/月/日」字面量
/// （手动输入日期的中文呈现是 date 类型渲染，API 无法复现）。
async fn set_new_row_style_inner(
    token: &str,
    start_row: i64,
    end_row: i64,
    client: &reqwest::Client,
) -> Result<(), ToolError> {
    let column_range = |column: char| format!("{SHEET_ID}!{column}{start_row}:{column}{end_row}");
    let body = serde_json::json!({
        "data": [
            {
                "ranges": [column_range('A'), column_range('B'), column_range('C')],
                "style": {
                    "borderType": "RIGHT_BORDER",
                    "borderColor": "#000000"
                }
            },
            {
                "ranges": [column_range('D'), column_range('E')],
                "style": {
                    "formatter": "yyyy/MM/dd",
                    "hAlign": 0,
                    "borderType": "RIGHT_BORDER",
                    "borderColor": "#000000"
                }
            },
            {
                "ranges": [column_range('F')],
                "style": {
                    "hAlign": 1,
                    "borderType": "RIGHT_BORDER",
                    "borderColor": "#000000"
                }
            }
        ]
    });
    set_styles_batch_request(token, &body, client).await
}

/// 调用批量「设置单元格样式」接口（PUT /styles_batch_update）。
///
/// 请求体包含多个范围和对应样式。飞书返回 `{"code":0,"msg":"success"}` 表示成功；
/// 非 0 或 HTTP 非 2xx 视为失败，错误信息附带飞书返回的 msg 与完整响应体，便于排查。
async fn set_styles_batch_request(
    token: &str,
    body: &serde_json::Value,
    client: &reqwest::Client,
) -> Result<(), ToolError> {
    let style_url = format!(
        "https://open.feishu.cn/open-apis/sheets/v2/spreadsheets/{SPREADSHEET_TOKEN}/styles_batch_update"
    );

    let resp = client
        .put(&style_url)
        .header("Authorization", format!("Bearer {token}"))
        .json(body)
        .send()
        .await
        .map_err(|e| {
            log::error!("飞书设置单元格样式请求失败: {e}");
            ToolError::raw(e.to_string())
        })?;

    let status = resp.status();
    let raw = resp.text().await.map_err(|e| {
        log::error!("飞书设置单元格样式响应读取失败: {e}");
        ToolError::raw(e.to_string())
    })?;

    let data: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
    if let Some(error) = feishu_response_error(
        "设置单元格样式",
        status,
        &data,
        "应用没有该表格的编辑权限，请开通 sheets:spreadsheet 权限并将应用添加为表格协作者",
    ) {
        // 失败时记录完整请求体与飞书响应，便于定位字段被拒等问题
        log::error!(
            "飞书设置单元格样式失败\n  URL: {style_url}\n  Body: {}\n  状态码: {status}\n  响应: {raw}\n  错误: {}",
            serde_json::to_string(body).unwrap_or_default(),
            data["msg"].as_str().unwrap_or("未知错误")
        );
        return Err(error);
    }

    Ok(())
}

/// 获取飞书 tenant_access_token
async fn feishu_get_token_inner(
    app_id: &str,
    app_secret: &str,
    client: &reqwest::Client,
) -> Result<String, ToolError> {
    let url = "https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal";
    let resp = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(
            serde_json::json!({
                "app_id": app_id,
                "app_secret": app_secret,
            })
            .to_string(),
        )
        .send()
        .await
        .map_err(|e| {
            log::error!("飞书获取 token 请求失败\n  URL: {url}\n  错误: {e}");
            ToolError::raw(e.to_string())
        })?;

    let status = resp.status();
    let data: serde_json::Value = resp.json().await?;

    if let Some(error) = feishu_response_error(
        "获取飞书访问凭证",
        status,
        &data,
        "应用凭证或租户授权无效，请检查 App ID 和 App Secret",
    ) {
        log::error!(
            "飞书获取 token 失败\n  URL: {url}\n  状态码: {status}\n  响应: {}",
            data["msg"].as_str().unwrap_or("未知错误")
        );
        return Err(error);
    }

    data["tenant_access_token"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| {
            let msg = data["msg"].as_str().unwrap_or("未知错误");
            ToolError::raw(format!("获取 token 失败: {msg}"))
        })
}

/// 读取统计表中指定范围的单元格。
async fn read_sheet_range(
    token: &str,
    range: &str,
    client: &reqwest::Client,
) -> Result<Vec<Vec<String>>, ToolError> {
    let url = format!(
        "https://open.feishu.cn/open-apis/sheets/v2/spreadsheets/{SPREADSHEET_TOKEN}/values/{SHEET_ID}!{range}"
    );

    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| {
            log::error!("飞书读取表格请求失败\n  URL: {url}\n  错误: {e}");
            ToolError::raw(e.to_string())
        })?;

    let status = resp.status();
    let data: serde_json::Value = resp.json().await?;

    if let Some(error) = feishu_response_error(
        "读取统计表",
        status,
        &data,
        "应用没有该表格的查看权限，请检查表格协作者授权",
    ) {
        log::error!(
            "飞书读取表格失败\n  URL: {url}\n  状态码: {status}\n  错误码: {:?}\n  响应: {}",
            data["code"].as_i64(),
            data["msg"].as_str().unwrap_or("未知错误")
        );
        return Err(error);
    }

    let values = data["data"]["valueRange"]["values"]
        .as_array()
        .ok_or_else(|| {
            let msg = data["msg"].as_str().unwrap_or("未知错误");
            format_feishu_error(
                "读取统计表",
                status,
                data["code"].as_i64(),
                msg,
                "应用没有该表格的查看权限，请检查表格协作者授权",
            )
        })?;

    let result: Vec<Vec<String>> = values
        .iter()
        .map(|row| {
            row.as_array()
                .map(|cells| {
                    cells
                        .iter()
                        .map(|c| match c {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Number(n) => n.to_string(),
                            serde_json::Value::Bool(b) => b.to_string(),
                            serde_json::Value::Null => String::new(),
                            _ => c.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Excel 序列号与 YYYY-MM-DD 互为逆变换
    #[test]
    fn excel_date_round_trip() {
        for date in ["2024-02-29", "1999-12-31", "2026-10-06"] {
            let serial = date_to_excel_value(date);
            // 序列号为数值型 JSON 值，转成字符串后再做逆变换
            assert_eq!(excel_serial_to_date_string(&serial.to_string()), date);
        }
    }

    /// 无法解析的值和非正数原样返回
    #[test]
    fn excel_serial_keeps_unparseable_values() {
        for value in ["", "abc", "0", "-1", "1e30"] {
            assert_eq!(excel_serial_to_date_string(value), value);
        }
    }

    /// 带时间的小数序列号截断到所在日
    #[test]
    fn excel_serial_truncates_time_part() {
        assert_eq!(excel_serial_to_date_string("45123.75"), "2023-07-16");
    }

    /// 解析业务字段行：空行过滤、条目名回退、日期转换、短行补空
    #[test]
    fn parse_sheet_rows_maps_business_fields() {
        let rows = vec![
            vec![
                " 架空の森 ".to_string(),
                String::new(),
                "Brand".to_string(),
                "45123".to_string(),
                "45000".to_string(),
            ],
            vec![String::new(); 5],
            vec!["短行".to_string()],
        ];
        let parsed = parse_sheet_rows(rows);
        assert_eq!(parsed.len(), 2);

        assert_eq!(parsed[0].original_name, "架空の森");
        // 条目名为空时回退为原名
        assert_eq!(parsed[0].title, "架空の森");
        assert_eq!(parsed[0].brand, "Brand");
        assert_eq!(parsed[0].release_date, "2023-07-16");
        assert_eq!(parsed[0].creation_date, "2023-03-15");

        // 缺失列补空字符串
        assert_eq!(parsed[1].original_name, "短行");
        assert_eq!(parsed[1].title, "短行");
        assert_eq!(parsed[1].brand, "");
        assert_eq!(parsed[1].release_date, "");
        assert_eq!(parsed[1].creation_date, "");
    }

    /// 验证写入范围必须与本次写入的 A-E 列行数一致，否则视为不可用
    #[test]
    fn validates_append_range() {
        assert_eq!(append_range("0rCQAp!A869:E871", 3), Some((869, 871)));
        // 行数不符
        assert_eq!(append_range("0rCQAp!A869:E870", 3), None);
        // 列范围不符
        assert_eq!(append_range("0rCQAp!A869:F871", 3), None);
        assert_eq!(append_range("0rCQAp!B869:E871", 3), None);
        // 覆盖表头或格式异常
        assert_eq!(append_range("0rCQAp!A1:E2", 2), None);
        assert_eq!(append_range("A869:E871", 3), None);
        assert_eq!(append_range("other!A869:E871", 3), None);
        assert_eq!(append_range("0rCQAp!A869", 1), None);
    }

    /// 批量回写使用 POST，公式引用追加后的实际行。
    #[test]
    fn builds_formula_request() {
        let request = sequence_formula_request(&reqwest::Client::new(), "test-token", 8, 9)
            .build()
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert!(request.url().path().ends_with("/values_batch_update"));
        let body: serde_json::Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["valueRanges"][0]["range"], format!("{SHEET_ID}!F8:F9"));
        assert_eq!(
            body["valueRanges"][0]["values"][1][0]["text"],
            "=COUNTIF(C$2:C9,C9)"
        );
    }

    /// 网关错误和缺失业务状态都无法确认是否写入。
    #[test]
    fn classifies_append_confirmation() {
        use reqwest::StatusCode;
        assert!(append_confirmation(StatusCode::OK, &json!({"code": 0})).is_ok());
        assert!(matches!(
            append_confirmation(StatusCode::FORBIDDEN, &json!({"code": 1})),
            Err(AppendOutcome::Failed(_))
        ));
        assert!(matches!(
            append_confirmation(StatusCode::BAD_GATEWAY, &json!({"code": 1})),
            Err(AppendOutcome::Unknown(_))
        ));
        assert!(matches!(
            append_confirmation(StatusCode::OK, &json!({})),
            Err(AppendOutcome::Unknown(_))
        ));
    }

    /// 行数相同但内容变化时，不能按旧范围回写公式。
    #[test]
    fn detects_moved_append_range() {
        let mut actual = vec![vec![
            "作品甲".into(),
            "条目甲".into(),
            "制作组".into(),
            "".into(),
            "45000".into(),
        ]];
        let expected = vec![FeishuRow {
            original_name: "作品甲".into(),
            title: "条目甲".into(),
            brand: "制作组".into(),
            release_date: String::new(),
            creation_date: "2023-03-15".into(),
        }];
        assert!(same_appended_rows(&actual, &expected));
        actual[0][1].clear();
        assert!(!same_appended_rows(&actual, &expected));
    }

    #[test]
    fn verifies_uncertain_append_against_current_sheet() {
        let cells = |original: &str, title: &str, brand: &str| {
            [original, title, brand, "", "45000"]
                .map(str::to_owned)
                .to_vec()
        };
        let expected_cells = vec![
            cells("已存在原名", "已存在", "会社"),
            cells("缺失原名", "缺失", "会社"),
            cells("冲突原名", "冲突", "会社"),
            cells("重复原名", "重复", "会社"),
            cells("省略条目名", "省略条目名", "会社"),
        ];
        let actual = vec![
            expected_cells[0].clone(),
            cells("冲突原名", "冲突", "另一个会社"),
            expected_cells[3].clone(),
            expected_cells[3].clone(),
            cells("省略条目名", "", "会社"),
        ];
        let result = compare_sheet_rows(&actual, &parse_sheet_rows(expected_cells));
        assert_eq!(result.matched, ["已存在"]);
        assert_eq!(result.missing, ["缺失"]);
        assert_eq!(result.conflicts, ["冲突", "重复", "省略条目名"]);
    }
}
