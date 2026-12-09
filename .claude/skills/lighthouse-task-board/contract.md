# tb 调用契约

本文件是 agent 与看板客户端之间的契约：`SKILL.md` 说“做什么”，本文件说
“输入输出、失败语义、资源与权限边界”。客户端只有一个入口：Rust CLI `tb`
（源码在 `crates/tb`）。桌面应用把 `tb` 作为 sidecar 打包，启动时安装到用户目录：
Windows 复制到 `%APPDATA%\com.lighthouse.taskboard\bin` 并加入用户 PATH；macOS/Linux
复制到应用数据目录的 `bin/`，并链接到 `~/.local/bin/tb`（macOS 在可写时也链接
`/usr/local/bin/tb`、`/opt/homebrew/bin/tb`）。业务规则全部实现在 `tb` 里。

agent 不直接请求 HTTP。不要用 curl、fetch 或任何 HTTP 客户端直接请求 API；
`reference.md` 和 `docs/http-api.md` 里的 HTTP 字段与示例用于阅读和排障，不是
agent 的调用方式。

## 分层

| 层 | 职责 | 本实现 |
| --- | --- | --- |
| 技能 | 能力描述、参数与返回、错误语义 | `SKILL.md`、本文件、`reference.md` |
| 脚本 | 一次性执行，执行完退出；业务约束的唯一实现 | `crates/tb` → `tb`（Rust，无运行时依赖） |
| HTTP 服务 | 常驻、共享状态、并发与持久化 | `crates/backend`（Axum + SQLite） |

本 skill 不提供 MCP 适配层：能力只通过 `tb` 暴露，调用方式由 `SKILL.md` 说明。
这样不向 agent 上下文注入工具定义，任何能跑 shell 的客户端都能直接使用。如果某个
客户端确实需要 MCP，应把它当作客户端侧的薄包装（转发到 `tb`），不要复制业务规则；
不要在仓库里恢复 MCP server。

`tb` 每次调用启动一个短命进程：不驻留、不缓存业务状态、不派生子进程、不写临时文件。

## 命令契约

以下命令都指 `tb <子命令>`。没有安装桌面应用时，从仓库根目录用
`cargo run -q -p lighthouse-task-board-tb -- <子命令>`，参数完全相同；也可以用
`cargo install --path crates/tb` 安装到 `~/.cargo/bin`。

### 通用调用

| 命令 | 输入 | 成功输出 | 副作用 | 幂等 |
| --- | --- | --- | --- | --- |
| `health` | 环境变量 | `/api/health` 的 JSON | 无 | 是 |
| `config` | 环境变量 | 地址、租户、打码 token | 无 | 是 |
| `stream` | 环境变量 | SSE 文本流 | 长连接，不设硬超时 | — |
| `GET <path>` | 路径 | 服务端响应原文 | 无 | 是 |
| `POST <path> [body]` | 路径、JSON | 服务端响应原文 | 取决于接口 | 取决于接口 |
| `PATCH <path> [body]` | 路径、JSON | 服务端响应原文 | 取决于接口 | 取决于接口 |
| `DELETE <path>` | 路径 | 服务端响应原文 | 删除/归档；归档 issue 需显式放行 | 取决于接口 |

`<path>` 可写 `/api/issues` 或简写 `issues`。`[body]` 是 JSON 字符串、`@文件`
或 `-`（stdin），原样转发，不做重新序列化。

需要让 agent 继续某张卡已有会话时，用通用调用 `POST runs/<id>/follow-up`
（body `{"message":"..."}`）；它和触发运行一样只是排队，同一张卡同一时间只允许
一个活动运行，不能向正在运行的会话插话。`tb` 没有专用子命令。

### 卡片工作流

