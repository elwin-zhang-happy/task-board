---
name: lighthouse-task-board
description: 读改本地 Lighthouse Task Board 上的任务：通过 `scripts/tb` 客户端调用本地 HTTP API（列表、搜索、建卡、改字段、换列、标签、子任务、评论、活动、agent 运行、SSE），以及受约束的卡片工作流（建卡描述必须包含背景、目标、实现步骤、基线和验收清单；开工移入进行中 in_progress，只做测试/验收移入待验收 in_review，验收全部通过移入已完成 done；用评论记录证据；禁止归档）。Use when the user asks about their board, backlog or tasks, wants an issue filed/updated/moved, wants a run triggered or inspected, or asks an agent to work a lighthouse-task-board card. Do not archive or delete cards on your own initiative.
---

# Lighthouse Task Board

Lighthouse Task Board 是本地优先的 kanban 桌面应用（Tauri 2 + Axum + SQLite）。看板的
业务能力由本机回环 HTTP 服务提供；agent 统一通过本 skill 的 `scripts/tb` 客户端调用，
不碰 GUI，也不直接发 HTTP。

本 skill 提供两层能力，共用一个客户端 `scripts/tb`（单文件 Python 3，只用标准库）：

| 层 | 用途 | 命令 |
| --- | --- | --- |
| 通用 API | 任意接口调用，字段级控制 | `python3 scripts/tb GET/POST/PATCH/DELETE <path>`、`python3 scripts/tb stream` |
| 卡片工作流 | 建卡、读卡、换列、评论；带验收与归档约束 | `python3 scripts/tb add/show/ls/find/move/start/test/done/comment` |

卡片引用 `<card>` 支持三种写法：UUID、`#12`、`12`（卡片编号）。

下文 `scripts/tb` 路径相对于本 skill 目录。从仓库根目录执行时用
`skills/lighthouse-task-board/scripts/tb`；`.claude/skills` 和 `.agents/skills` 都是指向
`skills/` 的符号链接，几种路径等价。装到全局 skill 目录时用其绝对路径。

## 调用方式（强制）

所有看板操作**只通过 `scripts/tb` 脚本执行**。不要用 `curl`、`fetch`、`requests`、
`urllib` 或任何其他 HTTP 客户端直接请求 API，也不要自己拼接 URL 和请求头。脚本统一
处理地址探测、token、租户头、超时、输出上限，以及归档和建卡验收约束；绕过脚本会同时
绕过这些约束。

下文命令统一写成 `python3 scripts/tb ...`（`scripts/tb` 的路径按上一段替换）。如果本机
没有可用的 `python3`，换成能运行 Python 3 的解释器，但入口始终是同一个脚本；不要改成
裸命令 `tb`，PATH 上通常没有它。

## 连接与配置

`scripts/tb` 按顺序解析连接信息：

| 项 | 环境变量 | 默认 |
| --- | --- | --- |
| 地址 | `LIGHTHOUSE_TASK_BOARD_API_URL`，其次 `LIGHTHOUSE_TASK_BOARD_PORT` | 探测 `127.0.0.1:17820–17839` |
| token | `LIGHTHOUSE_TASK_BOARD_API_TOKEN`，其次 `LIGHTHOUSE_TASK_BOARD_TOKEN_FILE`，其次向上查找 `api-token`（到 work tree 根） | — |
| 租户 | `LIGHTHOUSE_TASK_BOARD_TENANT_ID` | `00000000-0000-0000-0000-000000000001` |
| 单请求超时 | 固定 `20s` | `20s` |
| 硬超时 | `LIGHTHOUSE_TASK_BOARD_TIMEOUT` | `60s`（1–600）；`stream` 不设 |
| 输出上限 | `LIGHTHOUSE_TASK_BOARD_MAX_OUTPUT_BYTES` | `1 MiB` |
| 审计日志 | `LIGHTHOUSE_TASK_BOARD_AUDIT_LOG` | 关闭 |
| 远程地址 | `LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE` | 禁止；只允许回环 |
| 任意读路径 | `LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH` | 禁止；只读 cwd/skill/TMPDIR |
| 归档 issue | `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE` | 禁止；归档由人手动完成 |

每个请求两个头：

```http
Authorization: Bearer <api-token>
X-Tenant-ID: <tenant-uuid>
```

只接受回环地址（`127.0.0.1` / `localhost` / `::1`），并拒绝 HTTP 重定向，
避免 token 离开本机。读 token 时不要把它打印出来；`config` 子命令只显示前 4 位。

### 启动可被 agent 访问的服务

桌面应用的 token 在进程内生成、只交给 WebView，外部 agent 读不到。要用**独立服务器**：
它把 token 写到数据库同目录的 `api-token`（默认仓库根目录），`scripts/tb` 会自动读到。

