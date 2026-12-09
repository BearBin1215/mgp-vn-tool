//! 萌百会话与查询。迟到的响应只会更新发起请求的会话容器。

mod profile;
pub(crate) mod query;
mod request;

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use cookie_store::CookieStore;
use keyring::Entry;
use reqwest::Url;
use reqwest_cookie_store::CookieStoreMutex;
use serde::Serialize;
use serde_json::json;
use tauri::Emitter;

use self::profile::{read_session_profile, spawn_profile_refresh, MoegirlProfile};
use self::request::{build_context_for, form_params, send_with_context, RequestPurpose};
use crate::error::ToolError;

/// 萌百 cookies 在凭据存储中的条目名
const COOKIE_ENTRY: &str = "moegirl-cookies";
/// 本地登录态检查使用的固定 URL
const LOGIN_CHECK_URL: &str = "https://mzh.moegirl.org.cn/api.php";
/// 需要跨应用启动持久化的登录凭据 Cookie
const PERSISTENT_COOKIE_NAMES: &[&str] =
    &["moegirlSSOUserID", "moegirlSSOUserName", "moegirlSSOToken"];

/// 会话快照事件名：前端启动时先订阅事件，再读取初始快照
const SESSION_EVENT: &str = "moegirl-session";

/// 会话快照：前端据此展示登录状态与用户资料
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoegirlSession {
    /// 快照序号，登录、资料更新、退出或失效时递增；前端只采纳较新的快照
    pub seq: u64,
    /// 当前登录用户名，未登录为 null
    pub username: Option<String>,
    /// 与当前账号匹配的资料缓存，未命中时为 null
    pub profile: Option<MoegirlProfile>,
}

/// 会话命令的返回值：快照 + 非阻断警告（如凭据清理失败）
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoegirlSessionUpdate {
    pub session: MoegirlSession,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<ToolError>,
    /// 服务端确认该账号 Cookie 已失效。
    pub session_expired: bool,
}

/// 从系统凭据存储加载 CookieStore
fn load_cookie_store(service: &str) -> CookieStore {
    match Entry::new(service, COOKIE_ENTRY).and_then(|entry| entry.get_password()) {
        Ok(text) => load_cookie_store_json(&text),
        Err(keyring::Error::NoEntry) => CookieStore::default(),
        Err(e) => {
            log::warn!("从凭据存储读取 Cookie 失败: {e}");
            CookieStore::default()
        }
    }
}

/// 从 keyring 中的紧凑 JSON 恢复持久化 Cookie
fn load_cookie_store_json(text: &str) -> CookieStore {
    let url = Url::parse(LOGIN_CHECK_URL).expect("固定的萌百登录检查 URL 必须合法");
    let mut store = CookieStore::default();
    if let Ok(headers) = serde_json::from_str::<Vec<String>>(text) {
        for header in headers {
            if let Err(e) = store.parse(&header, &url) {
                log::warn!("忽略无法恢复的萌百 Cookie: {e}");
            }
        }
        return store;
    }
    // 兼容本次引入 cookie_store 后产生的完整 JSON；下一次写入时会自动压缩为关键 Cookie。
    if let Ok(store) = cookie_store::serde::json::load(Cursor::new(text.as_bytes())) {
        return store;
    }
    // 旧版自定义对象数组缺少完整过期信息，无法安全迁移。
    log::warn!("凭据存储中的 Cookie 数据格式过旧或已损坏，已忽略");
    store
}

/// 读取指定 Cookie 的明文值（未过期且适用于萌百 API）
fn cookie_value(store: &CookieStore, name: &str) -> Option<String> {
    let url = Url::parse(LOGIN_CHECK_URL).expect("固定的萌百登录检查 URL 必须合法");
    store
        .get_request_values(&url)
        .find(|(key, value)| *key == name && !value.is_empty())
        .map(|(_, value)| value.to_string())
}

