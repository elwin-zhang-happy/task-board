# Lighthouse Task Board HTTP 接口文档

本文件描述 Lighthouse Task Board 暴露的全部 HTTP 接口。后端位于 `crates/backend`（Axum + SQLite），
桌面应用与独立服务器共用同一套 Router，因此下面的接口在两种运行形态下完全一致。
文档导航见 [README.md](README.md)。

- 所有业务接口都是本地回环上的 JSON-over-HTTP 调用，没有 GraphQL、RPC 或 IPC 入口。
- 前端（`src/api/`）只通过本文件描述的接口访问业务数据；`invoke` 仅用于取得 API 配置。
- 数据按 `tenant_id` 隔离。本地安装只有一个租户，结构上预留了多租户。

## 1. 运行形态与连接信息

### 1.1 桌面应用（Tauri）

- 监听地址：`http://127.0.0.1:<port>`，端口从 `17820` 开始，在 `17820–17839` 内取第一个可用端口。
- 数据库：应用数据目录下的 `lighthouse-task-board.db`（Windows
  `%APPDATA%\com.lighthouse.taskboard`、macOS
  `~/Library/Application Support/com.lighthouse.taskboard`、Linux
  `${XDG_DATA_HOME:-~/.local/share}/com.lighthouse.taskboard`）。
- Bearer token：持久化在 `app_data_dir/api-token`（Unix 权限 `0600`），启动时加载、
  缺失时生成；通过 `api_config` IPC 命令交给 WebView。本机 `tb` CLI 读取同一文件
  （或工作目录、环境变量中的 token）并与端口自动配对，因此 agent 不需要直接处理
  token。不要把 token 写进共享脚本、URL 或日志。
- 租户：`00000000-0000-0000-0000-000000000001`。

### 1.2 独立服务器（供本地 agent / 浏览器调试）

```sh
cargo run -p lighthouse-task-board-backend --bin server -- --port 17820
```

| 参数 | 环境变量 | 默认值 |
| --- | --- | --- |
| `--db` | `DATABASE_URL` | `sqlite://lighthouse-task-board.db?mode=rwc` |
| `--port` | `PORT` | `17820` |
| `--token` | `API_TOKEN` | 未提供时生成并写入 token 文件 |

- token 未通过参数或环境变量提供时，服务器会在数据库同目录创建 `api-token`
  （Unix 权限 `0600`）并复用；token 不会写入日志。
- 默认数据库是工作目录下的 `lighthouse-task-board.db`，token 文件即工作目录下的 `api-token`。
- 数据库使用 WAL、`busy_timeout = 5s`，可与桌面应用同时打开同一文件。两个进程的事件总线
  相互独立，但桌面进程会轮询共享数据库的看板版本号，并在另一个进程写入时向看板推送
  `board.changed`（约 2 秒内），不需要刷新页面。

### 1.3 鉴权

除 `/api/health` 外，每个请求都必须同时携带：

```http
Authorization: Bearer <api-token>
X-Tenant-ID: 00000000-0000-0000-0000-000000000001
```

- 缺少或错误的 token → `401 unauthorized`。
- 缺少租户头 → `400 tenant_required`。
- 租户头不是合法 UUID → `400 bad_request`。
- 租户不存在 → `404 tenant_not_found`。

## 2. 通用约定

### 2.1 请求

- JSON 请求体使用 `Content-Type: application/json`，上限 **1 MiB**。
- 请求体语法错误、类型不符、缺少 `Content-Type` 或超过上限，统一返回
  `400 bad_request`（不会返回 413）。
- `X-Request-Id` 可选，必须是 UUID；合法时原样使用，否则生成 UUID v7。该值会出现在响应头
  `X-Request-Id` 和错误体的 `request_id` 中。
- `Accept: application/json`（SSE 接口除外）。

### 2.2 响应

成功响应直接返回 JSON 对象，没有外层信封。分页列表统一为：

```json
{ "items": [], "total": 0 }
```

`total` 是忽略分页后的匹配总数。

所有 id 都是 UUID 字符串，所有时间戳都是 RFC 3339 UTC（例如
`2026-11-29T01:26:03.845623Z`）。

### 2.3 错误信封

任何非 2xx 响应都是：

```json
{
  "error": {
    "code": "validation_failed",
    "message": "Validation failed",
    "fields": { "title": "required" },
    "request_id": "01a224e8-..."
  }
}
```

`fields` 只在字段校验失败时出现，值为机器可读的字段错误码（`required`、`too_long`、
`invalid`、`unknown`、`not_nullable`、`not_allowed`、`duplicate`、`nested`、`self` 等）。
`request_id` 与服务端日志中的 `request_id` 一致，报障时请附上。

### 2.4 枚举

