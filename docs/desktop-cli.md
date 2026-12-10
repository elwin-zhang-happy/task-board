# 桌面外壳、CLI 与技能接入

本文覆盖 `src-tauri/`（Tauri 2 宿主）、`crates/tb`（agent CLI）与
`skills/lighthouse-task-board/`（技能契约）。业务后端见 [backend.md](backend.md)，
整体进程模型见 [architecture.md](architecture.md)。文档导航见 [README.md](README.md)。

## 1. 桌面外壳的职责

`src-tauri` 只做宿主，不承载业务规则：

- 窗口、托盘、单实例、登录自启；
- 启动/停止本地 HTTP 服务（`tauri-plugin-httpd` 托管 backend Router）；
- 生成/复用 API token，通过 `api_config` 命令交给 WebView；
- 安装随包的 `tb` sidecar 并加入 PATH；
- 按平台做 WebView 挂起、进程退出与数据迁移。

业务路由全部来自 `crates/backend`；桌面与独立服务器共用同一套 Router。

## 2. 启动序列

```text
main.rs（release 下 windows_subsystem="windows"）
  └─ run()
       ├─ 注册 single-instance / httpd 插件 / api_config 命令
       ├─ setup:
       │    ├─ init_logging(<app_data>/logs)
       │    ├─ migrate_legacy_data（从旧 identifier com.taskboard.app 复制）
       │    ├─ cli_install::install（安装 sidecar）
       │    ├─ AppConfig(sqlite://<app_data>/lighthouse-task-board.db?mode=rwc,
       │    │            127.0.0.1:17820)
       │    ├─ 托管 StartupState（watch: Starting/Ready/Failed）
       │    ├─ 异步 start_api:
       │    │    ├─ ApiToken::load_or_create(<app_data>/api-token)
       │    │    ├─ AppState::initialize_with_token（迁移、恢复、探测、GC）
       │    │    ├─ 托管 Arc<RunService>
       │    │    ├─ httpd::start(app, router) → 17820–17839 首个可用端口
       │    │    └─ StartupState = Ready { base_url, token, tenant_id }
       │    ├─ tray::setup
       │    └─ --background ? 不显示窗口（macOS Accessory） : show_main_window
       └─ 窗口/RunEvent 处理
```

`api_config` 命令等待 `StartupState` 变为 `Ready`，返回：

```json
{ "base_url": "http://127.0.0.1:17820", "token": "...", "tenant_id": "00000000-0000-0000-0000-000000000001" }
```

失败时把错误字符串作为 IPC 错误返回。前端 `api/config.ts` 每页只取一次。

## 3. 窗口、托盘与退出

- 主窗口 `800×600`，初始 `visible:false`，由 `show_main_window` 显示；CSP
  允许 `ipc:`、`http://ipc.localhost` 与 `http://127.0.0.1:*`。
- 关闭窗口：若托盘存在，`prevent_close` 后隐藏，进程、API 与运行队列继续工作。
- 最小化时 WebView2（Windows）在隐藏 15 秒后 `TrySuspend`，恢复时 `Resume`；
  这样托盘常驻时几乎不占 CPU。
- 托盘菜单：打开看板、运行中 N、排队中 N、登录时启动（勾选）、退出。计数每
  3 秒读取进程内 `RunService`；macOS 标题显示 `●N` / `◷N`，空闲只显示图标。
- 左键弹出菜单，双击打开看板；macOS 点击 Dock 图标（`Reopen`）恢复窗口。
- `ExitRequested`：先 `shutdown_runs()`（最多等 6 秒）把在跑运行标记为
  `failed(interrupted)` 并终止进程组，再停止 HTTP 服务，最后退出。
- 单实例：第二次启动只聚焦已有窗口；带 `--background` 的重复启动不抢焦点。

## 4. 后台模式与登录自启

`--background`：

- 不显示主窗口；macOS 把激活策略设为 `Accessory`（不占 Dock）；
- 从托盘打开看板后恢复 `Regular` 并显示窗口；
- 登录自启始终带 `--background`。

平台登记：

| 平台 | 位置 | 内容 |
| --- | --- | --- |
| macOS | `~/Library/LaunchAgents/com.lighthouse.taskboard.plist` | `ProgramArguments = [exe, --background]`，`RunAtLoad` |
| Linux | `~/.config/autostart/lighthouse-task-board.desktop` | `Exec="<exe>" --background` |
| Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 值 `LighthouseTaskBoard` | `"<exe>" --background`（`reg.exe add/delete`） |

