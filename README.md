# Lighthouse Task Board

给本地 AI agent 用的任务看板。项目的核心交付物是 `lighthouse-task-board` skill：

- agent 通过 `lighthouse-task-board` skill 的 `tb` CLI 把需求拆成一张张可独立验收的
  卡片（背景、目标、实现步骤、基线、验收标准），需要时用 `parent` 建子任务；
- 用 `show` 一条命令读取任务（支持编号、UUID 或标题片段直接定位），用
  `move`/`start`/`test`/`done` 推进状态，并把验证证据写进评论；
- 人通过桌面看板查看进度、处理阻塞并完成最终验收。

底层是 Tauri 2 + Vue 3 前端与 Axum + SQLite 后端，所有业务通过本地回环 HTTP API 完成。
skill 提供 Rust CLI（`crates/tb`）作为这套接口的受约束封装：agent 不直接发 HTTP，
也无需接触 GUI，也不依赖 Python/Node 运行时。

## 文档

- Agent skill：[skills/lighthouse-task-board/SKILL.md](skills/lighthouse-task-board/SKILL.md)
- 功能说明：[docs/features.md](docs/features.md)
- HTTP 接口文档：[docs/http-api.md](docs/http-api.md)
- 架构设计：[docs/architecture.md](docs/architecture.md)
- 框架设计：[docs/framework.md](docs/framework.md)
- 后端实现：[docs/backend.md](docs/backend.md)
- 前端实现：[docs/frontend.md](docs/frontend.md)
- 数据模型：[docs/data-model.md](docs/data-model.md)
- 桌面外壳、CLI 与技能接入：[docs/desktop-cli.md](docs/desktop-cli.md)

## Skill 与 CLI 接入

项目通过 [`skills/lighthouse-task-board`](skills/lighthouse-task-board/SKILL.md) 接入
agent。`.claude/skills` 与 `.agents/skills` 是指向 `skills/` 的符号链接，Claude Code
和 Codex 会自动发现该技能；其他客户端按自己的 skills 目录安装，或直接引用
`SKILL.md`。

skill 只暴露 Rust CLI，不注册 MCP server，也不向 agent 注入工具定义。`tb` 作为
sidecar 随安装包分发，桌面应用启动时安装到用户目录：

- **Windows**：`%APPDATA%\com.lighthouse.taskboard\bin\tb.exe`，并加入用户 PATH；
- **macOS**：`~/Library/Application Support/com.lighthouse.taskboard/bin/tb`，并链接到
  `~/.local/bin/tb`（`/usr/local/bin`、`/opt/homebrew/bin` 可写时也会链接）；
- **Linux**：`${XDG_DATA_HOME:-~/.local/share}/com.lighthouse.taskboard/bin/tb`，同样
  链接到 `~/.local/bin/tb`。

安装应用并启动一次后直接调用：

```sh
tb show 12 --comments
tb add --title "登录失败后保留原页面" --desc-file -
```

如果当前终端找不到 `tb`，重开终端，或用上面的绝对路径（macOS 路径含空格，需加
引号）。开发环境可以用 `cargo run -q -p lighthouse-task-board-tb -- ...`，或
`cargo install --path crates/tb`。

命令工具若被客户端沙箱限制访问本机回环端口，需要在客户端放行（Claude Code：
`sandbox.network.allowLocalBinding: true`）。此前仓库根目录的 `.mcp.json` 已删除；
如果曾在用户级单独注册过 `lighthouse-task-board` MCP server，用
`claude mcp remove lighthouse-task-board` 移除。

更新到本版本后需要重启桌面应用一次，让它改用持久化 token；在此之前，agent 访问
正在运行的旧实例会得到 401。

## 架构

- `crates/backend`：Axum + SQLite，承载全部业务规则、数据访问与租户作用域；不依赖 Tauri
- `src/`：Vue 3 客户端，只通过 HTTP API 访问业务
- `src-tauri/`：Tauri 2 外壳，用 `tauri-plugin-httpd` 托管后端 Router，负责窗口、菜单栏、登录自启与 `api_config`
- `skills/`：项目对 agent 的入口：拆卡与子任务、查询任务、推进状态、记录验收证据；`.claude/skills` 与 `.agents/skills` 是指向它的符号链接
- 所有业务数据带 `tenant_id`；当前只有一个本地租户，结构上预留服务器与多租户拆分