| 类别 | 取值 |
| --- | --- |
| 状态 key | `backlog`、`todo`、`in_progress`、`in_review`、`done`、`blocked`、`cancelled` |
| 状态类别 | `unstarted`、`started`、`done`、`closed`（`done`/`closed` 视为已完成） |
| 优先级 | `urgent`、`high`、`medium`、`low`、`none` |
| 运行状态 | `queued`、`running`、`succeeded`、`failed`、`cancelled` |
| 评论作者 | `user`、`agent`、`system` |
| 活动类型 | `created`、`updated`、`moved`、`archived` |

状态定义属于系统数据，可由 `GET /api/meta` 读取（key、名称、颜色、类别、顺序），
客户端不应硬编码颜色和名称。

## 3. 端点总览

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/api/health` | 健康检查（免鉴权） |
| GET | `/api/meta` | 租户、状态列、优先级 |
| GET | `/api/issues` | 任务列表与筛选 |
| POST | `/api/issues` | 创建任务 |
| GET | `/api/issues/{id}` | 任务详情（含已归档） |
| PATCH | `/api/issues/{id}` | 修改字段 |
| DELETE | `/api/issues/{id}` | 归档任务 |
| POST | `/api/issues/{id}/move` | 移动 / 改状态 |
| GET | `/api/issues/{id}/children` | 直接子任务 |
| POST | `/api/issues/batch` | 批量修改 / 归档 |
| GET | `/api/projects` | 项目列表 |
| GET | `/api/projects/{id}` | 项目详情 |
| POST | `/api/projects` | 创建项目 |
| PATCH | `/api/projects/{id}` | 修改项目 |
| DELETE | `/api/projects/{id}` | 删除空项目 |
| GET | `/api/labels` | 标签列表 |
| POST | `/api/labels` | 创建标签 |
| PATCH | `/api/labels/{id}` | 修改标签 |
| DELETE | `/api/labels/{id}` | 删除标签 |
| GET | `/api/issues/{id}/comments` | 评论列表 |
| POST | `/api/issues/{id}/comments` | 发表评论 / 回复 |
| PATCH | `/api/comments/{id}` | 修改评论 |
| DELETE | `/api/comments/{id}` | 删除评论 |
| GET | `/api/issues/{id}/activity` | 活动时间线 |
| GET | `/api/search` | 全文搜索 |
| GET | `/api/agents` | 智能体列表 |
| POST | `/api/agents` | 创建智能体 |
| PATCH | `/api/agents/{id}` | 修改智能体 |
| DELETE | `/api/agents/{id}` | 删除智能体 |
| POST | `/api/agents/{id}/probe` | 探测 CLI |
| POST | `/api/agents/{id}/test` | 最小连通性测试（产生费用） |
| POST | `/api/issues/{id}/run` | 触发运行（202） |
| POST | `/api/runs/{id}/follow-up` | 继续已有会话（202） |
| GET | `/api/runs` | 运行历史 |
| GET | `/api/runs/{id}` | 运行详情 |
| POST | `/api/runs/{id}/cancel` | 取消运行 |
| GET | `/api/runs/{id}/events` | 事件回放 |
| GET | `/api/events/stream` | SSE 实时事件流 |

## 4. 健康检查与元数据

### `GET /api/health`

免鉴权、免租户头。

```json
{ "status": "ok" }
```

### `GET /api/meta`

```json
{
  "tenant": { "id": "00000000-0000-0000-0000-000000000001", "name": "Local" },
  "statuses": [
    {
      "key": "backlog",
      "name": "待办池",
      "color": "#94a3b8",
      "category": "unstarted",
      "position": 1,
      "is_system": true
    }
  ],
  "priorities": ["urgent", "high", "medium", "low", "none"]
}
```

## 5. 任务（Issue）

### 5.1 任务对象

```json
{
  "id": "01a224e8-c345-71d6-92cf-01f15157713a",
  "tenant_id": "00000000-0000-0000-0000-000000000001",
  "number": 1,
  "title": "修复登录跳转",
  "description": "",
  "status": "todo",
  "priority": "high",
  "due_date": "2026-12-05",
  "position": 1024.0,
  "parent_id": null,
  "parent": null,
  "project_id": "default-00000000-0000-0000-0000-000000000001",
  "project": { "id": "default-...", "name": "默认项目", "color": "#64748b" },
  "subtask_progress": { "total": 0, "completed": 0 },
  "revision": 3,
  "labels": [{ "id": "...", "name": "bug", "color": "#ef4444" }],
  "archived_at": null,
  "created_at": "2026-11-29T01:26:03Z",
  "updated_at": "2026-11-29T01:26:04Z"
}
```

- `number`：租户内自增编号。
- `position`：列内排序值，由服务端维护。
- `parent`：嵌套时返回 `{id, number, title, archived_at}`。
- `project`：每张任务都属于一个项目，随任务返回 `{id, name, color}`。
- `subtask_progress`：只统计直接、未归档子任务。
- `revision`：每次写入递增，用于乐观并发。

### 5.2 列表 `GET /api/issues`

| 参数 | 类型 | 说明 |
| --- | --- | --- |
| `include_archived` | bool | 默认 `false` |
| `status` | 逗号分隔 | 命中任一状态即可 |
| `priority` | 逗号分隔 | 命中任一优先级即可 |
| `label_id` | 逗号分隔 UUID | 带任一标签即可 |
| `project_id` | 逗号分隔 | 属于任一所列项目即可 |
| `q` | string | 标题 + 描述的大小写不敏感子串，≤200 字符 |
| `sort` | enum | `board`（默认）、`number`、`title`、`status`、`priority`、`due_date`、`created_at`、`updated_at` |
| `order` | enum | `asc`（默认）、`desc` |
| `limit` | int | 默认 2000，上限 2000 |
| `offset` | int | 默认 0 |

不同参数之间是 AND，同一参数内多个值是 OR。未知状态返回
`422 {"fields":{"status":"unknown"}}`。

### 5.3 创建 `POST /api/issues`

```json
{
  "title": "必填，去空格后 1–200 字符",
  "description": "可选，≤20000 字符",
  "status": "可选，默认 backlog",
  "priority": "可选，默认 none",
  "due_date": "可选，YYYY-MM-DD 或 null",
  "label_ids": ["可选，标签 UUID"],
  "parent_id": "可选，父任务 UUID 或 null",
  "project_id": "可选，项目 ID；省略时归入默认项目"
}
```

成功返回 `201` 和任务对象。新任务插入目标列顶部。`label_ids` 中的未知标签、
`parent_id` 的未知/成环引用、`project_id` 的未知项目返回 `422`。

### 5.4 详情 `GET /api/issues/{id}`

返回任务对象，**包含已归档任务**。不存在或跨租户 → `404 not_found`。

### 5.5 修改 `PATCH /api/issues/{id}`

只修改出现的字段，省略表示不变。

| 字段 | 可空 | 说明 |
| --- | --- | --- |
| `title` | 否 | 1–200 字符 |
| `description` | 否 | ≤20000 字符 |
| `priority` | 否 | 枚举值 |
| `due_date` | 是 | `YYYY-MM-DD`；`null` 清空 |
| `label_ids` | 是 | 全量替换；`null` 或 `[]` 清空 |
| `parent_id` | 是 | `null` 变为顶层任务 |
| `project_id` | 否 | 项目 ID；`null` → `required`，未知项目 → `unknown` |
| `status` | — | **不接受**，出现即 `422 {"status":"not_allowed"}`，改状态请用 `/move` |
| `expected_revision` | — | 与当前值不符 → `409 revision_conflict` |

对非可空字段显式传 `null` → `422 ... not_nullable`。已归档任务不可修改（`404`）。
内容没有实际变化时不会递增 `revision`。

### 5.6 归档 `DELETE /api/issues/{id}`

归档并记录 `archived` 活动，返回归档后的任务对象。重复归档返回原对象（幂等）。
归档任务默认不出现在列表中，不能移动、修改或触发运行。

### 5.7 移动 / 改状态 `POST /api/issues/{id}/move`

请求体：

```json
{
  "status": "in_progress",
  "before_id": "<落点上方的卡片 id，或 null>",
  "after_id": "<落点下方的卡片 id，或 null>",
  "expected_revision": 3,
  "expected_status": "todo"
}
```

服务端根据相邻卡片计算 `position`，客户端不传位置。

- `before_id` 是移动后**紧邻上方**的卡片，`after_id` 是**紧邻下方**的卡片；两者必须在目标列中相邻。
- 目标列已排除被移动的卡片本身。
- 空列：两者都为 `null`。
- 移到列首：`before_id: null`，`after_id` 为原第一张卡。
- 移到列尾：`before_id` 为原最后一张卡，`after_id: null`。
- 锚点只存在于其他列、或两锚点不相邻 → `409 position_conflict`。
- 锚点 id 不存在 → `404 not_found`。
- 把自己作为锚点 → `422 {"before_id":"self"}`；两个锚点相同 → `422 duplicate`。
- 结果已经成立（重复提交）时是幂等的，不会递增 revision，也不会报冲突。

响应：

```json
{
  "issue": { "...": "移动后的任务", "status": "in_progress", "position": 1536.0 },
  "sibling_updates": [{ "id": "...", "position": 1024.0 }]
}
```

`sibling_updates` 只在列内位置需要重排时非空，客户端应同步这些卡片的位置。

### 5.8 子任务 `GET /api/issues/{id}/children`

返回直接、未归档的子任务，按看板顺序排列：`{items, total}`。
父任务本身可以是已归档状态。

### 5.9 批量 `POST /api/issues/batch`

```json
{
  "issue_ids": ["..."],
  "patch": {
    "status": "done",
    "priority": "low",
    "label_ids": ["..."],
    "archive": false
  }
}
```

- `issue_ids` 去重后最多 200 个。
- `archive: true` 不能与其他字段同时出现。
- 每个任务使用独立 savepoint，单项失败不影响其余项；整体仍返回 `200`。

```json
{
  "updated": 1,
  "unchanged": 0,
  "skipped": 1,
  "results": [
    { "issue_id": "...", "outcome": "updated", "issue": {} },
    { "issue_id": "...", "outcome": "skipped", "code": "not_found" }
  ]
}
```

`outcome` 为 `updated` / `unchanged` / `skipped`。`skipped` 的 `code` 可能是
`not_found`、`revision_conflict`、`position_conflict`、`<字段错误>_<字段名>`（如
`unknown_status`）、`internal` 或 `failed`。

### 5.10 项目 `GET/POST /api/projects`

每张任务都属于一个项目。项目用于区分、筛选和分组卡片；每个租户有且仅有一个
默认项目（`is_default: true`），未指定项目的卡片归入默认项目，默认项目不能删除。

项目对象：

```json
{
  "id": "default-00000000-0000-0000-0000-000000000001",
  "tenant_id": "00000000-0000-0000-0000-000000000001",
  "name": "默认项目",
  "color": "#64748b",
  "is_default": true,
  "created_at": "2026-12-09T00:00:00Z"
}
```

| 方法 | 路径 | 请求体 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/projects` | — | `{items, total}`，默认项目在前 |
| GET | `/api/projects/{id}` | — | 单个项目；不存在 → `404 not_found` |
| POST | `/api/projects` | `{name, color?}` | `201`；名称租户内唯一；省略颜色时从调色板分配；租户的第一个项目自动成为默认项目 |
| PATCH | `/api/projects/{id}` | `{name?, color?}` | 只改出现的字段；`null` → `not_nullable` |
| DELETE | `/api/projects/{id}` | — | 返回被删除的项目；默认项目 → `409 project_default`；仍有任务（含已归档）→ `409 project_in_use` |

