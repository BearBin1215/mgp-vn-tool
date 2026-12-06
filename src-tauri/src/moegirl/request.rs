//! 萌百 API 的请求参数、会话检查和重试。

use reqwest::{
    header::{HeaderMap, HeaderValue, USER_AGENT},
    Url,
};
use serde_json::json;
use std::{collections::HashMap, sync::Arc, time::Duration};

use super::{
    current_session, current_session_id, invalidate_session, persist_cookies,
    profile::maybe_retry_profile, session_changed_error, Session,
};
use crate::{error::ToolError, settings};

/// 请求用途决定是否更新凭据及处理登录失效。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestPurpose {
    Query,
    Profile,
    Login,
}

/// 萌百 API 路径，用于 Cookie 的 Path 匹配
const API_PATH: &str = "/api.php";
/// 萌百 API 默认域名（与前端设置项 moegirlApiHost 的默认值一致）
const DEFAULT_MOEGIRL_HOST: &str = "mzh.moegirl.org.cn";

/// 允许请求的萌百 API 域名白名单，防止域名设置被篡改后请求外发到非萌百站点
const ALLOWED_MOEGIRL_HOSTS: &[&str] = &["mzh.moegirl.org.cn", "zh.moegirl.org.cn"];

/// 萌百请求的执行上下文：同一批量查询内复用 client 与 URL，避免逐请求重建
pub(super) struct MoegirlRequestContext {
    client: reqwest::Client,
    url: Url,
    /// 失败重试次数
    max_retries: u32,
    /// 重试间隔（毫秒）
    retry_delay_ms: u64,
    /// 请求超时（秒）
    timeout_secs: u64,
    /// 发起请求时的会话；登录、退出或失效后该会话不再是当前会话
    pub(super) session: Arc<Session>,
    pub(super) purpose: RequestPurpose,
    /// 失效清理与事件发布所需的应用句柄
    pub(super) app: tauri::AppHandle,
}

/// 构建指定会话的请求上下文：从设置存储读取域名、User-Agent、超时与重试配置并校验域名白名单
///
/// User-Agent 缺失或为空时回退到 [`crate::http`] 的统一标识。
pub(super) fn build_context_for(
    app: &tauri::AppHandle,
    session: Arc<Session>,
    purpose: RequestPurpose,
) -> Result<MoegirlRequestContext, ToolError> {
    let max_retries = settings::get_f64(app, "moegirlRetries")
        .map(|v| v as u32)
        .unwrap_or(1);
    let retry_delay_ms = settings::get_f64(app, "moegirlRetryDelay")
        .map(|v| v as u64)
        .unwrap_or(1000);
    // 批量查询单批最多 500 标题，超时上限较其他数据源放宽
    let timeout_secs = settings::get_f64(app, "moegirlTimeout")
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(5.0, 300.0) as u64)
        .unwrap_or(30);

    // 校验域名白名单，避免域名设置被篡改后请求外发到非萌百站点
    let host = settings::get_string(app, "moegirlApiHost")
        .unwrap_or_else(|| DEFAULT_MOEGIRL_HOST.to_string());
    if !ALLOWED_MOEGIRL_HOSTS.contains(&host.as_str()) {
        return Err(ToolError::new(
            "moegirl_invalid_host",
            [("host", json!(host))],
            format!("非法的萌百域名: {host}"),
        ));
    }
    let url = Url::parse(&format!("https://{host}{API_PATH}"))
        .map_err(|e| ToolError::raw(format!("萌百 API URL 构建失败: {e}")))?;

    // 构建请求头
    let mut headers = HeaderMap::new();
    let user_agent = settings::get_string(app, "moegirlUserAgent")
        .filter(|ua| !ua.is_empty())
        .unwrap_or_else(crate::http::default_user_agent);
    if let Ok(hv) = HeaderValue::from_str(&user_agent) {
        headers.insert(USER_AGENT, hv);
    }
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .cookie_provider(Arc::clone(&session.jar))
        .timeout(Duration::from_secs(timeout_secs))
        .build()?;

    Ok(MoegirlRequestContext {
        client,
        url,
        max_retries,
        retry_delay_ms,
        timeout_secs,
        session,
        purpose,
        app: app.clone(),
    })
}

/// 构建匿名可用的默认请求上下文，批量查询与生成流程使用
pub(super) fn build_request_context(
    app: &tauri::AppHandle,
) -> Result<MoegirlRequestContext, ToolError> {
    build_context_for(app, current_session(app), RequestPurpose::Query)
}

