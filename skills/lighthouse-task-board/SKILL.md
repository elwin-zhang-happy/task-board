---
name: lighthouse-task-board
description: 读改本地 Lighthouse Task Board 上的任务：通过 Rust CLI 客户端 `tb`（源码在仓库 `crates/tb`）调用本地 HTTP API（show/ls/find/add/move/comment/edit，以及通用 GET/POST/PATCH/DELETE）。取卡一条命令到位；建卡描述必须包含背景、目标、实现步骤、基线和验收清单；开工移入 in_progress，只做测试/验收移入 in_review，验收全部通过移入 done；用评论记录证据；禁止归档。Use when the user asks about their board, backlog or tasks, wants an issue filed/updated/moved, wants a run triggered or inspected, or asks an agent to work a lighthouse-task-board card. Do not archive or delete cards on your own initiative.
---

# Lighthouse Task Board

Lighthouse Task Board 是本地优先的 kanban 桌面应用（Tauri 2 + Axum + SQLite）。
看板数据由本机回环 HTTP 服务提供；agent 只通过 `tb` CLI 操作，不碰 GUI，也不自己
拼 HTTP 请求。

## 调用方式

`tb` 是 Rust 原生 CLI（源码在仓库 `crates/tb`），没有 Python/Node 运行时依赖。
桌面应用把 `tb` 作为 sidecar 打进安装包，并在启动时安装到用户目录：

- **Windows**：`%APPDATA%\com.lighthouse.taskboard\bin\tb.exe`，并把该目录加入
  用户 PATH；新开终端后直接 `tb`。
- **macOS**：`~/Library/Application Support/com.lighthouse.taskboard/bin/tb`，并在
  `~/.local/bin/tb` 建链接（`/usr/local/bin`、`/opt/homebrew/bin` 可写时也会链接）。
- **Linux**：`${XDG_DATA_HOME:-$HOME/.local/share}/com.lighthouse.taskboard/bin/tb`，
  同样链接到 `~/.local/bin/tb`。

安装应用并启动一次后，先直接调用：

```sh
tb show 12 --comments
```

如果当前 shell 找不到 `tb`，重开终端，或用绝对路径；路径含空格时要加引号：

```sh
# macOS
"$HOME/Library/Application Support/com.lighthouse.taskboard/bin/tb" show 12
# Linux
"${XDG_DATA_HOME:-$HOME/.local/share}/com.lighthouse.taskboard/bin/tb" show 12
```

Windows PowerShell 在 PATH 刷新前可以这样调用：

```powershell
& "$env:APPDATA\com.lighthouse.taskboard\bin\tb.exe" show 12
```

开发环境没有安装桌面应用时，从仓库根目录运行：

```sh
cargo run -q -p lighthouse-task-board-tb -- show 12 --comments
```

也可以 `cargo install --path crates/tb` 装到 `~/.cargo/bin`。下文示例都写 `tb`，
按上面的回退方式替换。

**只走 `tb`。** 不要用 curl、fetch、requests、urllib 或其他 HTTP 客户端直连 API：
CLI 统一处理地址、token、租户、超时、输出上限和归档/建卡约束。输出为 UTF-8，
用退出码判断结果（0 成功，1 HTTP/业务拒绝，2 用法/配置，3 连不上，4 超时）；
需要结构化数据时加 `--json`。

**不依赖 MCP。** 本 skill 的能力只通过 CLI 暴露；如果客户端里还注册着旧的
`lighthouse-task-board` MCP server，先移除，避免工具定义重复注入上下文。

**沙箱提醒。** 部分客户端（如 Claude Code 的 Bash sandbox）默认禁止命令连回环端口，
`tb` 会报 `Operation not permitted` 或退出 3。在客户端设置里允许本机回环连接
（Claude Code：`sandbox.network.allowLocalBinding: true`），或让调用运行在不受
沙箱限制的环境里。

### 命令速查

| 命令 | 用途 |
| --- | --- |
| `tb show <card> [--comments] [--json]` | 取一张卡；加 `--comments` 同时取评论 |
| `tb ls [status] [--limit N] [--all] [--project P]` | 按看板顺序列卡 |
| `tb find <query> [--limit N] [--fts] [--full]` | 搜标题+描述 |
| `tb add --title ... --desc-file -` | 建卡（五节描述 + 验收清单） |
| `tb move <card> <status>` | 移到状态列列首 |
| `tb start/test/done/block <card>` | 状态快捷方式 |
| `tb comment <card> [正文] [--file -]` | 追加评论 |
| `tb edit <card> ...` | 改标题/描述/优先级 |
| `tb GET/POST/PATCH/DELETE <path> [body]` | 任意接口（标签/子任务/活动/run） |
| `tb doctor` | 连接与 token 自检 |

## 取卡

直接 `show`，一步完成。`card` 接受 UUID、`#12`、`12` 或**标题片段**（不区分
大小写、空格和标点）。唯一匹配直接返回；多张匹配会列出候选编号，用编号重试。
**不要先 `ls`/`find`/`doctor`，也不要凭标题猜需求。**

```sh
tb show 12 --comments
```

需要活动、子任务或运行记录时用通用调用：

```sh
tb GET issues/12/activity
tb GET issues/12/children
tb GET "runs?issue_id=12"
```

修改或移动前先 `show`；验收标准和评论里常有实现约束。

## 建卡规范（强制）

一个卡片 = 一个可独立验收的功能。描述必须包含以下小节，`add` / `edit` 会检查并
拒绝不合格的描述（`--allow-missing-acceptance` 仅在用户明确要求时使用）：