/// 从适用于萌百 API 的未过期 Cookie 中读取登录用户名
fn login_username(store: &CookieStore) -> Option<String> {
    let url = Url::parse(LOGIN_CHECK_URL).expect("固定的萌百登录检查 URL 必须合法");
    let mut username = None;
    let mut has_token = false;
    for (name, value) in store.get_request_values(&url) {
        match name {
            "moegirlSSOUserName" if !value.is_empty() => username = Some(value),
            "moegirlSSOToken" if !value.is_empty() => has_token = true,
            _ => {}
        }
    }
    if !has_token {
        return None;
    }
    Some(
        urlencoding::decode(username?)
            .unwrap_or_default()
            .into_owned(),
    )
}

/// 将关键登录 Cookie 序列化为适合 keyring 限制的紧凑 JSON
///
/// 结果排序以保证序列化稳定，便于与上次写入内容比对检测变更。
fn serialize_persistent_cookies(store: &CookieStore) -> Result<String, serde_json::Error> {
    let mut headers: Vec<String> = store
        .iter_unexpired()
        .filter(|cookie| cookie.is_persistent() && PERSISTENT_COOKIE_NAMES.contains(&cookie.name()))
        .map(|cookie| {
            let raw: cookie_store::RawCookie<'static> = cookie.clone().into();
            raw.to_string()
        })
        .collect();
    headers.sort();
    serde_json::to_string(&headers)
}

/// 一次登录会话：请求上下文持有发起时的会话，切换后旧容器只影响自身
struct Session {
    /// 会话标识，每次切换递增；请求在重试与分页前比对以结束旧请求
    id: u64,
    /// 会话 Cookie 容器，登录凭据只在本容器内更新
    jar: Arc<CookieStoreMutex>,
    /// 会话用户名（Cookie 解码或资料查询返回的规范用户名）
    username: RwLock<Option<String>>,
    /// 萌百账号 ID（SSO Cookie），用于匹配资料缓存
    user_id: Option<String>,
    profile_fetching: AtomicBool,
    profile_retry_pending: AtomicBool,
}

impl Session {
    /// 从账号 Cookie 读取会话身份。
    fn new(id: u64, jar: Arc<CookieStoreMutex>) -> Self {
        let (username, user_id) = {
            let store = jar.lock().expect("Cookie 锁中毒，数据可能不一致");
            (
                login_username(&store),
                cookie_value(&store, "moegirlSSOUserID"),
            )
        };
        Self {
            id,
            jar,
            username: RwLock::new(username),
            user_id,
            profile_fetching: AtomicBool::new(false),
            profile_retry_pending: AtomicBool::new(false),
        }
    }

    /// 当前会话用户名，未登录时返回 None
    fn username(&self) -> Option<String> {
        self.username
            .read()
            .expect("会话用户名锁中毒")
            .clone()
            .filter(|name| !name.is_empty())
    }

    /// 用站点返回的规范用户名更新会话
    fn set_username(&self, username: String) {
        *self.username.write().expect("会话用户名锁中毒") = Some(username);
    }
}

struct MoegirlState {
    /// 当前会话
    current: RwLock<Arc<Session>>,
    /// 下一个会话标识
    next_id: AtomicU64,
    /// 当前已发布的快照序号
    seq: AtomicU64,
    /// 串行登录、退出/失效清理与资料缓存提交
    transition: tokio::sync::Mutex<()>,
    /// 凭据存储写入基准
    persisted: Mutex<Option<String>>,
}

/// 全局会话状态，首次访问时从凭据存储恢复 Cookie
fn state(app: &tauri::AppHandle) -> &'static MoegirlState {
    static STATE: OnceLock<MoegirlState> = OnceLock::new();
    STATE.get_or_init(|| {
        let jar = Arc::new(CookieStoreMutex::new(load_cookie_store(
            &app.config().identifier,
        )));
        let baseline = {
            let store = jar.lock().expect("Cookie 锁中毒，数据可能不一致");
            serialize_persistent_cookies(&store).ok()
        };
        MoegirlState {
            current: RwLock::new(Arc::new(Session::new(1, jar))),
            next_id: AtomicU64::new(2),
            seq: AtomicU64::new(1),
            transition: tokio::sync::Mutex::new(()),
            persisted: Mutex::new(baseline),
        }
    })
}