「登录时启动」只登记下次登录的启动项，不会立刻另起实例，也不影响当前进程。
这是常驻桌面进程，不是系统守护进程；崩溃后不会自动拉起。

## 5. HTTP 宿主

- 插件 label 为 `"api"`；`START_PORT = 17820`，依次尝试 `17820..17840`
  （即 17820–17839），第一个 `listen` 成功即使用。
- 插件固定绑定 `127.0.0.1`，用 `axum::serve` 托管 Router，关闭时通过
  CancellationToken 优雅停止；`stop_service` 忽略 `ServiceNotFound`。
- CORS 白名单包含 `tauri://localhost`、`http://tauri.localhost`、
  `https://tauri.localhost`、`http://localhost:1420`。
- 桌面 token 保存在 `<app_data>/api-token`：启动时加载，缺失时生成并写入；独立
  服务器复用数据库同目录的 `api-token`。当服务器指向桌面应用的同一数据目录（同一
  数据库文件）时，两者共享该 token；否则各自使用自己的 token 文件。

## 6. `tb` sidecar 的安装

`cli_install::install` 在每次桌面启动时执行：

1. 从可执行文件同目录找 `tb`/`tb.exe`；开发构建回退扫描
   `src-tauri/binaries/tb-*`。
2. 复制到 `<app_data>/bin`；内容相同则跳过；先写临时文件再 rename，Windows
   文件被占用时保留旧副本。
3. Unix `chmod 0755`，并创建 `~/.local/bin/tb` 链接；macOS 还会尝试
   `/usr/local/bin`、`/opt/homebrew/bin`（仅可写时）。
4. Windows 把 `<app_data>\bin` 追加到 `HKCU\Environment\Path`（`REG_EXPAND_SZ`），
   并广播 `WM_SETTINGCHANGE`；已存在则不重复添加。

因此安装应用并启动一次后，`tb` 即可在新终端使用。开发环境可用
`cargo run -q -p lighthouse-task-board-tb -- ...` 或 `cargo install --path
crates/tb`。

## 7. `tb` CLI

源码 `crates/tb/src/main.rs`，无 TLS、仅回环 HTTP，使用阻塞式 reqwest。

### 7.1 命令

| 命令 | 说明 |
| --- | --- |
| `tb health` | 探测 `/api/health`（免凭据） |
| `tb config` | 打印解析出的 base URL、租户与打码 token（前 4 位） |
| `tb doctor` | 检查地址、token、健康状态与状态列 |
| `tb stream` | 跟随 `/api/events/stream`（无硬超时） |
| `tb GET/POST/PATCH/DELETE <path> [body]` | 通用调用；path 可写 `issues` 或 `/api/issues` |
| `tb ls [status] [--all] [--project P] [--limit N] [--json]` | 按看板顺序列卡 |
| `tb show <card> [--comments] [--json]` | 取一张卡的完整内容 |
| `tb find <query> [--limit N] [--full] [--fts] [--json]` | 搜索；`--fts` 走 `/api/search` |
| `tb add --title ... [--desc-file -] ...` | 建卡（强制五节描述 + 验收清单） |
| `tb move <card> <status>` | 移到目标列列首 |
| `tb start/test/done/block <card>` | `in_progress` / `in_review` / `done` / `blocked` 快捷方式 |
| `tb comment <card> [正文] [--file -]` | 追加评论；`--file` 优先于正文 |
| `tb edit <card> ...` | 改标题/描述/优先级，自动带 `expected_revision` |
| `tb template` | 打印卡片描述模板 |

卡片引用 `<card>` 支持 UUID、`#12`、`12`，或唯一匹配的标题片段；有歧义时报错
并列出候选。状态参数支持英文 key 与中文别名（执行中、测试中、已完成等）。

`add` 的常用参数：`--status`（默认 `todo`）、`--priority`
（`urgent/high/medium/low/none`，默认 `none`）、`--due-date`、可重复的
`--label`、`--parent`、`--project`、`--json`，以及两个逃生开关
`--allow-missing-acceptance`、`--allow-duplicate`。

### 7.2 地址与凭据发现