约束：名称去空格后 1–60 字符；颜色必须是 `#RRGGBB`。

## 6. 标签（Label）

标签对象：

```json
{ "id": "...", "tenant_id": "...", "name": "bug", "color": "#ef4444", "created_at": "..." }
```

| 方法 | 路径 | 请求体 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/labels` | — | `{items, total}`，按名称排序 |
| POST | `/api/labels` | `{name, color}` | `201`；名称租户内唯一，重复 → `422 {"name":"duplicate"}` |
| PATCH | `/api/labels/{id}` | `{name?, color?}` | 只改出现的字段；`null` → `not_nullable` |
| DELETE | `/api/labels/{id}` | — | 返回被删除的标签，任务上的关联级联移除 |

约束：名称去空格后 1–40 字符；颜色必须是 `#RRGGBB`。

## 7. 评论（Comment）

评论对象：

```json
{
  "id": "...",
  "tenant_id": "...",
  "issue_id": "...",
  "parent_id": null,
  "author_type": "user",
  "author_name": null,
  "body": "已完成",
  "created_at": "...",
  "updated_at": "..."
}
```

| 方法 | 路径 | 请求体 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/issues/{id}/comments` | — | `{items, total}`，按创建时间升序 |
| POST | `/api/issues/{id}/comments` | `{body, parent_id?}` | `201`；正文 1–20000 字符 |
| PATCH | `/api/comments/{id}` | `{body}` | 替换正文；`null` → `not_nullable` |
| DELETE | `/api/comments/{id}` | — | 返回被删除的评论，其直接回复一并删除 |

通过 API 创建的评论记为 `author_type: "user"`、`author_name: null`。
`parent_id` 必须是同一任务下的一级评论：未知或属于其他任务 → `422 {"parent_id":"unknown"}`；
回复再回复 → `422 {"parent_id":"nested"}`（只允许一层）。

## 8. 活动（Activity）

### `GET /api/issues/{id}/activity`

```json
{
  "items": [
    {
      "id": "...",
      "tenant_id": "...",
      "issue_id": "...",
      "kind": "updated",
      "payload": {
        "changes": [{ "field": "priority", "from": "low", "to": "high" }]
      },
      "created_at": "..."
    }
  ],
  "total": 1
}
```

`payload` 随 `kind` 变化：

- `created`：`{"status": "...", "priority": "..."}`
- `updated`：`{"changes":[{"field":"title","from":"...","to":"..."}]}`；描述、标签等嘈杂字段省略 `from`/`to`
- `moved`：`{"from":"todo","to":"in_progress"}`
- `archived`：`{}`

## 9. 搜索

### `GET /api/search?q=<关键词>&limit=<1-100>`

- `q` 必填，缺失 → `422 {"q":"required"}`。
- 使用 SQLite FTS5，检索未归档任务的标题与描述，按相关度排序。
- `limit` 默认 20，最大 100。

```json
{
  "items": [
    {
      "issue": { "...": "完整任务对象" },
      "snippet": "修复 <mark>登录</mark> 跳转"
    }
  ]
}
```

`snippet` 已做 HTML 转义，仅用 `<mark>` 标记命中词；渲染时按 HTML 输出，不要再转义一次。

## 10. 智能体（Agent）

智能体对象：

```json
{
  "id": "...",
  "tenant_id": "...",
  "name": "Claude",
  "runtime": "claude-code",
  "model": null,
  "repo_path": "/absolute/git/worktree",
  "permission_mode": "acceptEdits",
  "max_turns": null,
  "timeout_secs": 1800,
  "concurrency": 1,
  "max_budget_usd": null,
  "cli_path": "/usr/local/bin/claude",
  "cli_available": true,
  "enabled": true,
  "created_at": "...",
  "updated_at": "..."
}
```

| 方法 | 路径 | 请求体 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/agents` | — | `{items, total}`，按名称排序 |
| POST | `/api/agents` | 见下 | `201` |
| PATCH | `/api/agents/{id}` | 同创建字段 | 省略不变；`null` 仅可用于 `model`、`max_turns`、`max_budget_usd`、`cli_path` |
| DELETE | `/api/agents/{id}` | — | 有活动运行 → `409 agent_has_active_runs`；有历史 → `409 agent_has_runs` |
| POST | `/api/agents/{id}/probe` | 无 | 解析并调用 CLI `--version`，写回 `cli_path` |
| POST | `/api/agents/{id}/test` | 无 | 发起一次最小模型调用，**会产生费用** |

