# Task Board 卡片接口速查

只列卡片工作流用得到的接口。完整定义见仓库 `docs/http-api.md`；后端在
`crates/backend`，桌面应用与独立服务器共用同一套 Router。

## 连接与鉴权

- 地址：`http://127.0.0.1:<port>`。桌面应用从 `17820` 起找第一个空闲端口；
  独立服务器默认 `17820`。
- 除 `GET /api/health` 外，每个请求都要带：

```http
Authorization: Bearer <api-token>
X-Tenant-ID: 00000000-0000-0000-0000-000000000001
Accept: application/json
```

- 写请求加 `Content-Type: application/json`，请求体上限 1 MiB。
- `X-Request-Id` 可选，必须是 UUID；会出现在响应头和错误体里。
- 所有 id 是 UUID 字符串；时间戳是 RFC 3339 UTC；成功响应没有外层信封。

## 重要接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/api/health` | 健康检查，免鉴权 |
| GET | `/api/meta` | 状态列 key/中文名/颜色/顺序、优先级 |
| GET | `/api/issues` | 列表与筛选 |
| POST | `/api/issues` | **创建卡片** |
| GET | `/api/issues/{id}` | **读取一张卡片**（含已归档） |
| PATCH | `/api/issues/{id}` | 改标题/描述/优先级/到期/标签/父任务 |
| POST | `/api/issues/{id}/move` | 精确换列与排序（需要锚点） |
| POST | `/api/issues/batch` | **单卡换列的简便方式**（`tbcard move` 用它） |
| GET | `/api/issues/{id}/children` | 直接子任务 |
| GET | `/api/issues/{id}/comments` | 评论列表 |
| POST | `/api/issues/{id}/comments` | **记录实现/测试结果** |
| GET | `/api/issues/{id}/activity` | 变更历史 |
| GET | `/api/search` | 全文搜索 |
| DELETE | `/api/issues/{id}` | 归档——**agent 禁止调用** |

## 状态

| key | 列名 | 类别 | agent 何时用 |
| --- | --- | --- | --- |
| `backlog` | 待办池 | unstarted | 还没排期 |
| `todo` | 待开始 | unstarted | 已排期，等待开工（建卡默认） |
| `in_progress` | 进行中 | started | 开始实现（用户说的“执行中”） |
| `in_review` | 待验收 | started | 只跑测试/等待验收（用户说的“测试中”） |
| `done` | 已完成 | done | 验收全部通过 |
| `blocked` | 阻塞 | started | 被外部问题卡住 |
| `cancelled` | 已取消 | closed | 取消 |

`GET /api/meta` 返回的 `statuses` 是权威顺序和名称；不要硬编码颜色。

## 卡片对象

```json
{
  "id": "01a224e8-c345-71d6-92cf-01f15157713a",
  "tenant_id": "00000000-0000-0000-0000-000000000001",
  "number": 12,
  "title": "登录失败后保留原页面并提示错误",
  "description": "## 背景\n...\n## 验收标准\n- [ ] ...",
  "status": "todo",
  "priority": "high",
  "due_date": null,
  "position": 1024.0,
  "parent_id": null,
  "parent": null,
  "subtask_progress": {"total": 0, "completed": 0},
  "revision": 3,
  "labels": [{"id": "...", "name": "bug", "color": "#ef4444"}],
  "archived_at": null,
  "created_at": "2026-11-29T01:26:03Z",
  "updated_at": "2026-11-29T01:26:04Z"
}
```

- `number`：租户内自增编号，可以当人类友好引用。
- `position`：列内排序，服务端维护。
- `revision`：每次写入递增，用于乐观并发。
- `subtask_progress`：只统计直接、未归档子任务。

## 创建 `POST /api/issues`

```json
{
  "title": "必填，去空格后 1–200 字符",
  "description": "完整验收，≤20000 字符",
  "status": "可选，默认 backlog；tbcard 默认 todo",
  "priority": "可选，默认 none",
  "due_date": "可选，YYYY-MM-DD 或 null",
  "label_ids": ["可选，标签 UUID"],
  "parent_id": "可选，父任务 UUID 或 null"
}
```

成功返回 `201` 和卡片对象。未知标签或父任务 → `422`。

> 注意：`tbcard add` 要求 `description` 同时包含「验收标准」标题和
> `- [ ]` 条目，否则本地拒绝，不发送请求。

## 读取

### `GET /api/issues/{id}`

返回卡片对象，**包含已归档卡片**。不存在或跨租户 → `404 not_found`。

### `GET /api/issues`

| 参数 | 类型 | 说明 |
| --- | --- | --- |
| `status` | 逗号分隔 | 命中任一状态，如 `status=todo,in_progress` |
| `priority` | 逗号分隔 | 命中任一优先级 |
| `label_id` | 逗号分隔 UUID | 带任一标签 |
| `q` | string | 标题+描述的大小写不敏感子串，≤200 字符 |
| `include_archived` | bool | 默认 `false` |
| `sort` | enum | `board`（默认）、`number`、`title`、`status`、`priority`、`due_date`、`created_at`、`updated_at` |
| `order` | enum | `asc`（默认）/`desc` |
| `limit` / `offset` | int | 默认 2000 / 0，上限 2000 |

返回 `{"items": [卡片], "total": n}`。不同参数 AND，同一参数内 OR。

## 修改 `PATCH /api/issues/{id}`

只改出现的字段：