/// 当前会话快照（克隆句柄，供请求上下文持有）
fn current_session(app: &tauri::AppHandle) -> Arc<Session> {
    state(app).current.read().expect("会话锁中毒").clone()
}

/// 当前会话标识，用于判断请求是否已过期
fn current_session_id(app: &tauri::AppHandle) -> u64 {
    current_session(app).id
}

/// 会话已切换时用于结束旧请求的错误
fn session_changed_error() -> ToolError {
    ToolError::new("moegirl_session_changed", [], "登录状态已变化，请重试")
}

/// 将关键登录 Cookie 写入系统凭据存储，内容与基准一致时跳过
///
/// 只写入当前会话：退出或切换账号后，旧容器收到的 Set-Cookie 不再落盘。
/// `force` 为 true 时跳过基准比对，用于登录成功等必须覆盖凭据存储的场景。
fn persist_cookies(app: &tauri::AppHandle, session: &Arc<Session>, force: bool) {
    let mut persisted = state(app).persisted.lock().expect("持久化状态锁中毒");
    if current_session_id(app) != session.id {
        return;
    }
    // 在写入锁内读取容器，避免较早的 Cookie 快照覆盖较新的写入。
    let json = {
        let store = session.jar.lock().expect("Cookie 锁中毒，数据可能不一致");
        match serialize_persistent_cookies(&store) {
            Ok(json) => json,
            Err(e) => {
                log::warn!("Cookie 序列化失败: {e}");
                return;
            }
        }
    };
    if !force && persisted.as_deref() == Some(json.as_str()) {
        return;
    }
    let entry = match Entry::new(&app.config().identifier, COOKIE_ENTRY) {
        Ok(e) => e,
        Err(e) => {
            log::warn!("无法访问系统凭据存储，cookies 未持久化: {e}");
            return;
        }
    };
    // 写失败时不更新基准，下次成功响应后会重新尝试写入
    match entry.set_password(&json) {
        Ok(()) => *persisted = Some(json),
        Err(e) => log::warn!("Cookie 持久化失败: {e}"),
    }
}

/// 清空凭据存储中的萌百 Cookie
///
/// 退出与失效共用：即使清理失败，调用方仍会切换为已退出状态，
/// 返回的警告用于提示下次启动可能读到旧凭据。
fn clear_persisted_cookies(app: &tauri::AppHandle) -> Option<ToolError> {
    let mut persisted = state(app).persisted.lock().expect("持久化状态锁中毒");
    let result = Entry::new(&app.config().identifier, COOKIE_ENTRY)
        .and_then(|entry| entry.set_password("[]"));
    match result {
        Ok(()) => {
            *persisted = Some("[]".to_string());
            None
        }
        Err(e) => {
            log::warn!("清除凭据存储中的萌百 Cookie 失败: {e}");
            Some(ToolError::new(
                "moegirl_keyring_cleanup_failed",
                [("detail", json!(e.to_string()))],
                format!("无法清除系统凭据存储中的萌百登录凭据，下次启动可能仍读到旧账号: {e}"),
            ))
        }
    }
}

/// 构造当前会话的快照；`seq` 由调用方给出（发布时递增，读取时取当前值）
fn snapshot(app: &tauri::AppHandle, seq: u64) -> MoegirlSession {
    let session = current_session(app);
    let username = session.username();
    let profile = read_session_profile(app, &session, username.as_deref());
    MoegirlSession {
        seq,
        username,
        profile,
    }
}