`cli_available` 由服务端根据 `cli_path` 是否存在且可执行计算，不会启动进程；它为 `false`
时看板会禁用运行入口。服务启动后会在后台对所有 `enabled` 智能体执行一次 `probe`，
解析并保存 CLI 绝对路径，同时把版本写入日志。

创建字段：

```json
{
  "name": "必填，≤80 字符",
  "runtime": "claude-code（唯一取值）",
  "model": "可选，≤100 字符",
  "repo_path": "必填，必须是存在的 git 工作树",
  "permission_mode": "plan | acceptEdits（默认）| dontAsk",
  "max_turns": "可选，1–1000；null 表示不限制",
  "timeout_secs": "可选，1–86400，默认 1800",
  "concurrency": "可选，1–4，默认 1",
  "max_budget_usd": "可选，>0 且 ≤10000；null 表示不限制",
  "cli_path": "可选，不填则从 PATH 与常见安装位置解析",
  "enabled": "可选，默认 true"
}
```

探测结果：

```json
{ "installed": true, "path": "/usr/local/bin/claude", "version": "2.x", "error": null }
```

`installed` 只表示二进制在超时内回答了 `--version`，**不推断登录状态**。
`error` 可能为 `not_found`、`spawn_failed`、`exit_status`、`timeout`。