pub(super) fn form_params<const N: usize>(list: [(&str, &str); N]) -> HashMap<String, String> {
    list.into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// 以给定上下文发送一次萌百 API 请求，自动携带 cookie、补全默认参数并按配置重试
///
/// 每次重试与响应处理前核对会话：会话已切换时结束旧请求；
/// 本应登录的请求遇到 `notloggedin` 或 `assertuserfailed` 时清理当前会话。
pub(super) async fn send_with_context(
    ctx: &MoegirlRequestContext,
    params: &HashMap<String, String>,
) -> Result<serde_json::Value, ToolError> {
    let max_retries = ctx.max_retries;
    let retry_delay = ctx.retry_delay_ms;
    let timeout_secs = ctx.timeout_secs;
    let url = &ctx.url;

    let mut form = params.clone();
    form.extend(form_params([
        ("format", "json"),
        ("formatversion", "2"),
        ("utf8", "1"),
    ]));

    let mut last_error = String::new();
    // 最后一次失败是否为超时，用于区分最终错误码
    let mut last_error_is_timeout = false;
    let attempts = max_retries + 1;

    for attempt in 0..attempts {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(retry_delay)).await;
        }
        if current_session_id(&ctx.app) != ctx.session.id {
            return Err(session_changed_error());
        }
        let resp = ctx.client.post(url.clone()).form(&form).send().await;

        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                last_error = e.to_string();
                last_error_is_timeout = e.is_timeout();
                log::error!(
                    "萌娘百科请求失败（第 {} 次）\n  URL: {url}\n  错误: {last_error}",
                    attempt + 1
                );
                continue;
            }
        };

        let status = resp.status();
        // 响应体读取失败（含读取阶段超时）同样计入重试
        let text = match resp.text().await {
            Ok(text) => text,
            Err(e) => {
                last_error = e.to_string();
                last_error_is_timeout = e.is_timeout();
                log::error!(
                    "萌娘百科请求失败（第 {} 次）\n  URL: {url}\n  错误: {last_error}",
                    attempt + 1
                );
                continue;
            }
        };

        // 等待响应期间可能已退出或切换账号，旧会话的响应不再参与后续处理
        if current_session_id(&ctx.app) != ctx.session.id {
            return Err(session_changed_error());
        }

        // HTTP 非 2xx 时重试
        if !status.is_success() {
            last_error = format!("HTTP {status}: {text}");
            last_error_is_timeout = false;
            log::error!(
                "萌娘百科请求失败（第 {} 次）\n  URL: {url}\n  状态码: {status}\n  响应: {text}",
                attempt + 1
            );
            continue;
        }

        if ctx.purpose != RequestPurpose::Login {
            persist_cookies(&ctx.app, &ctx.session, false);
        }

        let data: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            ToolError::new(
                "moegirl_non_json_response",
                [("detail", json!(text))],
                format!("非 JSON 响应: {text}"),
            )
        })?;

        // 检查 API 级别错误（MediaWiki 即使 HTTP 200 也可能包含 error 字段）
        if let Some(error) = data.get("error") {
            let code = error
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let info = error
                .get("info")
                .and_then(|v| v.as_str())
                .unwrap_or("未知错误");
            log::error!("萌娘百科 API 错误\n  URL: {url}\n  错误码: {code}\n  信息: {info}");
            match code {
                // 本应登录的请求被服务端判定未登录或断言失败：本地登录态失效
                "notloggedin" | "assertuserfailed" if ctx.purpose == RequestPurpose::Profile => {
                    invalidate_session(&ctx.app, &ctx.session).await;
                    return Err(ToolError::new(
                        "moegirl_login_expired",
                        [],
                        "登录状态已失效，请重新登录",
                    ));
                }
                // 权限不足属于请求级错误，不影响会话
                "action-notallowed" => {
                    return Err(ToolError::new(
                        "moegirl_permission_denied",
                        [("code", json!(code)), ("info", json!(info))],
                        format!("当前账号没有执行该操作的权限 [{code}]: {info}"),
                    ));
                }
                _ => {}
            }
            return Err(ToolError::new(
                "moegirl_api_error",
                [("code", json!(code)), ("info", json!(info))],
                format!("萌娘百科 API 错误 [{code}]: {info}"),
            ));
        }

        // 联网查询成功后，若上次资料补取失败则重试一次
        maybe_retry_profile(ctx);
        return Ok(data);
    }

    log::error!(
        "萌娘百科请求失败（重试 {max_retries} 次后）\n  URL: {url}\n  最后错误: {last_error}"
    );
    let err = if last_error_is_timeout {
        ToolError::new(
            "moegirl_timeout",
            [("seconds", json!(timeout_secs))],
            format!("请求超时（{timeout_secs}秒）"),
        )
    } else {
        ToolError::new(
            "moegirl_request_failed",
            [
                ("retries", json!(max_retries)),
                ("detail", json!(last_error)),
            ],
            format!("请求失败（重试 {max_retries} 次后）: {last_error}"),
        )
    };
    Err(err)
}
