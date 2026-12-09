# 萌娘百科 API 使用文档

- [持久化设置项](#持久化设置项)
- [会话与用户资料](#会话与用户资料)
- [批量查询命令](#批量查询命令)
- [自动添加的参数](#自动添加的参数)
- [continue 分页机制](#continue-分页机制)
  - [continue 字段与 prop 的对应关系](#continue-字段与-prop-的对应关系)
  - [处理规则](#处理规则)
  - [示例](#示例)


## 持久化设置项

设置项存储在 Tauri Store 的 `settings.json` 中，由前端 `useSettingsStore` 写入、后端请求上下文读取。

| Store Key | 类型 | 默认值 | 说明 |
|-----------|------|--------|------|
| `moegirlApiHost` | `mzh.moegirl.org.cn` \| `zh.moegirl.org.cn` | `mzh.moegirl.org.cn` | 萌娘百科 API 域名前缀 |
| `moegirlJumpHost` | 同上 \| `'same'` | `'same'` | 萌娘百科跳转域名前缀，`'same'` 表示与请求域名一致 |
| `moegirlUserAgent` | string | `DEFAULT_USER_AGENT` | 萌娘百科请求 User-Agent |
| `moegirlRetries` | number | `1` | 请求失败重试次数 |
| `moegirlRetryDelay` | number | `1000` | 请求失败重试间隔（毫秒） |
| `moegirlTimeout` | number | `30` | 请求超时时长（秒） |

## 会话与用户资料

应用内只维护一个「当前会话」，每个会话持有独立的 Cookie 容器（`cookie_store`）。请求上下文在创建时固定发起时的会话，登录、退出或失效只切换当前会话：

- **登录** `moegirl_login(username, password)`：在独立容器中获取 login token 并提交 `clientlogin`。成功后切换为当前会话并写回凭据存储。登录与退出串行执行。
- **退出** `moegirl_logout()`：与登录失效共用清理逻辑，切换到新的空容器并清空凭据存储。凭据清理失败时界面仍切换为已退出，返回值中的 `warning`（`moegirl_keyring_cleanup_failed`）提示下次启动可能读到旧凭据。
- **快照** `moegirl_session()`：返回 `{ session, warning?, sessionExpired }`。`session` 包含 `seq`、`username` 和 `profile`。登录、资料更新、退出或失效时递增 `seq`，前端据此丢弃旧快照。服务端确认 Cookie 失效时，会在对应事件中将 `sessionExpired` 设为 `true`，使任意页面都能提示用户重新登录；普通快照和手动退出时该值为 `false`。
- **事件** `moegirl-session`：三个会话命令和事件使用同一种返回结构。`profile` 包含 `groups`、`rights`、`displayname` 和 `displaytag`。前端启动时先订阅事件，再读取初始快照。

资料查询要求当前账号已登录。收到 `notloggedin`、`assertuserfailed` 或 `userinfo.anon: true` 时清理当前会话。`action-notallowed` 返回 `moegirl_permission_denied`。权限错误、超时和解析失败均保留当前会话。账号切换或退出后，旧任务在处理响应、重试或请求下一页前返回 `moegirl_session_changed`。

### 凭据与资料缓存

- Cookie 经系统凭据存储（keyring）持久化。service 使用 Tauri 应用标识，正式版为 `com.bearbin.mgp-vn-tool`，entry 为 `moegirl-cookies`。萌百各子站点共用 Cookie 容器，`Domain=moegirl.org.cn` 的 Cookie 会携带到相应子域。
- keyring 仅以紧凑格式持久化具有有效 `Max-Age` 或 `Expires` 的 SSO 登录 Cookie；会话 Cookie 和短期路由 Cookie 只在当前应用进程中保留。只有当前会话的 Cookie 会写入，旧会话收到的 `Set-Cookie` 只更新其自身容器。
- 用户资料（用户组、权限、显示昵称）由 Rust 通过 Tauri Store 写入 `moegirl.json` 的 `profile` 记录，账号标识与资料保存在同一条记录中。匹配时优先使用账号 ID（`moegirlSSOUserID`），会话缺少 ID 时使用站点返回的规范用户名；没有账号标识的旧版资料按缓存未命中处理，下次写入资料时会清除旧版独立键。
- 启动或登录后缺少资料时异步补取；补取失败不影响使用，后端会在后续联网查询成功时再重试一次。

## 批量查询命令

声优模板弹窗使用 `moegirl_query_cv_index()` → `queryCvIndex`（封装于 `src/api/moegirl.ts`）：解析 `{{R-18作品声优索引}}`，用 `scraper` 提取 `a.new` 红链，返回声优显示名与从链接查询参数解码出的条目标题。

`src-tauri/src/moegirl/query.rs` 提供内部批量查询入口 `MoegirlQuery`。每次任务开始时查询 `apihighlimits` 权限，按 500 或 50 条分批并处理 continue 分页。

- `page_info`：按输入标题返回页面信息（pageId、消歧义、分类），重定向与繁简转换已在内部解析，供会社、声优与作品生成流程使用
- `page_data`：在页面信息之外汇总反向重定向，供条目统计补齐资料与复核候选别名
- `log_events`：查询指定时段内主命名空间的创建日志和各命名空间的移动日志，携带历史页面 ID（`logpage`）供匹配
- `page_wikitexts`：批量获取页面源代码，跟完续页，供候选预填与生成流程使用

查询上下文（client、超时、重试配置和发起时的会话）在单个任务内复用，响应解析失败时报 `moegirl_parse_failed` 错误。

## 自动添加的参数

Rust 请求层固定使用以下参数：

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `format` | `"json"` | JSON 响应 |
| `formatversion` | `"2"` | 使用 MediaWiki JSON v2 结构 |
| `utf8` | `"1"` | 保留响应中的 Unicode 字符 |

## continue 分页机制

当单次请求返回的数据超过 `limit` 限制时，响应中会额外返回 `continue` 对象，表示还有更多数据未返回。只要响应中存在 `continue`，就需要继续发起请求获取剩余数据。

### continue 字段与 prop 的对应关系

`continue` 中的字段取决于请求的 `prop` 参数，不同的 `prop` 会产生不同的 continue 字段：

| prop | continue 字段 | 说明 |
|------|--------------|------|
| `categories` | `clcontinue` | 分类数据未返回完 |
| `redirects` | `rdcontinue` | 页面重定向列表未返回完 |
| `revisions` | `rvcontinue` | 页面版本数据未返回完 |
| `logevents`（list） | `lecontinue` | 日志未返回完 |
| 任意 prop | `continue` | 通用分页 token |

### 处理规则

1. **只要有 `continue` 就要继续请求**，直到响应中不再出现 `continue` 为止
2. **`continue` 中所有字段都要原样作为请求参数传入**，缺一不可
3. 多个 `continue` 字段可以同时出现，例如同时请求 `prop: ["redirects", "categories"]` 时，可能同时返回 `rdcontinue`、`clcontinue` 和 `continue`
4. 如果服务端重复返回同一个游标，任务以错误结束，避免无限请求。

### 示例

以页面数据查询（`MoegirlQuery::page_data`）的请求为例（`prop: ['info', 'redirects', 'categories']`），首次请求返回：

```json
{
  "continue": {
    "clcontinue": "434382|PlayStation_4游戏",
    "continue": "||"
  },
  "query": { "...": "..." }
}
```

需要将 `continue` 中的所有字段作为参数发起下一次请求：

```jsonc
{
  "action": "query",
  "prop": "info|redirects|categories",
  "titles": ["冥契的牧神节", "只愿"],
  "redirects": "1",
  "converttitles": "1",
  "clshow": "!hidden",
  "cllimit": "max",
  "rdprop": "title",
  "rdlimit": "max",
  // 以下为 continue 字段，必须全部传入
  "clcontinue": "434382|PlayStation_4游戏",
  "continue": "||"
}
```

当响应中不再包含 `continue` 时，表示所有数据已返回完毕。