```sh
# 仓库根目录执行；默认端口 17820，默认数据库 ./lighthouse-task-board.db
cargo run -p lighthouse-task-board-backend --bin server -- --port 17820

# 或使用已构建的二进制
./target/debug/server --port 17820
```

独立服务器可以和桌面应用打开同一个数据库（WAL 模式），但两者事件总线独立，
桌面窗口需要刷新才能看到 agent 的改动。

### 先自检

```sh
python3 scripts/tb doctor     # 地址、租户、打码 token、health、状态列
python3 scripts/tb config     # 只显示解析结果
python3 scripts/tb health     # {"status":"ok"}，免凭据
```

`token: (缺失)` 时先解决上面的服务问题。

## 通用 API 调用

```sh
python3 scripts/tb GET    <path> [body]
python3 scripts/tb POST   <path> [body]
python3 scripts/tb PATCH  <path> [body]
python3 scripts/tb DELETE <path> [body]
python3 scripts/tb stream
```

- `<path>` 可写 `/api/issues` 或简写 `issues`。
- `[body]` 是 JSON 字符串、`@文件` 或 `-`（stdin）；**原样转发**，不会重新序列化，
  所以要传合法 JSON。
- 响应原文打印到 stdout；HTTP >= 400 打印错误信封并按退出码 `1` 退出。
- `DELETE /api/issues/{id}` 是归档，默认拒绝；只有人明确要求时设
  `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1`。删除标签/评论/agent 不受此限制。
- `python3 scripts/tb stream` 跟随 `/api/events/stream`（SSE），不设硬超时、不受输出上限约束。

```sh
python3 scripts/tb GET  "issues?status=todo&priority=urgent"
python3 scripts/tb GET  "issues?status=backlog,todo&sort=priority&order=desc"
python3 scripts/tb GET  "search?q=redirect&limit=10"
python3 scripts/tb POST issues '{"title":"Fix login redirect","priority":"high"}'
python3 scripts/tb PATCH "issues/$ID" '{"priority":"high","due_date":"2026-12-05"}'
python3 scripts/tb POST "issues/$ID/comments" '{"body":"Done in commit abc123"}'
python3 scripts/tb GET  "issues/$ID/children"
python3 scripts/tb GET  "issues/$ID/activity"
```

### 容易踩的规则

1. **状态只能通过 move 改。** `PATCH /api/issues/{id}` 出现 `status` 字段就拒绝
   （`422 {"status":"not_allowed"}`）。用 `python3 scripts/tb move <card> <status>`；
   需要控制锚点时用 `python3 scripts/tb POST "issues/{id}/move" '...'`。
2. **`/move` 的锚点是相邻卡片，不是被移动的卡片。** `before_id` 是移动后紧邻
   **上方**的卡片，`after_id` 是紧邻**下方**的卡片；两者必须在目标列中相邻。
   空列两个都 `null`；列首 `before_id: null` + 原第一张卡；列尾原最后一张卡 +
   `after_id: null`。锚点不相邻/不在目标列 → `409 position_conflict`；
   未知锚点 → `404 not_found`。
3. **过期写入被拒绝。** `PATCH` 和 `/move` 接受 `expected_revision`
   （不一致 → `409 revision_conflict`）；`/move` 还接受 `expected_status`。
   不传则 last-write-wins。
4. **显式 `null` 清空，省略表示不变。** 可空字段：`due_date`、`label_ids`
   （`null` 或 `[]` 清空）、`parent_id`（`null` 变顶层）。非可空字段传 `null` →
   `422 not_nullable`。
5. **归档不是删除，且 agent 不主动归档。** `DELETE /api/issues/{id}` 只设置
   `archived_at`；已归档卡片默认隐藏（`include_archived=true` 可见），不能移动或运行。
6. **列表筛选：同一 key 内 OR，不同 key 之间 AND。** `status`、`priority`、
   `label_id` 都是逗号分隔。`limit` 默认/上限 2000；列表的 `q` 是标题+描述子串，
   `GET /api/search` 是 FTS5（带 `<mark>` 高亮）。
7. **Batch** 一次最多 200 个 id，单事务、每项独立 savepoint，返回逐项 outcome
   （`updated` / `unchanged` / `skipped` + `code`）。
8. **评论只嵌套一层。** `parent_id` 必须指向同卡片的一级评论，再嵌套 → `422 nested`。
9. **子任务是带 `parent_id` 的普通 issue。** 进度是派生的，不单独存储。

### 错误信封

所有非 2xx 响应格式一致：

```json
{"error":{"code":"validation_failed","message":"Validation failed","fields":{"title":"required"},"request_id":"01a2..."}}
```