| 命令 | 输入 | 成功输出 | 副作用 | 幂等 |
| --- | --- | --- | --- | --- |
| `doctor` | 环境变量 | 地址/租户/token 打码/健康/状态列 | 无 | 是 |
| `template` | 无 | 卡片描述模板 | 无 | 是 |
| `ls [status]` | 状态、`--project`、`--all`、`--limit` | 卡片行 | 无 | 是 |
| `show <card>` | 卡片引用、`--comments`、`--json` | 完整描述/评论 | 无 | 是 |
| `add` | 标题、描述、状态、优先级、标签、父卡、项目 | 编号、UUID、状态 | 创建卡片 | 精确同标题默认拒绝（best-effort） |
| `move <card> <status>` | 卡片引用、状态 | 新状态 | 改状态，落到目标列列首 | 是（同列返回 `unchanged`） |
| `start/test/done/block` | 卡片引用 | 新状态 | 同上 | 是 |
| `comment <card>` | 卡片引用、正文或文件 | 评论 id、正文 | 追加评论 | **否**，每次调用新增一条 |
| `edit <card>` | 标题/描述/优先级 | revision | 改字段 | 同值不递增 revision |
| `find <query>` | 关键词、`--fts`、`--limit`、`--full` | 卡片行/片段；`--full` 为完整内容 | 无 | 是 |

`<card>` 接受 UUID、`#12`、`12`（编号），或标题片段。标题片段按大小写、空格、
标点不敏感的子串匹配（含全角/半角归一）；子串无命中时再按词序无关匹配。唯一匹配
（或唯一最高分的前缀匹配）自动解析；多张命中在 stderr 列出候选（编号、状态、标题）
并以退出码 `2` 结束；无命中退出 `1`。标题匹配只作用于标题，描述搜索用 `find`。

解析编号或标题时，脚本会取 `GET /api/issues`（含完整描述；标题片段在 `q` 无
命中时再全量扫描一次），因此 `show` / `edit` 可以直接复用该结果，不再额外请求
单卡详情；`show --comments` 仍需一次评论请求。

所有 `--json` 输出直接透传服务端 JSON（字段见 `reference.md`），不额外包信封；
文本输出是人类可读摘要，受 1 MiB 上限约束，并固定以 UTF-8 写出。换行符统一为
`\n`（Windows 上也是如此）。

## 退出码

| 码 | 含义 |
| --- | --- |
| `0` | 成功（包括输出被截断） |
| `1` | HTTP 非 2xx，或业务拒绝（如同标题重复、移动被跳过） |
| `2` | 用法/配置错误：缺 token、未知状态、标题片段歧义、路径越界、描述不合规、权限拒绝 |
| `3` | 连不上 API 服务 |
| `4` | 硬超时 |

## 本地错误语义

| 场景 | 行为 |
| --- | --- |
| 缺 API token | 退出 2，提示桌面应用/独立服务器的 `api-token` 位置和 token 来源 |
| `LIGHTHOUSE_TASK_BOARD_API_URL` 不是回环 `http://` | 退出 2（CLI 未启用 TLS，https 也会被拒绝）；除非 `LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE=1` 放行非回环主机 |
| 读文件越界 | 退出 2，除非 `LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH=1` |
| 描述缺必需小节（背景/目标/实现步骤/基线/验收标准）或 `- [ ]` 条目 | 退出 2，打印模板，除非 `--allow-missing-acceptance` |
| 标题片段匹配多张卡片 | 退出 2，列出候选编号、状态和标题；用编号或更完整片段重试 |
| 标题片段无匹配 | 退出 1，提示用 `find` 搜索标题和描述 |
| 同标题未归档卡片已存在 | 退出 1，提示已有编号，除非 `--allow-duplicate` |
| `DELETE /api/issues/{id}` | 退出 2，除非 `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1`（人类归档用） |
| body 含 `archive: true` 或非空 `archived_at` | 退出 2，除非 `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1` |
| 输出超过上限 | 退出 0，末尾打印截断提示 |
| 执行超过硬超时 | 退出 4 |

HTTP 错误码（401/404/409/422/500）见 `reference.md`；错误体里的
`request_id` 与服务端日志一致。

## 超时与资源

- 单次 HTTP 请求：`20s`。
- 端口探测：健康检查 `0.5s`、鉴权探测 `1s`，端口范围 `17820–17839`；找到能通过
  `/api/meta` 的「端口 + token」组合即停止。