> 当前状态：功能说明中列出的能力均已实现。后端提供 SQLite 租户基础设施、任务/标签/子任务/评论与活动/全文搜索/批量编辑，以及智能体配置、CLI 启动探测、运行队列、worktree 隔离、事件流与状态回写；前端提供看板与表格视图、跨列拖拽、筛选与本地视图、搜索、批量操作、任务详情侧栏，以及运行徽标、排队位置、流式日志、取消/重跑和「通过」验收入口。结构化日志同时写入 stderr 与 `<data_dir>/logs`（按天滚动保留 7 天）。

## 后台常驻

关闭主窗口不会退出应用：窗口隐藏到菜单栏，本地 API 与 agent 运行队列继续工作。菜单栏菜单可以打开看板、查看运行中/排队数量、开关「登录时启动」或退出应用。登录启动以 `--background` 运行（不显示窗口），也可以手动执行同样的命令把应用作为纯菜单栏进程启动。需要崩溃自愈或完全无界面的无人值守时，请独立运行 `server` 并由 launchd/systemd 之类的系统守护进程管理。

## 开发

```sh
npm ci                 # 安装锁定依赖
npm run dev            # 浏览器模式 Vite
npm run build          # vue-tsc 类型检查 + 生产构建
npm test               # Vitest 单元与组件测试
npm run tauri dev      # Tauri 桌面窗口
npm run tauri build    # 桌面安装包
cargo build            # 构建 Cargo workspace
cargo run -p lighthouse-task-board-backend --bin server -- --port 17820
cargo test
```

Vite 固定端口 `1420`（`strictPort`），不要修改。Rust 检查包括 `cargo check`、`cargo fmt --check`、`cargo clippy --all-targets --all-features -- -D warnings`。`npm run tauri dev` / `npm run tauri build` 会先运行 `npm run tb:sidecar`，把 `crates/tb` 编译成当前目标的 sidecar 并放进安装包。

桌面模式无需额外配置：`api_config` 会返回本地 API 地址、token 与租户。浏览器调试（`npm run dev`）需要先启动独立 `server`，再设置 `VITE_API_URL`、`VITE_API_TOKEN`、`VITE_TENANT_ID`（例如 `VITE_API_URL=http://127.0.0.1:17820 VITE_API_TOKEN=<api-token 文件内容> VITE_TENANT_ID=00000000-0000-0000-0000-000000000001 npm run dev`）；缺少 `VITE_API_URL` 时页面会直接显示配置缺失横幅，而不是白屏。

独立运行时，`server` 通过 `API_TOKEN` 环境变量或 `--token` 参数接收 Bearer token（建议使用环境变量，避免 token 留在 shell 历史）；两者都未提供时，会在数据库同目录创建 `api-token`（Unix 权限 0600）并复用，不会把 token 写入日志。桌面应用也把 token 保存在应用数据目录的 `api-token`（与数据库同目录，0600）并注入 WebView；本机 agent 通过 `tb` 读取该文件并与端口自动配对，访问同一个看板。

## 内存分配器

桌面应用与独立 `server` 在 Linux/macOS 上使用 [jemalloc](https://jemalloc.net/)（`tikv-jemallocator`）作为全局分配器；Windows 与移动端（Android/iOS）保留系统分配器。构建期默认参数写在 `.cargo/config.toml` 的 `JEMALLOC_SYS_WITH_MALLOC_CONF` 中，空闲页约 1 秒内归还系统；运行时可覆盖：

```sh
_RJEM_MALLOC_CONF="dirty_decay_ms:0,muzzy_decay_ms:0" npm run tauri dev
```

修改 `.cargo/config.toml` 后需要重新编译 jemalloc（会触发 `tikv-jemalloc-sys` 重建）。注意该分配器只覆盖 Rust 侧的分配；macOS 的 WKWebView、Windows 的 WebView2，以及 bundled SQLite 的 C 层内存仍走各自的原生分配器。

## IDE

- [VS Code](https://code.visualstudio.com/) + [Vue - Official](https://marketplace.visualstudio.com/items?itemName=Vue.volar) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
