# 飞书统计表 API 使用说明

本文说明项目对飞书统计表的封装约定。具体接口、字段见飞书开放平台文档。

`src-tauri/src/articles/feishu.rs` 封装统计表的读取、追加、公式与样式，由 `src-tauri/src/articles.rs` 的条目统计命令调用。

## 权限与配置

- App ID 和 App Secret 由后端从 Tauri Store 的 `settings.json` 读取，前端调用统计命令时不传凭据。
- 后端使用 `tenant_access_token` 调用飞书接口。
- 应用需要开通 `sheets:spreadsheet` 权限，并被添加为目标表格协作者。

## 表格列约定

统计表第一行为表头，数据从第二行开始：

| A | B | C | D | E | F |
| --- | --- | --- | --- | --- | --- |
| 日文原名 | 条目名 | 制作组织 | 发行时间 | 创建时间 | 制作组织序号（COUNTIF 公式） |

调用方只提交业务字段，后端负责转换为 A-F 列数据。日期会转换为 Excel 序列号，F 列写入飞书公式对象。

## 调用流程

```mermaid
flowchart TD
    A["articles 命令（refresh/check/append）"] --> B["feishu::fetch_sheet / feishu::append_rows"]
    B --> C["feishu_get_token_inner()\n获取 tenant_access_token"]
    C --> D["调用飞书表格接口"]
    D --> E{"HTTP 状态和业务 code 正常?"}
    E -- "是" --> F["解析并返回结构化结果"]
    E -- "否" --> G["format_feishu_error()\n生成可操作的错误提示"]
    F --> H["articles 更新本地快照"]
    G --> H
```

| 函数 | 作用 |
| --- | --- |
| `fetch_sheet` | 读取 `A2:E`，跳过表头，返回业务字段行 |
| `append_rows` | 追加业务数据，返回已写入、明确失败或结果不明 |

### 追加流程

1. 将业务字段转换为 A–E 列数据，调用 `values_append` 以 `INSERT_ROWS` 在 `A2:E` 数据区追加新行。
2. 从响应中读取 `data.updates.updatedRange`，解析实际写入的首尾行号。
3. 校验工作表、A–E 列和行数，并回读 A–E 区域核对本批内容。范围或内容校验失败时提示人工补录。
4. `write_sequence_formulas()` 向 `values_batch_update` 发起 `POST`，按实际写入行回写 F 列序号公式。
5. `set_new_row_style_inner()` 调用 `styles_batch_update`，按实际写入范围设置日期格式、竖向边框和对齐方式。

飞书在核对后仍可能收到其他客户端的行变更，公式和样式按核对时的行号写入。

追加结果分三种：

- **已写入**：数据确认写入；公式或样式失败时通过警告返回，不回滚数据；
- **明确失败**：服务端拒绝或凭证/权限错误，数据未写入，保留用户编辑内容供重试；
- **结果不明**：请求已发出，但遇到超时、连接中断、`5xx`、缺少业务码或响应无法解析。审核弹窗保留提交批次，供用户回读统计表核对。核对只比较 A–E 列，公式和样式由用户在飞书确认。

## 错误提示

后端按 HTTP 状态区分高价值错误：

- `401`：访问凭证无效或已过期；
- `403`：应用缺少表格权限；
- `404`：表格或工作表不存在；
- `429`：请求过于频繁；
- `5xx`：飞书服务异常；
- 其他状态（包括 `400`）：保留飞书返回的错误信息，不推断为权限问题。