测试结果：

```json
{ "ok": true, "output": "...", "cost_usd": 0.004, "duration_ms": 2100, "error": null }
```

`error` 可能为 `cli_not_found`、`repo_unavailable`、`spawn_failed`、`timeout`、
`exit_status`、`invalid_output`。

## 11. 运行（Run）

运行对象：

```json
{
  "id": "...",
  "tenant_id": "...",
  "issue_id": "...",
  "parent_run_id": null,
  "agent_id": "...",
  "status": "queued",
  "queue_position": 1,
  "prompt": "触发时固化的任务快照",
  "previous_status": "todo",
  "issue_revision": 3,
  "session_id": null,
  "worktree_path": null,
  "branch": null,
  "exit_code": null,
  "error_code": null,
  "error_message": null,
  "cost_usd": null,
  "cancel_requested_at": null,
  "started_at": null,
  "ended_at": null,
  "created_at": "...",
  "updated_at": "..."
}
```

| 方法 | 路径 | 请求体 / 查询 | 说明 |
| --- | --- | --- | --- |
| POST | `/api/issues/{id}/run` | `{"agent_id":"..."}` | `202`，返回排队中的运行 |
| POST | `/api/runs/{id}/follow-up` | `{"message":"..."}` | `202`，在同一会话中排队一次续聊运行 |
| GET | `/api/runs` | `?issue_id=&status=queued,running` | `{items, total}`，最新在前 |
| GET | `/api/runs/{id}` | — | 单个运行 |
| POST | `/api/runs/{id}/cancel` | — | 终态运行原样返回；排队中立即取消，运行中请求取消 |
| GET | `/api/runs/{id}/events` | `?after_seq=<n>` | `{items, total}`，返回 `after_seq` 之后最新的 2000 条，按序号升序 |