/// 递增快照序号并发布会话事件
fn publish_session(
    app: &tauri::AppHandle,
    warning: Option<ToolError>,
    session_expired: bool,
) -> MoegirlSessionUpdate {
    let seq = state(app).seq.fetch_add(1, Ordering::SeqCst) + 1;
    let payload = MoegirlSessionUpdate {
        session: snapshot(app, seq),
        warning,
        session_expired,
    };
    if let Err(e) = app.emit(SESSION_EVENT, &payload) {
        log::warn!("发布萌百会话事件失败: {e}");
    }
    payload
}

/// 读取当前快照（不递增序号），供命令返回
fn current_snapshot(app: &tauri::AppHandle) -> MoegirlSessionUpdate {
    MoegirlSessionUpdate {
        session: snapshot(app, state(app).seq.load(Ordering::SeqCst)),
        warning: None,
        session_expired: false,
    }
}

/// 结束会话：切换到新的空容器并清理凭据存储
///
/// 退出与失效共用本逻辑；`expired_id` 用于失效场景，会话已被其他操作切换时直接返回。
async fn end_session(app: &tauri::AppHandle, expired_id: Option<u64>) -> MoegirlSessionUpdate {
    let state = state(app);
    let _guard = state.transition.lock().await;
    if let Some(id) = expired_id {
        if current_session_id(app) != id {
            return current_snapshot(app);
        }
    }
    let session = Arc::new(Session::new(
        state.next_id.fetch_add(1, Ordering::SeqCst),
        Arc::new(CookieStoreMutex::new(CookieStore::default())),
    ));
    *state.current.write().expect("会话锁中毒") = session;
    let cleanup_warning = clear_persisted_cookies(app);
    publish_session(app, cleanup_warning, expired_id.is_some())
}

/// 服务端明确判定当前账号已退出登录时清理会话
async fn invalidate_session(app: &tauri::AppHandle, expired: &Arc<Session>) {
    end_session(app, Some(expired.id)).await;
}

/// 读取当前会话快照；已登录但缺少资料时异步补取
#[tauri::command]
pub async fn moegirl_session(app: tauri::AppHandle) -> MoegirlSessionUpdate {
    let _guard = state(&app).transition.lock().await;
    let update = current_snapshot(&app);
    if update.session.profile.is_none() {
        spawn_profile_refresh(&app, current_session(&app));
    }
    update
}