| HTTP | `code` | 含义 |
| --- | --- | --- |
| 400 | `bad_request`, `tenant_required`, `tenant_not_found` | JSON/查询语法错；缺租户头或租户未知 |
| 401 | `unauthorized` | token 缺失或错误 |
| 404 | `not_found` | id 不存在，或属于其他租户 |
| 409 | `revision_conflict`, `position_conflict` | 版本过期 / 锚点不合法——重读后重试 |
| 409 | `agent_disabled`, `agent_cli_unavailable`, `run_already_active`, `issue_archived` | run 前置条件不满足 |
| 422 | `validation_failed` | `fields` 是字段名到错误码的映射 |
| 500 | `internal` | 报障时附上 `request_id` |

`request_id` 与服务端日志一致。

### Agent 运行（可选，会产生费用）

运行会让已配置的 CLI agent 在隔离的 git worktree 里处理一张 issue。触发前需要
已配置的 agent。

```sh
python3 scripts/tb GET  agents
python3 scripts/tb POST "issues/$ID/run" '{"agent_id":"<agent-id>"}'   # 202
python3 scripts/tb GET  "runs?issue_id=$ID"
python3 scripts/tb GET  "runs/$RUN_ID/events?after_seq=0"
python3 scripts/tb POST "runs/$RUN_ID/cancel"
```

实时更新用 `python3 scripts/tb stream`（事件：`snapshot`、`run.log`、`run.updated`、
`issue.updated`、`resync`）。浏览器 `EventSource` 不能带 bearer token，所以 agent
只能用 `python3 scripts/tb stream`；不要自己用 `fetch`/curl 直连 API。

## 卡片工作流

### 建卡规范（强制）

一个卡片 = 一个可独立验收的功能。描述必须固定包含五个小节：
**背景、目标、实现步骤、基线、验收标准**，而不是一句话标题。`add` / `edit` 子命令
会检查这五个小节标题和至少一个 `- [ ]` 验收条目，缺失就拒绝创建或修改
（`--allow-missing-acceptance` 只在用户明确要求时使用）。

模板（`template` 子命令可直接打印）：

```markdown
## 背景
（为什么要做；现状和问题）

## 目标
（完成后用户/系统能做什么；范围与不做什么）

## 实现步骤
1. （按顺序写要做的事：改哪个模块、文件或接口）
2. （迁移、开关、回滚点）

## 基线
（改动前的现状：当前行为、版本、数据规模或指标）

## 验收标准
- [ ] （可观察行为 1：给定…当…则…）
- [ ] （正常路径）
- [ ] （失败/边界路径）
- [ ] （数据或权限约束）

## 验证方式
（具体命令、测试文件或手动步骤；期望结果）
```

各小节要求：

- **背景**：为什么做；现状是什么、问题在哪。与基线区分：背景讲动机，基线讲现状数据。
- **目标**：完成后用户/系统能做什么；写清范围，也写清这次不做什么。
- **实现步骤**：按顺序列出改动点（模块/文件/接口），以及迁移、开关、回滚点。
- **基线**：改动前可核对的当前行为、版本、数据规模或指标，用来判断改动是否真的生效。
- **验收标准**：见下面的验收条目要求。

验收条目要求：

- 每条都**可观察、可判定**，不要写“代码质量好”“功能正常”这类无法验证的话。
- 覆盖正常路径、失败路径、边界条件；涉及数据时写清约束。
- 把用户需求里提到的所有验收点都写进去，不要只挑一条。
- 描述上限 20,000 字符；标题 1–200 字符。

```sh
python3 scripts/tb add \
  --title "登录失败后保留原页面并提示错误" \
  --desc-file - \
  --priority high \
  --status todo <<'EOF'
## 背景
现在登录失败会整页刷新，用户输入丢失。

## 目标
失败时停留当前页，显示服务端错误信息；成功仍跳转首页。

## 实现步骤
1. `src/views/Login.vue` 提交逻辑改为捕获 4xx，不再整页刷新。
2. 失败计数保存到组件本地状态，不做持久化。

## 基线
现在失败必定整页刷新，URL 变回 `/`，输入框清空。

## 验收标准
- [ ] 输入错误密码提交后，页面不刷新，URL 不变
- [ ] 邮箱和密码输入框保留用户已填内容
- [ ] 错误提示显示服务端返回的 message
- [ ] 连续失败 3 次后按钮禁用 30 秒

## 验证方式
npm run build && npm run test；手动用错误密码登录两次。
EOF
```