`parent_run_id` 指向本次运行续接的父运行；普通运行为 `null`。续聊运行的
`agent_id`、`session_id`、`worktree_path`、`branch` 全部复制自父运行。

`queue_position` 只在 `status = queued` 时有值，是同一智能体 FIFO 队列中的 1-based 位置；
其他状态为 `null`。

触发前置条件（`409`）：

| `code` | 含义 |
| --- | --- |
| `issue_archived` | 任务已归档 |
| `agent_disabled` | 智能体被禁用 |
| `agent_cli_unavailable` | 智能体 CLI 不可用，需先在设置中探测 |
| `run_already_active` | 该任务已有排队/运行中的运行 |

同一任务同一时间最多一个活动运行。运行对任务状态的影响：

- 排队中的运行真正开始时，任务进入 `in_progress`。
- 成功 → 任务进入 `in_review`；失败 → 进入 `blocked`；取消 → 恢复 `previous_status`
  （若原本就是 `in_progress` 则保持不变）。
- 上述状态迁移只在任务仍处于 `in_progress` 且未归档时生效；否则保留当前状态，并写入一条说明评论。

### 续聊（Follow-up）

对已经结束（`succeeded` / `failed` / `cancelled`）的运行继续发送一条消息，会在同一个
Claude Code 会话和同一个 worktree 中排队一次新的运行：

```http
POST /api/runs/{id}/follow-up
Content-Type: application/json

{"message": "把测试补上，再跑一遍"}
```

成功返回 `202` 与排队中的运行对象。新运行：

- `parent_run_id` 指向被续聊的运行；
- `agent_id`、`session_id`、`worktree_path`、`branch` 继承父运行；
- `prompt` 是消息 trim 后的文本；
- `previous_status` 是发起续聊时任务的状态；
- 与普通运行共用同一队列、并发、取消、超时和启动恢复逻辑。

限制与错误：

| 场景 | 状态码 | `code` |
| --- | --- | --- |
| 请求体不是合法 JSON、缺少 `Content-Type` 或超过 1 MiB | 400 | `bad_request` |
| 合法 JSON，但 `message` 缺失、空白或超过 20,000 字符 | 422 | `validation_failed`（`fields.message` 为 `required` / `too_long`） |
| 父运行不存在或属于其他租户 | 404 | `not_found` |
| 父运行仍在 `queued` / `running` | 409 | `parent_run_not_terminal` |
| 父运行缺少 `session_id` / `worktree_path` / `branch` | 409 | `parent_run_missing_session` |
| 任务已归档 | 409 | `issue_archived` |
| 任务已有排队或运行中的运行 | 409 | `run_already_active` |
| 智能体停用 | 409 | `agent_disabled` |
| CLI 不可用 | 409 | `agent_cli_unavailable` |

运行期失败记录在运行对象的 `error_code` 里，不是 HTTP 错误：

- `resume_unavailable`：父 worktree 无法按记录的 branch 在原路径恢复（目录被占用、
  branch 已删除、智能体的仓库路径已变更等），任务进入 `blocked`。
- `resume_mismatch`：CLI 回报的 session id 与父会话不一致；运行失败，且不会把新 id
  写回该运行，避免后续续聊悄悄接到另一条会话。

worktree 已被清理时，会按记录的 `branch` 在原路径重新创建；branch 也不存在时不覆盖
任何目录，运行直接失败。同一任务同一时间仍只允许一个排队/运行中的运行。

状态语义不变：续聊成功 → `in_review`，失败 → `blocked`，取消 → 恢复
`previous_status`。对 `done` 卡片续聊成功后同样回到 `in_review`（等于退回待验收），
取消则回到 `done`。

```sh
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "X-Tenant-ID: $TENANT" \
  -H 'Content-Type: application/json' \
  "$BASE/api/runs/$RUN_ID/follow-up" \
  -d '{"message":"把测试补上，再跑一遍"}'
```

运行事件记录：

```json
{
  "run_id": "...",
  "seq": 1,
  "kind": "assistant",
  "payload": {},
  "created_at": "..."
}
```

`kind` 取值：`init`、`assistant`、`tool_result`、`delta`、`result`、`stderr`、`raw`、`warning`。
`payload` 已脱敏。事件数量达到上限后，低价值事件会被丢弃并产生 `warning` 事件；
`result` 与 `warning` 不会被丢弃。

