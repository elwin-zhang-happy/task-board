# Task Board

本地优先的任务看板。当前仓库基于 Tauri 2 + Vue 3，后端与 HTTP 边界按 `docs/` 中的计划逐步落地。

## 文档

- 需求文档（看板 MVP + V1.1）：[docs/kanban-requirements.md](docs/kanban-requirements.md)
- 技术设计文档：[docs/task-board-design.md](docs/task-board-design.md)
- 实施路线图：[docs/task-board-plan.md](docs/task-board-plan.md)
- 逐项实现文档：[docs/implementation/](docs/implementation/README.md)
- HTTP 接口文档：[docs/http-api.md](docs/http-api.md)

## 目标架构（规划中）

- `crates/backend`：Axum + SQLite，承载全部业务规则、数据访问与租户作用域；不依赖 Tauri
- `src/`：Vue 3 客户端，只通过 HTTP API 访问业务
- `src-tauri/`：Tauri 2 外壳，用 `tauri-plugin-httpd` 托管后端 Router，只负责窗口与 `api_config`
- 所有业务数据带 `tenant_id`；MVP 只有一个本地租户，结构上预留服务器与多租户拆分

> 当前状态：M0–M5 与 V1.1-01 ~ V1.1-05 已完成（M0-03 的 Windows/Linux 冒烟待补）。`crates/backend` 提供 SQLite 租户基础设施、Issue/标签/子任务/评论与活动/FTS5 搜索/批量编辑，以及智能体配置、CLI 启动探测、运行队列、worktree 隔离、事件流与状态回写。Tauri 外壳通过 `tauri-plugin-httpd` 托管 API，前端经 `api_config` 与 HTTP 访问。前端提供看板/表格两种视图、跨列拖拽、筛选与本地视图、搜索、批量操作、任务详情侧栏，以及运行徽标、排队位置、流式日志、取消/重跑和「通过」验收入口。后端结构化日志同时写入 stderr 与 `<data_dir>/logs`（按天滚动保留 7 天）。

## 开发

```sh
npm ci                 # 安装锁定依赖
npm run dev            # 浏览器模式 Vite
npm run build          # vue-tsc 类型检查 + 生产构建
npm test               # Vitest 单元与组件测试
npm run tauri dev      # Tauri 桌面窗口
npm run tauri build    # 桌面安装包
cargo build            # 构建 Cargo workspace
cargo run -p task-board-backend --bin server -- --port 17820
cargo test
```

Vite 固定端口 `1420`（`strictPort`），不要修改。Rust 检查包括 `cargo check`、`cargo fmt --check`、`cargo clippy --all-targets --all-features -- -D warnings`。

桌面模式无需额外配置：`api_config` 会返回本地 API 地址、token 与租户。浏览器调试（`npm run dev`）需要先启动独立 `server`，再设置 `VITE_API_URL`、`VITE_API_TOKEN`、`VITE_TENANT_ID`（例如 `VITE_API_URL=http://127.0.0.1:17820 VITE_API_TOKEN=<api-token 文件内容> VITE_TENANT_ID=00000000-0000-0000-0000-000000000001 npm run dev`）；缺少 `VITE_API_URL` 时页面会直接显示配置缺失横幅，而不是白屏。

独立运行时，`server` 通过 `API_TOKEN` 环境变量或 `--token` 参数接收 Bearer token（建议使用环境变量，避免 token 留在 shell 历史）；两者都未提供时，会在数据库同目录创建 `api-token`（Unix 权限 0600）并复用，不会把 token 写入日志。Tauri 桌面模式不受影响，token 仍只在进程内生成并注入 WebView。

## 内存分配器

桌面应用与独立 `server` 使用 [jemalloc](https://jemalloc.net/)（`tikv-jemallocator`）作为全局分配器，移动端（Android/iOS）保留系统分配器。构建期默认参数写在 `.cargo/config.toml` 的 `JEMALLOC_SYS_WITH_MALLOC_CONF` 中，空闲页约 1 秒内归还系统；运行时可覆盖：

```sh
_RJEM_MALLOC_CONF="dirty_decay_ms:0,muzzy_decay_ms:0" npm run tauri dev
```

修改 `.cargo/config.toml` 后需要重新编译 jemalloc（会触发 `tikv-jemalloc-sys` 重建）。注意该分配器只覆盖 Rust 侧的分配；macOS 的 WKWebView、Windows 的 WebView2，以及 bundled SQLite 的 C 层内存仍走各自的原生分配器。

## IDE

- [VS Code](https://code.visualstudio.com/) + [Vue - Official](https://marketplace.visualstudio.com/items?itemName=Vue.volar) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