| 字段 | 可空 | 说明 |
| --- | --- | --- |
| `title` | 否 | 1–200 字符 |
| `description` | 否 | ≤20000 字符 |
| `priority` | 否 | `urgent/high/medium/low/none` |
| `due_date` | 是 | `YYYY-MM-DD`；`null` 清空 |
| `label_ids` | 是 | 全量替换；`null`/`[]` 清空 |
| `parent_id` | 是 | `null` 变顶层 |
| `status` | — | **禁止**，出现即 `422 {"status":"not_allowed"}` |
| `expected_revision` | — | 与当前不符 → `409 revision_conflict` |

对非可空字段显式传 `null` → `422 not_nullable`。已归档卡片不可修改。

## 换列

### 简便方式：`POST /api/issues/batch`

`tbcard start/test/done/move` 都走这个接口：

```json
{
  "issue_ids": ["<card-id>"],
  "patch": {"status": "in_progress"}
}
```

- 单卡改状态不需要锚点，卡片会移到**目标列列首**。
- 每个卡片独立 savepoint，单项失败不影响其他项。
- 返回：

```json
{
  "updated": 1, "unchanged": 0, "skipped": 0,
  "results": [
    {"issue_id": "...", "outcome": "updated", "issue": {"...": "..."}}
  ]
}
```

`outcome` 为 `updated`/`unchanged`/`skipped`；`skipped` 时看 `code`
（`not_found`、`unknown_status` 等）。

> `patch.archive: true` 是批量归档，**agent 禁止使用**。

### 精确排序：`POST /api/issues/{id}/move`

只有必须指定列内位置时才用。请求体：

```json
{
  "status": "in_progress",
  "before_id": "<落点上方紧邻的卡片 id，或 null>",
  "after_id": "<落点下方紧邻的卡片 id，或 null>",
  "expected_revision": 3,
  "expected_status": "todo"
}
```

锚点规则：

- `before_id` 是移动后紧邻**上方**的卡片，`after_id` 是紧邻**下方**的卡片。
- 两个锚点必须在目标列中相邻，且不能是被移动的卡片本身。
- 空列：两个都 `null`。
- 列首：`before_id: null`，`after_id` 为原第一张卡。
- 列尾：`before_id` 为原最后一张卡，`after_id: null`。

错误：锚点不相邻或不在目标列 → `409 position_conflict`；锚点 id 不存在 →
`404 not_found`；把自己当锚点 → `422 self`；两个锚点相同 → `422 duplicate`。
重复提交且结果已成立是幂等的。

返回 `{"issue": {...}, "sibling_updates": [...]}`；`sibling_updates` 非空时表示
列内位置被重排，需要同步这些卡片的位置。

## 评论

| 方法 | 路径 | 请求体 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/issues/{id}/comments` | — | `{items, total}`，最早在前 |
| POST | `/api/issues/{id}/comments` | `{body, parent_id?}` | `201`；正文 1–20000 字符 |

通过 API 创建的评论记为 `author_type: "user"`。`parent_id` 只能指向同一卡片的
一级评论，回复再回复 → `422 nested`。

## 活动

`GET /api/issues/{id}/activity` 返回 `{items, total}`。`payload` 随 `kind`：

- `created`：`{"status": "...", "priority": "..."}`
- `updated`：`{"changes": [{"field": "...", "from": "...", "to": "..."}]}`
- `moved`：`{"from": "...", "to": "..."}`
- `archived`：`{}`

## 搜索

有两条路径，用途不同：

- **子串搜索**（推荐，中文可靠）：`GET /api/issues?q=<关键词>&limit=<n>`，
  对标题+描述做大小写不敏感的子串匹配。`tbcard find` 默认用它。
- **FTS5 全文检索**：`GET /api/search?q=<关键词>&limit=<1-100>`。
  FTS5 默认分词器会把一整段连续中文当成一个 token，所以中文关键词经常搜不到；
  英文关键词和需要相关性排序时用它（`tbcard find --fts`）。

```json
{
  "items": [
    {"issue": {"...": "..."}, "snippet": "Fix <mark>login</mark> redirect"}
  ]
}
```

`q` 必填；FTS5 检索未归档卡片的标题和描述；`limit` 默认 20，上限 100。
`snippet` 已 HTML 转义，只保留 `<mark>`。

## 错误信封

```json
{
  "error": {
    "code": "validation_failed",
    "message": "Validation failed",
    "fields": {"title": "required"},
    "request_id": "01a224e8-..."
  }
}
```

| HTTP | 常见 code | 含义 |
| --- | --- | --- |
| 400 | `bad_request`/`tenant_required` | JSON/查询语法错；缺租户头 |
| 401 | `unauthorized` | token 缺失或错误 |
| 404 | `not_found` | 卡片不存在、已归档或跨租户 |
| 409 | `revision_conflict` | 版本过期，重新读取再试 |
| 409 | `position_conflict` | 锚点不相邻/不在目标列 |
| 422 | `validation_failed` | 看 `fields` 里的字段错误码 |
| 500 | `internal` | 报障时附上 `request_id` |

## 禁止：归档

`DELETE /api/issues/{id}` 只是设置 `archived_at`。归档由人手动完成：

- agent 不要调用 `DELETE`；`tbcard raw` 只有 GET，写操作没有归档入口；
- 不要用 `POST /api/issues/batch` 的 `archive: true`；
- 已归档卡片不能移动、修改或触发运行。