地址：

1. `LIGHTHOUSE_TASK_BOARD_API_URL`（必须是回环 `http`；远程需
   `LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE=1`）；
2. `LIGHTHOUSE_TASK_BOARD_PORT`（仅端口）；
3. 否则扫描 `127.0.0.1:17820–17839`，对每个端口请求 `/api/health`
   （0.5 秒超时）。

token：

1. `LIGHTHOUSE_TASK_BOARD_API_TOKEN`；
2. `LIGHTHOUSE_TASK_BOARD_TOKEN_FILE`；
3. 从当前目录向上直到 `.git` 的每一级 `api-token`；
4. 平台应用数据目录：
   `%APPDATA%\com.lighthouse.taskboard\api-token`、
   `~/Library/Application Support/com.lighthouse.taskboard/api-token`、
   `${XDG_DATA_HOME:-~/.local/share}/com.lighthouse.taskboard/api-token`。

候选 `(token, base)` 组合逐个调用 `/api/meta`（1 秒超时）验证，命中即缓存。
租户取 `LIGHTHOUSE_TASK_BOARD_TENANT_ID`，默认本地租户。没有 token 时
`doctor` 会给出获取方式；普通命令以退出码 2 结束。

### 7.3 超时、输出与退出码

| 项 | 值 |
| --- | --- |
| 单请求超时 | 20 秒 |
| 总硬超时 | 60 秒，`LIGHTHOUSE_TASK_BOARD_TIMEOUT` 可设 1–600 |
| 默认输出上限 | 1 MiB，`LIGHTHOUSE_TASK_BOARD_MAX_OUTPUT_BYTES` 可设 1 KiB–64 MiB |
| 输出截断 | UTF-8 安全截断，仍以退出码 0 结束并打印提示 |
| 退出码 0 | 成功 |
| 退出码 1 | HTTP 非 2xx 或业务拒绝 |
| 退出码 2 | 用法/配置错误（含缺少 token、非法地址、模板不合规） |
| 退出码 3 | 连不上服务 |
| 退出码 4 | 硬超时 |

请求头：`Authorization: Bearer`、`X-Tenant-ID`、`Accept: application/json`、
`X-Request-Id`。禁止重定向、禁用系统代理；可选审计日志
`LIGHTHOUSE_TASK_BOARD_AUDIT_LOG`。

### 7.4 安全护栏

- 只允许回环地址；非回环必须显式 `LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE=1`。
- `DELETE /api/issues*` 或请求体含 `archive:true` / 非空 `archived_at` 会被
  拒绝，除非显式设置 `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1`。归档默认由人
  在桌面完成。
- `--desc-file` / `--file` 默认只允许读取当前目录、可执行文件目录或临时目录下的
  文件；需要读取其他路径时显式设置 `LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH=1`。
- `add` / `edit` 强制描述包含五个小节（背景、目标、实现步骤、基线、验收标准，
  支持中英文标题）且验收标准含 `- [ ]` 条目；不满足时打印模板并以 2 退出。
- 同标题且未归档的卡片默认拒绝创建（`--allow-duplicate` 可跳过）。
- `config`/`doctor` 只显示 token 前 4 位；不写日志。
- `move` 走批量接口，幂等：已处于目标状态返回 `unchanged` 而不是错误。

## 8. 技能契约

`skills/lighthouse-task-board/` 是 agent 指令的单一来源；`.claude/skills` 与
`.agents/skills` 是符号链接。

| 文件 | 内容 |
| --- | --- |
| `SKILL.md` | 何时建卡/读卡/移动、CLI 调用方式、工作流与硬规则 |
| `contract.md` | 命令输入输出、退出码、超时、权限、幂等与审计 |
| `reference.md` | 字段级 HTTP 参考（issue/label/project/comment/run/SSE） |
| `templates/card.md` | 卡片描述模板（背景/目标/实现步骤/基线/验收标准/验证方式） |

`SKILL.md` 的核心规则：

- 只通过 `tb` 操作，不直接发 HTTP，不依赖 MCP；
- 建卡必须五节齐全、验收清单可勾选；
- 状态只能通过 `move`/`start`/`test`/`done`/`block` 推进，禁止 PATCH 状态；
- 开工移入 `in_progress`，只做测试/验收移入 `in_review`，验收全部通过才
  `done`；证据写进评论；
