//! 缓存与当前账号匹配的资料，每个会话独立补取。

use serde::{Deserialize, Serialize};
use std::sync::{atomic::Ordering, Arc};
use tauri_plugin_store::StoreExt;

use super::request::{
    build_context_for, form_params, send_with_context, MoegirlRequestContext, RequestPurpose,
};
use super::{current_session_id, invalidate_session, publish_session, state, Session};
use crate::{error::ToolError, settings};

/// 用户资料缓存文件（Tauri Store）
const PROFILE_STORE_FILE: &str = "moegirl.json";
/// 资料缓存记录键：账号标识与资料保存在同一条记录
const PROFILE_KEY: &str = "profile";
/// 旧版直接写在 Store 根级的资料键。
const LEGACY_PROFILE_KEYS: &[&str] = &["groups", "rights", "displayname", "displaytag"];

/// 设置页展示的账号资料。
#[derive(Clone, Serialize, Deserialize)]
pub struct MoegirlProfile {
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    rights: Vec<String>,
    #[serde(default)]
    displayname: Option<String>,
    #[serde(default)]
    displaytag: Option<String>,
}

/// 资料和所属账号写入同一条缓存记录。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CachedProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    username: String,
    #[serde(flatten)]
    data: MoegirlProfile,
}

/// 资料缓存记录所属账号是否与当前会话一致
///
/// 优先按账号 ID 关联；会话缺少 ID 时按站点返回的规范用户名匹配。
/// 没有账号标识的旧版资料按缓存未命中处理。
pub(super) fn profile_matches(
    profile: &CachedProfile,
    session: &Session,
    username: Option<&str>,
) -> bool {
    if let Some(session_id) = session.user_id.as_deref().filter(|id| !id.is_empty()) {
        return profile.user_id.as_deref() == Some(session_id);
    }
    match username {
        Some(name) => profile.username == name,
        None => false,
    }
}

pub(super) fn read_session_profile(
    app: &tauri::AppHandle,
    session: &Session,
    username: Option<&str>,
) -> Option<MoegirlProfile> {
    username?;
    read_cached_profile(app)
        .filter(|profile| profile_matches(profile, session, username))
        .map(|profile| profile.data)
}

/// 缓存缺失或格式不兼容时，由调用方补取资料。
fn read_cached_profile(app: &tauri::AppHandle) -> Option<CachedProfile> {
    let path = match settings::config_file_path(app, PROFILE_STORE_FILE) {
        Ok(path) => path,
        Err(e) => {
            log::warn!("无法定位萌百资料缓存: {e}");
            return None;
        }
    };
    let store = match app.store(path) {
        Ok(store) => store,
        Err(e) => {
            log::warn!("无法加载萌百资料缓存: {e}");
            return None;
        }
    };
    let value = store.get(PROFILE_KEY)?;
    match serde_json::from_value(value) {
        Ok(profile) => Some(profile),
        Err(e) => {
            log::warn!("萌百资料缓存格式无法识别，按未命中处理: {e}");
            None
        }
    }
}

/// 写入资料缓存记录，失败时由调用方记录警告（不影响会话）
fn write_cached_profile(app: &tauri::AppHandle, profile: &CachedProfile) -> Result<(), ToolError> {
    let path = settings::config_file_path(app, PROFILE_STORE_FILE)?;
    let store = app
        .store(path)
        .map_err(|e| ToolError::raw(format!("无法加载萌百资料缓存: {e}")))?;
    let value = serde_json::to_value(profile)
        .map_err(|e| ToolError::raw(format!("萌百资料序列化失败: {e}")))?;
    store.set(PROFILE_KEY, value);
    for key in LEGACY_PROFILE_KEYS {
        store.delete(key);
    }
    store
        .save()
        .map_err(|e| ToolError::raw(format!("无法保存萌百资料缓存: {e}")))
}