/// 登录萌娘百科：获取登录 token 并提交 clientlogin，成功时切换到新会话
///
/// 登录使用独立容器，只有成功时才将它设为当前会话；失败原因按 MediaWiki 原文透传，
/// 不做简繁转换，避免改变服务端语义。登录先发布已确认的会话，再异步获取资料。
#[tauri::command]
pub async fn moegirl_login(
    app: tauri::AppHandle,
    username: String,
    password: String,
) -> Result<MoegirlSessionUpdate, ToolError> {
    let state = state(&app);
    // 串行化登录与退出：期间发生的退出会等待本次登录结束，再清空结果
    let _guard = state.transition.lock().await;

    // 独立容器：不继承当前 Cookie，登录过程中的 Set-Cookie 只写入新容器
    let login_session = Arc::new(Session::new(
        current_session_id(&app),
        Arc::new(CookieStoreMutex::new(CookieStore::default())),
    ));
    let ctx = build_context_for(&app, Arc::clone(&login_session), RequestPurpose::Login)?;

    // login token 为一次性凭据，随登录请求消耗，无需缓存
    let token_res = send_with_context(
        &ctx,
        &form_params([("action", "query"), ("meta", "tokens"), ("type", "login")]),
    )
    .await?;
    let logintoken = token_res
        .pointer("/query/tokens/logintoken")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            ToolError::new(
                "moegirl_token_missing",
                [("token_type", json!("login"))],
                "获取 login Token 失败",
            )
        })?;

    let login_res = send_with_context(
        &ctx,
        &form_params([
            ("action", "clientlogin"),
            ("username", &username),
            ("password", &password),
            ("rememberMe", "1"),
            ("loginreturnurl", LOGIN_CHECK_URL),
            ("logintoken", logintoken),
        ]),
    )
    .await;

    // 登录失败可能以顶层 error 字段返回（此时请求层已转为 moegirl_api_error），也可能在 clientlogin 对象内
    let data = match login_res {
        Ok(data) => data,
        Err(e) if e.code == "moegirl_api_error" => {
            let info = e
                .params
                .get("info")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            return Err(login_failure(info));
        }
        Err(e) => return Err(e),
    };

    let clientlogin = data.get("clientlogin");
    let status = clientlogin
        .and_then(|c| c.get("status"))
        .and_then(serde_json::Value::as_str);
    if status != Some("PASS") {
        let message = clientlogin
            .and_then(|c| c.get("message"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        return Err(login_failure(message));
    }
    let confirmed = clientlogin
        .and_then(|c| c.get("username"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or(username);

    let session = Arc::new(Session::new(
        state.next_id.fetch_add(1, Ordering::SeqCst),
        Arc::clone(&login_session.jar),
    ));
    session.set_username(confirmed);
    *state.current.write().expect("会话锁中毒") = Arc::clone(&session);
    persist_cookies(&app, &session, true);
    let update = publish_session(&app, None, false);
    spawn_profile_refresh(&app, session);
    Ok(update)
}

/// 生成登录失败错误：有服务端原因时原文透传，无原因时用错误码交由前端翻译
fn login_failure(message: &str) -> ToolError {
    if message.is_empty() {
        ToolError::new("moegirl_login_failed", [], "登录失败")
    } else {
        ToolError::raw(message.to_string())
    }
}

/// 退出登录：清空内存和凭据存储中的 cookie
///
/// 凭据清理失败不影响界面切换为已退出，警告随返回值与事件提示用户。
#[tauri::command]
pub async fn moegirl_logout(app: tauri::AppHandle) -> MoegirlSessionUpdate {
    end_session(&app, None).await
}

#[cfg(test)]
mod tests {
    use cookie_store::CookieStore;
    use reqwest::Url;
    use std::sync::{atomic::Ordering, Arc};

    use reqwest_cookie_store::CookieStoreMutex;

    use super::profile::{profile_matches, CachedProfile};
    use super::{load_cookie_store_json, login_username, serialize_persistent_cookies, Session};

    /// 构造测试使用的萌百 API URL
    fn test_url() -> Url {
        Url::parse("https://mzh.moegirl.org.cn/api.php").unwrap()
    }

    /// 构造指定账号 ID 的测试会话
    fn test_session(user_id: Option<&str>, username: Option<&str>) -> Session {
        let mut session = Session::new(1, Arc::new(CookieStoreMutex::new(CookieStore::default())));
        session.user_id = user_id.map(str::to_owned);
        if let Some(username) = username {
            session.set_username(username.to_owned());
        }
        session
    }

    /// 验证 keyring 格式仅保存长期 SSO Cookie，且大小低于 Windows 凭据限制
    #[test]
    fn persists_only_persistent_cookies() {
        let url = test_url();
        let mut store = CookieStore::default();
        store
            .parse(
                "moegirlSSO_session=session; Path=/; Domain=.moegirl.org.cn; HttpOnly",
                &url,
            )
            .unwrap();
        store
            .parse(
                "moegirlSSOUserID=882152; Max-Age=15552000; Path=/; Domain=.moegirl.org.cn; HttpOnly",
                &url,
            )
            .unwrap();
        store
            .parse(
                "moegirlSSOUserName=BearBot; Max-Age=15552000; Path=/; Domain=.moegirl.org.cn; HttpOnly",
                &url,
            )
            .unwrap();
        store
            .parse(
                "moegirlSSOToken=token; Max-Age=15552000; Path=/; Domain=.moegirl.org.cn; HttpOnly",
                &url,
            )
            .unwrap();
        store
            .parse(
                "cpPosIndex=route; Max-Age=10; Path=/; Domain=.moegirl.org.cn; HttpOnly",
                &url,
            )
            .unwrap();

        let data = serialize_persistent_cookies(&store).unwrap();
        assert!(data.encode_utf16().count() < 2_560);
        let headers: Vec<String> = serde_json::from_str(&data).unwrap();
        assert_eq!(headers.len(), 3);

        let restored = load_cookie_store_json(&data);
        let values: Vec<_> = restored.get_request_values(&url).collect();
        assert!(values.contains(&("moegirlSSOToken", "token")));
        assert!(!values.iter().any(|(name, _)| *name == "moegirlSSO_session"));
        assert!(!values.iter().any(|(name, _)| *name == "cpPosIndex"));
    }

    /// 验证服务端通过 Max-Age=0 删除已有 Cookie
    #[test]
    fn removes_cookie_with_zero_max_age() {
        let url = test_url();
        let mut store = CookieStore::default();
        store
            .parse("moegirlSSOToken=token; Max-Age=60; Path=/", &url)
            .unwrap();
        store
            .parse("moegirlSSOToken=; Max-Age=0; Path=/", &url)
            .unwrap();
        assert!(!store
            .get_request_values(&url)
            .any(|(name, _)| name == "moegirlSSOToken"));
    }

    /// 验证只有用户名和令牌 Cookie 同时有效时才判定为已登录
    #[test]
    fn requires_username_and_token_for_login() {
        let url = test_url();
        let mut store = CookieStore::default();
        store
            .parse(
                "moegirlSSOUserName=BearBot; Max-Age=60; Path=/; Domain=.moegirl.org.cn",
                &url,
            )
            .unwrap();
        assert_eq!(login_username(&store), None);

        store
            .parse(
                "moegirlSSOToken=token; Max-Age=60; Path=/; Domain=.moegirl.org.cn",
                &url,
            )
            .unwrap();
        assert_eq!(login_username(&store), Some("BearBot".to_string()));
    }

    /// 验证资料缓存优先按账号 ID 匹配，缺少 ID 时按规范用户名匹配
    #[test]
    fn matches_profile_by_account_id_then_username() {
        let profile: CachedProfile = serde_json::from_value(serde_json::json!({
            "userId": "882152",
            "username": "BearBot",
            "groups": [],
            "rights": [],
        }))
        .unwrap();

        let by_id = test_session(Some("882152"), Some("BearBot"));
        assert!(profile_matches(&profile, &by_id, Some("BearBot")));

        // 账号 ID 不同时不匹配，即使用户名相同
        let other_id = test_session(Some("100"), Some("BearBot"));
        assert!(!profile_matches(&profile, &other_id, Some("BearBot")));

        // 会话缺少账号 ID 时回退用户名匹配
        let by_name = test_session(None, Some("BearBot"));
        assert!(profile_matches(&profile, &by_name, Some("BearBot")));
        let another_name = test_session(None, Some("Other"));
        assert!(!profile_matches(&profile, &another_name, Some("Other")));

        // 未登录时不匹配任何缓存
        let anonymous = test_session(None, None);
        assert!(!profile_matches(&profile, &anonymous, None));
    }

    /// 旧账号正在补取资料时，新会话仍可独立开始补取。
    #[test]
    fn isolates_profile_fetch_per_session() {
        let old = test_session(Some("1"), Some("旧账号"));
        let new = test_session(Some("2"), Some("新账号"));
        old.profile_fetching.store(true, Ordering::Release);
        old.profile_retry_pending.store(true, Ordering::Release);
        assert!(!new.profile_fetching.load(Ordering::Acquire));
        assert!(!new.profile_retry_pending.load(Ordering::Acquire));
    }
}