- 禁止归档、删除卡片，禁止未经要求改优先级/标题；
- 先读后动，一卡一功能。

沙箱客户端需要允许本机回环连接（Claude Code：
`sandbox.network.allowLocalBinding: true`）。

## 9. 构建与打包

根 `Cargo.toml` 是 workspace：`crates/backend`、`crates/tb`、`src-tauri`，
resolver 2。release 配置：`codegen-units=1`、`lto=true`、`opt-level=3`、
`strip=true`，保留 unwind 供 panic 恢复层使用。

`tauri.conf.json` 关键项：

- `identifier = com.lighthouse.taskboard`，产品名 `Lighthouse Task Board`；
- `beforeDevCommand = npm run tb:sidecar && npm run dev`；
- `beforeBuildCommand = npm run tb:sidecar && npm run build`；
- `frontendDist = ../dist`，`devUrl = http://localhost:1420`；
- 单窗口 `800×600`、`visible:false`、`useHttpsScheme:false`；
- `bundle.externalBin = ["binaries/tb"]`，打包时由 Tauri 按目标三元组选择；
- CSP：`script-src 'self'`；`connect-src` 含 IPC 与 `http://127.0.0.1:*`；
  开发 CSP 追加 `localhost:1420` 与 HMR WebSocket。

`scripts/build-tb-sidecar.mjs`：

1. 目标三元组取 `TAURI_ENV_TARGET_TRIPLE` 或 `rustc -vV` 的 host；
2. `cargo build -p lighthouse-task-board-tb [--release]`；
3. 复制为 `src-tauri/binaries/tb-<triple>[.exe]`，供 `externalBin` 使用。

`capabilities/default.json` 只授权 `core:default`；没有给前端开放 httpd 或
single-instance 的 JS 命令（二者都在 Rust 侧调用，不需要前端权限）。

## 10. 数据目录与迁移

桌面应用数据目录按 identifier 决定：

| 平台 | 路径 |
| --- | --- |
| Windows | `%APPDATA%\com.lighthouse.taskboard` |
| macOS | `~/Library/Application Support/com.lighthouse.taskboard` |
| Linux | `${XDG_DATA_HOME:-~/.local/share}/com.lighthouse.taskboard` |

首次启动会从旧 identifier `com.taskboard.app` 复制数据库、WAL/SHM、token、
备份与日志；新目录已有数据库时不覆盖，旧目录保留。

目录内容：`lighthouse-task-board.db`、`api-token`、`backups/`、`logs/`、
`bin/tb[.exe]`、`tenants/<tenant>/...`（worktree 与运行日志）。

### 10.1 升级说明

- 从 MCP 接入的旧版本升级：仓库根的 `.mcp.json` 已删除；如果曾在用户级注册过
  `lighthouse-task-board` MCP server，用 `claude mcp remove lighthouse-task-board`
  移除，避免工具定义重复注入上下文。
- 升级到持久化 token 的版本后，需要重启桌面应用一次；此前启动的旧实例仍然只把
  随机 token 交给 WebView，`tb` 访问会得到 401。

## 11. 平台差异与排障

- **Windows**：托盘常驻时 WebView2 会挂起以省电；shell 是 PowerShell，PATH
  刷新前用 `& "$env:APPDATA\com.lighthouse.taskboard\bin\tb.exe" ...`。
- **macOS**：`--background` 使用 Accessory 激活策略；点击 Dock 图标恢复窗口；
  链接到 `~/.local/bin` 与可写的 Homebrew 目录。
- **Linux**：autostart 用 `.desktop` 文件；应用数据遵循 `XDG_DATA_HOME`。
- **找不到 `tb`**：重开终端，或用绝对路径（macOS 路径含空格需引号）。
- **401**：token 文件被替换或 agent 读到了另一份 `api-token`。确认 `tb config`
  显示的地址与桌面实例一致；升级到持久化 token 的版本后重启桌面应用一次。
- **连不上（退出码 3）**：确认桌面应用在运行或独立服务器已启动；端口在
  17820–17839 内；沙箱允许本机回环连接。
- **端口被占用**：桌面会自动尝试下一个端口；`tb` 会扫描整个范围。显式指定
  地址时可用 `LIGHTHOUSE_TASK_BOARD_API_URL`/`_PORT`。