回放窗口：`GET /api/runs/{id}/events` 只返回 `after_seq` 之后**最新 2000 条**事件
（一次运行最多保留 50,000 条）。长运行应从上次的 `seq` 继续轮询，不能指望一次拿到全部历史。

服务退出：应用或独立服务器关闭时，仍在运行中的运行会被标记为 `failed`，
`error_code` 为 `interrupted`；对应任务若仍在 `in_progress` 且未归档则变为 `blocked`，
否则保留当前状态并写入一条说明评论。

## 12. 服务端事件流（SSE）

### `GET /api/events/stream`

请求头：

```http
Authorization: Bearer <api-token>
X-Tenant-ID: <tenant-uuid>
Accept: text/event-stream
```

连接后先发送一个 `snapshot`，随后推送本租户的实时事件；空闲时每 15 秒发送一次心跳注释。

```text
event: snapshot
data: {"issues": [任务对象], "runs": [queued/running 运行对象]}

event: issue.updated
data: {"issue": 任务对象}

event: comment.updated
data: {"issue_id":"...","comment": 评论对象}

event: run.updated
data: {"run": 运行对象}

event: run.log
data: {"run_id":"...","seq":7,"kind":"assistant","payload":{},"created_at":"..."}

event: board.changed
data: {"revision":12}

event: resync
data: {"skipped":12}
```

- `issue.updated` 在任务创建、编辑、移动、批量更新和归档后发送；`comment.updated` 在评论新建、
  编辑、删除后发送。
- `board.changed` 表示另一个进程写入了共享数据库（桌面应用与独立 `server` 同时运行），
  `revision` 单调递增；客户端应重新拉取看板状态。
- `resync` 表示客户端消费过慢、已有事件被丢弃，应重新拉取状态后继续读取。
- 浏览器的 `EventSource` 无法附加 Bearer 头，前端通过 `fetch` 读取并自行解析 SSE 帧；
  其他本地 agent 同理，使用 `fetch`/curl 而不是 `EventSource`。

## 13. 错误码汇总

| HTTP | `code` | 含义 |
| --- | --- | --- |
| 400 | `bad_request` | JSON/查询参数格式错误，或租户头不是 UUID |
| 400 | `tenant_required` | 缺少 `X-Tenant-ID` |
| 401 | `unauthorized` | 缺少或错误的 Bearer token |
| 404 | `not_found` | 资源不存在（含跨租户，无法区分） |
| 404 | `tenant_not_found` | 租户不存在 |
| 409 | `revision_conflict` | 乐观并发校验失败 |
| 409 | `position_conflict` | 移动锚点过期或不相邻 |
| 409 | `issue_archived`、`agent_disabled`、`agent_cli_unavailable`、`run_already_active` | 运行前置条件不满足 |
| 409 | `parent_run_not_terminal`、`parent_run_missing_session` | 续聊的父运行尚未结束或没有可续接的会话 |
| 409 | `agent_has_active_runs`、`agent_has_runs` | 智能体仍被运行引用 |
| 422 | `validation_failed` | 字段校验失败，见 `fields` |
| 500 | `internal` | 未预期错误，请附 `request_id` |

## 14. 调用示例

```sh
BASE=http://127.0.0.1:17820
TOKEN=$(cat api-token)
TENANT=00000000-0000-0000-0000-000000000001

curl -s "$BASE/api/health"

curl -s -H "Authorization: Bearer $TOKEN" -H "X-Tenant-ID: $TENANT" \
  "$BASE/api/issues?status=todo&priority=urgent&sort=due_date"

curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "X-Tenant-ID: $TENANT" \
  -H 'Content-Type: application/json' \
  "$BASE/api/issues" \
  -d '{"title":"修复登录跳转","description":"复现步骤……","status":"todo","priority":"high"}'

# 把任务移到 in_progress 列首：after_id 取该列当前第一张卡；空列时两者都为 null
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "X-Tenant-ID: $TENANT" \
  -H 'Content-Type: application/json' \
  "$BASE/api/issues/$ID/move" \
  -d '{"status":"in_progress","before_id":null,"after_id":"<该列第一张卡的 id>"}'

curl -s -X DELETE -H "Authorization: Bearer $TOKEN" -H "X-Tenant-ID: $TENANT" \
  "$BASE/api/issues/$ID"
```

## 15. 与本地 agent 集成

- agent 只能通过 skill 的 `tb` CLI 访问看板；本文的 curl 示例用于人工调试，
  不要作为 agent 的调用方式。