`--status` 默认 `todo`（待开始）；先放待办池用 `--status backlog`。
`--label` 可重复，接受标签名或 UUID。`--parent` 建子任务。
已有同标题未归档卡片时默认拒绝创建并提示已有编号（best-effort 去重）；
确需重复时加 `--allow-duplicate`。

### 读卡

```sh
python3 scripts/tb show 12                 # 标题、状态、标签、完整描述
python3 scripts/tb show 12 --comments      # 连同评论（实现记录、讨论）
python3 scripts/tb show 12 --json          # 原始 JSON
python3 scripts/tb ls                      # 全部未归档，按看板顺序
python3 scripts/tb ls in_progress          # 只看进行中
python3 scripts/tb find "登录"             # 子串搜索标题+描述（中文可靠）
python3 scripts/tb find login --fts        # FTS5 全文检索（英文更好）
```

**动卡之前先 `show`。** 不要凭标题猜需求；验收标准和评论里常有实现约束。
需要历史时读活动：`python3 scripts/tb GET issues/12/activity`。

### 状态流转

用户说的“执行中”对应 `in_progress`（进行中），“测试中”对应 `in_review`（待验收）。

| 列 key | 列名 | agent 何时用 |
| --- | --- | --- |
| `backlog` | 待办池 | 还没排期 |
| `todo` | 待开始 | 已排期，等待开工（`add` 默认） |
| `in_progress` | 进行中 | 开始实现（`start`） |
| `in_review` | 待验收 | 只跑测试/等待验收（`test`） |
| `done` | 已完成 | 验收全部通过（`done`） |
| `blocked` | 阻塞 | 被外部问题卡住（`block`） |
| `cancelled` | 已取消 | 取消 |

```sh
python3 scripts/tb start 12
python3 scripts/tb test 12
python3 scripts/tb done 12
python3 scripts/tb move 12 blocked
```

状态只能通过这些移动命令改；`edit` 不接受状态。`move` 内部用 `POST /api/issues/batch`
单卡改状态，卡片会落到**目标列列首**，不需要计算锚点。只有需要精确排序时才用
`python3 scripts/tb POST "issues/{id}/move" '...'`（仍然通过脚本）。

### 评论与收尾

```sh
python3 scripts/tb comment 12 "已实现，commit abc123；npm run test 全绿"
python3 scripts/tb comment 12 --file notes.md
```

评论不幂等：每次调用新增一条。重试前先 `show 12 --comments` 检查。

移到 `done` 之前：

1. 逐条核对验收标准，全部满足；
2. 评论里写清验证证据（命令、测试结果、commit、截图路径）；
3. 再执行 `python3 scripts/tb done <card>`。

只跑了测试、没有完成实现时，移到 `in_review` 并评论测试结果，不要移到 `done`。

## 硬规则

1. **只通过脚本调用。** 所有读写都必须执行 `python3 scripts/tb`；不要用 curl、fetch、
   `requests`、`urllib` 或其他 HTTP 客户端直接请求 API，也不要自己拼 URL 和请求头。
2. **禁止归档。** 不要调用 `DELETE /api/issues/{id}`，不要在 batch 里传
   `archive: true`；脚本会默认拒绝这些操作。归档由人手动完成。
3. **建卡必须带完整描述。** 描述里必须有背景、目标、实现步骤、基线和验收清单，
   缺任何一节都不要创建；缺内容就先问清楚。
4. **先读后动。** 修改或移动前先 `show`；不要覆盖别人的描述、评论和标签。
5. **状态只走移动接口。** 不要用 PATCH 改状态，服务端会拒绝。
6. **一卡一功能。** 多个不相关的功能拆成多张卡；需要拆分时用 `--parent` 建子任务。
7. **不删除任何东西。** 不要删评论、标签或卡片；需要撤销就评论说明。
8. **只在被要求时改优先级/标题。** 不要把卡片改成与需求无关的内容。

## 调用契约与安全边界

- 单请求 20s、整体硬超时 60s（`LIGHTHOUSE_TASK_BOARD_TIMEOUT`，`stream` 除外）；输出上限 1 MiB。
- 只连回环地址，拒绝 HTTP 重定向，token 不会发给远端或跟随跳转。
- `@file`、`--desc-file`、`--file` 只允许读当前目录、skill 目录、`TMPDIR`、`/tmp`。
- 脚本不调用 shell，不派生子进程，不写临时文件，不驻留；执行完即退出。
- 可选的 `LIGHTHOUSE_TASK_BOARD_AUDIT_LOG` 为每次 HTTP 调用追加一行 JSON（不含 token 和正文）。

完整命令输入/输出、退出码、超时、权限与幂等语义见 [contract.md](contract.md)。
逐接口字段见 [reference.md](reference.md)；全部接口的权威定义见仓库
`docs/http-api.md`。