/// 启动或登录后补取用户资料；失败后由后续联网查询重试
pub(super) fn spawn_profile_refresh(app: &tauri::AppHandle, session: Arc<Session>) {
    if session.username().is_none() {
        return;
    }
    if session.profile_fetching.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match fetch_profile(&app, &session).await {
            Ok(profile) => commit_profile(&app, &session, profile).await,
            Err(e)
                if matches!(
                    e.code.as_str(),
                    "moegirl_session_changed" | "moegirl_login_expired"
                ) =>
            {
                log::info!("萌百会话已变化，放弃本次资料更新: {e}");
            }
            Err(e) => {
                log::warn!("获取萌百用户资料失败，稍后联网查询时重试: {e}");
                session.profile_retry_pending.store(true, Ordering::Release);
            }
        }
        session.profile_fetching.store(false, Ordering::Release);
    });
}

/// 普通查询成功后重试同一会话的资料补取。
pub(super) fn maybe_retry_profile(ctx: &MoegirlRequestContext) {
    if ctx.purpose == RequestPurpose::Query
        && current_session_id(&ctx.app) == ctx.session.id
        && !ctx.session.profile_fetching.load(Ordering::Acquire)
        && ctx
            .session
            .profile_retry_pending
            .swap(false, Ordering::AcqRel)
    {
        spawn_profile_refresh(&ctx.app, Arc::clone(&ctx.session));
    }
}

/// 从 MediaWiki 值中读取字符串数组
fn string_array(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 查询当前账号的用户资料
///
/// 本应以当前账号登录的请求若被服务端按匿名处理（`userinfo.anon`），视为登录失效。
async fn fetch_profile(
    app: &tauri::AppHandle,
    session: &Arc<Session>,
) -> Result<CachedProfile, ToolError> {
    let username = session
        .username()
        .ok_or_else(|| ToolError::new("moegirl_login_expired", [], "登录状态已失效，请重新登录"))?;
    let ctx = build_context_for(app, Arc::clone(session), RequestPurpose::Profile)?;
    let res = send_with_context(
        &ctx,
        &form_params([
            ("action", "query"),
            ("meta", "userinfo"),
            ("uiprop", "groups|rights"),
            ("list", "users"),
            ("ususers", &username),
            ("usprop", "groups|rights"),
        ]),
    )
    .await?;

    let userinfo = res.pointer("/query/userinfo");
    let is_anon = userinfo
        .and_then(|value| value.get("anon"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if is_anon {
        invalidate_session(app, session).await;
        return Err(ToolError::new(
            "moegirl_login_expired",
            [],
            "登录状态已失效，请重新登录",
        ));
    }

    let user = res.pointer("/query/users/0");
    let canonical = userinfo
        .and_then(|value| value.get("name"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            user.and_then(|value| value.get("name"))
                .and_then(serde_json::Value::as_str)
        })
        .unwrap_or(&username)
        .to_string();
    let groups = string_array(
        user.and_then(|value| value.get("groups"))
            .or_else(|| userinfo.and_then(|value| value.get("groups"))),
    );
    let rights = string_array(
        user.and_then(|value| value.get("rights"))
            .or_else(|| userinfo.and_then(|value| value.get("rights"))),
    );
    let displayname = user
        .and_then(|value| value.get("displayname"))
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let displaytag = user
        .and_then(|value| value.get("displaytag"))
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    Ok(CachedProfile {
        user_id: session.user_id.clone(),
        username: canonical,
        data: MoegirlProfile {
            groups,
            rights,
            displayname,
            displaytag,
        },
    })
}

/// 提交资料缓存：核对会话与账号后再更新，避免旧请求覆盖当前会话
async fn commit_profile(app: &tauri::AppHandle, session: &Arc<Session>, profile: CachedProfile) {
    let _guard = state(app).transition.lock().await;
    if current_session_id(app) != session.id {
        return;
    }
    if let Some(profile_id) = profile.user_id.as_deref() {
        if session.user_id.as_deref() != Some(profile_id) {
            return;
        }
    }
    session.set_username(profile.username.clone());
    if let Err(e) = write_cached_profile(app, &profile) {
        log::warn!("写入萌百资料缓存失败: {e}");
    }
    publish_session(app, None, false);
}