- 整体硬超时：`60s`，由守护线程 watchdog + `process::exit(4)` 实现，可用
  `LIGHTHOUSE_TASK_BOARD_TIMEOUT` 调到 `1–600s`。阻塞在 stdin/FIFO 或网络读上也能终止。
  `stream` 是长连接，不安装硬超时。
- 输出上限：默认 `1 MiB`，可用 `LIGHTHOUSE_TASK_BOARD_MAX_OUTPUT_BYTES`
  调到 `1 KiB–64 MiB`；超出部分截断并提示，截断点不会切开 UTF-8 字符。
  `stream` 不受此上限约束。
- 没有子进程，所以不需要进程组 kill / `PR_SET_PDEATHSIG` / cgroup。
  如果纳入平台执行器，执行器层应另外补进程组清理、CPU/内存配额、并发配额
  和临时目录配额。
- 脚本不写临时文件；除 `stream` 外不建立长连接，每次调用一个进程，结束即退出。

## 网络与权限

- **只允许回环 `http://`**：`127.0.0.1`、`localhost`、`::1`。token 不应该发给
  远端。CLI 未编译 TLS，`https://` 会被拒绝；确需远程时显式设
  `LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE=1`（仍需与已放行的客户端配合）。
- **拒绝重定向**：HTTP 3xx 不会跟随，避免 token 被转发到别的主机。
- **读路径限制**：`@file`、`--desc-file`、`--file` 只能读当前目录、可执行文件所在
  目录、`TMPDIR`/`TEMP`/`TMP` 或系统临时目录下的文件；符号链接按解析后的真实路径
  判断。确需其他路径时显式设 `LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH=1`。
- **归档由人手动完成**：`DELETE /api/issues/{id}`、batch 的 `archive: true`、写
  非空 `archived_at` 默认都拒绝；只有人明确要求并使用
  `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1` 时才放行。删除标签/评论/agent 不受此限制。
- **不调用 shell**：CLI 不执行外部命令，只发起固定的 HTTP 请求，不存在命令拼接面。
- token 只在请求头里出现；`doctor` / `config` 只显示前 4 位。
- **命令行沙箱**：部分客户端会阻止 Bash/命令工具连本机回环端口。此时在客户端
  放行回环（Claude Code：`sandbox.network.allowLocalBinding: true`），否则 `tb`
  无法访问看板。这是 CLI 方案唯一的运行前提。

## 幂等与并发

- `move` / `start` / `test` / `done` / `block` 幂等：目标状态已成立时服务端
  返回 `unchanged`，不递增 revision。
- `add` 的去重是 best-effort：创建前按标题查一次未归档卡片，精确同标题则拒绝。
  数据库没有唯一标题约束，两个 agent 同时建卡仍可能各建一张；需要强约束时
  由人合并或归档。
- `comment` 不幂等：每次调用追加一条，重试会产生重复评论。重试前先
  `show --comments` 检查。
- `edit` 自动带 `expected_revision`：先读当前 revision 再 PATCH；期间被其他
  agent 改过则返回 `409 revision_conflict`，不会静默覆盖。
- 通用 `POST` / `PATCH` 是最底层调用，不做自动重试；需要乐观并发时自己传
  `expected_revision`。
- 并发由 HTTP 服务处理（SQLite WAL、`busy_timeout`）；脚本不做跨进程锁。

## 审计

- 服务端每个请求都有 `request_id`，写入服务端日志；错误体也会返回。
- 可选 `LIGHTHOUSE_TASK_BOARD_AUDIT_LOG=<path>`：脚本为每次 HTTP 调用追加一行 JSON
  （`ts`、`method`、`path`、`status`），不记录 token 和请求/响应正文。
- 脚本自身的 stdout/stderr 由调用方（agent 或执行器）收集。

## 不在本 skill 范围

- **MCP 适配层**：不提供。客户端需要时自行包装 `tb`，不要在本仓库恢复 MCP server，
  也不要为了接入去改 HTTP 接口。
- **通用脚本执行器**：本 skill 不执行任意命令，只调用固定的 HTTP 接口。
- **长驻与缓存**：CLI 不驻留业务状态；需要缓存或连接复用时放到 HTTP 服务层。