- 桌面应用把 token 保存在应用数据目录的 `api-token`；`tb` 会读取它并与端口配对。
- 独立服务器会在数据库旁写 `api-token`；`tb` 同样会自动发现。
- 项目内提供了配套 skill：`skills/lighthouse-task-board/`（`SKILL.md` 为操作规则与卡片工作流，
  `reference.md` 为字段级参考，`contract.md` 为命令契约，`tb` 是自动解析
  地址与凭据的 Rust 客户端，源码在 `crates/tb`）。用法示例：

  ```sh
  tb GET "issues?status=todo"
  tb POST issues '{"title":"..."}'
  ```

## 16. 数据同步（本地，v1）

同步默认关闭。下列接口读写本机配置、状态与冲突；`test`、`bootstrap`、
`restore`、`run` 会通过设备密钥访问同步服务器。设计见 `docs/sync.md` §8。

| 方法 | 路径 | 作用 |
| --- | --- | --- |
| GET | `/api/sync/settings` | 读取配置；密钥只返回 12 字符掩码 `key_prefix` |
| PUT | `/api/sync/settings` | 保存 `enabled` / `server_url` / `device_name` / `key` / `force` |
| DELETE | `/api/sync/settings?force=true` | 停止同步并删除本机密钥与配置文件；同步表保留 |
| GET | `/api/sync/status` | 状态、outbox/dirty/冲突数量、游标、号码余额、SSE 连接 |
| GET | `/api/sync/conflicts` | 最近 100 条本地冲突 |
| POST | `/api/sync/conflicts/{id}/dismiss` | 删除一条冲突记录 |
| POST | `/api/sync/test` | 用当前或临时 URL/密钥调用 `GET /api/sync/info` |
| POST | `/api/sync/bootstrap` | 把本机数据流式上传到空服务器（NDJSON） |
| POST | `/api/sync/restore` | 下载快照并重建本机看板 |
| POST | `/api/sync/run` | 立即执行一轮捕获→推送→拉取→确认 |

`PUT /api/sync/settings` 请求体（全部可选，缺省保持原值）：

```json
{
  "enabled": true,
  "server_url": "https://sync.example.com",
  "device_name": "工作笔记本",
  "key": "lstb_...",
  "force": false
}
```

- 修改非空 `server_url` 时必须同时提供 `key`，否则返回 422 且
  `error.fields.server_url = "key_required"`。
- 启用时若地址或密钥缺失，返回 422 且 `error.fields.enabled = "not_configured"`。
- 切换 `server_url` 或更换为不同设备 id 的密钥会重置游标并清空 outbox；
  outbox 非空且 `force` 不为 `true` 时返回 409 `sync_outbox_not_empty`，
  设置不会保存。
- `DELETE /api/sync/settings` 同样在 outbox 非空时要求 `?force=true`；它不删除
  同步表与 outbox，重新接入同一设备可继续消费。
- `key` 只在写入时接受；任何响应都不会回传完整密钥。
- 配置文件为 `<data_dir>/sync.json` 与 `<data_dir>/sync-key`（0600）。

`GET /api/sync/status` 返回：

```json
{
  "state": "idle",
  "enabled": true,
  "lease_owner": true,
  "sse_connected": true,
  "device_id": "01932f7c-0000-7000-8000-000000000001",
  "pending_outbox": 3,
  "pending_dirty": 0,
  "conflicts": 0,
  "cursor": 0,
  "number_balance": 100,
  "last_capture_at": "2026-12-11T00:00:00Z",
  "last_sync_at": "2026-12-11T00:00:05Z",
  "last_error": null
}
```

`state` 取值：`disabled`、`connecting`、`idle`、`syncing`、`offline`、
`auth_failed`、`reset_required`、`needs_bootstrap`、`needs_restore`、
`config_error`。`sse_connected` 表示 `/api/sync/events` 是否已连接；断开时
worker 回退到 3 秒轮询，推送不受影响。

`POST /api/sync/run` 返回：

```json
{"status":"idle","captured":1,"pushed":1,"pulled":2,"applied":2,"message":null}
```

`status` 是这一轮结束时的状态值。未启用时返回 `{"status":"disabled",...}`；
服务器不可达时返回 `offline`，outbox 保留并指数退避。`bootstrap` 返回
`{"status":"bootstrapped",...}`，`restore` 返回 `{"status":"restored",...}`；
`test` 返回 `{"status":"ok", ...}` 和一行工作区/设备/协议摘要。

`POST /api/sync/test` 请求体可临时覆盖保存的凭据（不会写回配置文件）：

```json
{"server_url": "https://sync.example.com", "key": "lstb_..."}
```

错误映射：未启用/无租约/工作区已有数据/历史已清理/outbox 非空 → 409
（`sync_disabled`、`sync_not_owner`、`workspace_initialized`、`reset_required`、
`sync_outbox_not_empty` 等）；密钥被拒 → 409 `sync_auth_failed`；服务器不可达
或返回异常 → 502 `sync_unavailable`。`restore` 对空工作区返回 409
`workspace_empty`。