- **背景**：为什么做；现状和问题（动机）。
- **目标**：完成后用户/系统能做什么；范围与不做什么。
- **实现步骤**：按顺序写改动点（模块/文件/接口），以及迁移、开关、回滚点。
- **基线**：改动前可核对的现状、版本、数据规模或指标。
- **验收标准**：至少一条 `- [ ]`；每条可观察、可判定（不要“质量好/功能正常”），
  覆盖正常、失败、边界和数据约束；用户需求里的验收点都写进去。
- **验证方式**（建议）：命令、测试文件或手动步骤与期望结果。

完整模板见 `templates/card.md` 或运行 `tb template`。标题 1–200 字符，描述上限
20,000 字符。

```sh
tb add --title "登录失败后保留原页面" --desc-file - <<'EOF'
## 背景
现在登录失败会整页刷新，用户输入丢失。

## 目标
失败时停留当前页并显示服务端错误；成功仍跳转首页。

## 实现步骤
1. `src/views/Login.vue` 捕获 4xx，不再整页刷新。

## 基线
现在失败必定整页刷新，输入框清空。

## 验收标准
- [ ] 错误密码提交后页面不刷新，URL 不变
- [ ] 输入框保留用户已填内容
EOF
```

不支持 heredoc 的 shell（如 PowerShell）先把描述写入文件，再用
`--desc-file <文件路径>`。`--status` 默认 `todo`（待开始），排期前用 `backlog`；
`--label` 可重复，接受标签名或 UUID；`--parent` 建子任务；`--project` 接受项目名或
ID，省略时归入默认项目。每张卡片都属于一个项目；不确定归属时先 `tb GET projects`
或直接省略。已有同标题未归档卡片时默认拒绝（best-effort 去重），确需重复加
`--allow-duplicate`。

## 状态流转

| 列 key | 列名 | agent 何时用 |
| --- | --- | --- |
| `backlog` | 待办池 | 还没排期 |
| `todo` | 待开始 | 已排期，等待开工（`add` 默认） |
| `in_progress` | 进行中 | 开始实现 |
| `in_review` | 待验收 | 只跑测试/等待验收 |
| `done` | 已完成 | 验收全部通过 |
| `blocked` | 阻塞 | 被外部问题卡住 |
| `cancelled` | 已取消 | 取消 |

用户说的“执行中”对应 `in_progress`，“测试中”对应 `in_review`。状态只能通过
移动修改（`tb move`；`start`/`test`/`done`/`block` 是快捷方式），卡片落到目标列
列首；需要精确排序时才用 `tb POST issues/{id}/move`，锚点是相邻卡片。

## 评论与收尾

```sh
tb comment 12 "已实现，commit abc123；测试全绿"
```

评论不幂等，每次调用新增一条；重试前先 `show --comments` 检查。移到 `done` 之前：

1. 逐条核对验收标准，全部满足；
2. 评论写清验证证据（命令、测试结果、commit、截图路径）；
3. 再 `tb move <card> done`。

只跑了测试、没有完成实现时移到 `in_review` 并评论结果。

## Agent 运行（可选，会产生费用）

```sh
tb GET agents
tb POST "issues/12/run" '{"agent_id":"<agent-id>"}'   # 202
tb GET "runs?issue_id=12"
tb GET "runs/<run-id>/events?after_seq=0"
```

实时更新用 `tb stream`（SSE）。运行会让已配置的 CLI agent 在隔离 worktree 里处理
卡片。

需要让 agent 继续某张卡上一次运行已有会话时，用 `tb POST runs/<id>/follow-up`
（body `{"message":"..."}`）；不要用 curl 直连 HTTP。它只能接在已结束的运行后面，
不能向正在运行的会话插话。

## 硬规则

1. **只通过 `tb` 调用。** 不要直连 HTTP，也不要自己拼 URL 和请求头。
2. **禁止归档/删除。** 不要调用 `DELETE /api/issues/{id}`，不要在 batch 里
   `archive: true`；归档由人手动完成。
3. **建卡必须带完整描述。** 五节 + 验收清单缺一不可；缺内容先问清楚。
4. **先读后动。** 修改或移动前先 `show`；不要覆盖别人的描述、评论和标签。
5. **状态只走移动接口。** PATCH 传 status 会被拒绝。
6. **一卡一功能。** 不相关的功能拆卡；拆分用 `parent` 建子任务。
7. **不删除任何东西。** 撤销用评论说明。
8. **只在被要求时改优先级/标题。**

## 连接与排障

- 服务：桌面应用内嵌，或独立运行
  `cargo run -p lighthouse-task-board-backend --bin server -- --port 17820`。
- token 顺序：`LIGHTHOUSE_TASK_BOARD_API_TOKEN` → `LIGHTHOUSE_TASK_BOARD_TOKEN_FILE`
  → 工作目录向上的 `api-token` → 桌面应用数据目录的 `api-token`
  （macOS：`~/Library/Application Support/com.lighthouse.taskboard/api-token`）。
- `tb` 在 `17820–17839` 探测服务，并用候选 token 逐个鉴权，自动选中能进的服务；
  多个看板进程并存时不会把 token 发给错误端口。
- 取卡失败先跑 `tb doctor`，它会显示地址、打码 token、health 和状态列。
- `tb: command not found`：先确认桌面应用已经启动过一次；仍找不到就用上面的绝对
  路径，或从仓库根目录运行 `cargo run -q -p lighthouse-task-board-tb -- ...`。
- `tb` 输出固定为 UTF-8；如果仍看到乱码，检查调用方是否按 UTF-8 解码。

完整命令契约见 [contract.md](contract.md)；逐接口字段见 [reference.md](reference.md)；
权威 API 文档见仓库 `docs/http-api.md`。
