# Task Board

本地优先的任务看板。当前仓库仍是 Tauri 2 + Vue 3 的模板壳；后端、看板 UI 与 HTTP 边界按 `docs/` 中的计划逐步落地。

## 文档

- 需求文档（看板 MVP + V1.1）：[docs/kanban-requirements.md](docs/kanban-requirements.md)
- 技术设计文档：[docs/task-board-design.md](docs/task-board-design.md)
- 实施路线图：[docs/task-board-plan.md](docs/task-board-plan.md)
- 逐项实现文档：[docs/implementation/](docs/implementation/README.md)

## 目标架构（规划中）

- `crates/backend`：Axum + SQLite，承载全部业务规则、数据访问与租户作用域；不依赖 Tauri
- `src/`：Vue 3 客户端，只通过 HTTP API 访问业务
- `src-tauri/`：Tauri 2 外壳，用 `tauri-plugin-httpd` 托管后端 Router，只负责窗口与 `api_config`
- 所有业务数据带 `tenant_id`；MVP 只有一个本地租户，结构上预留服务器与多租户拆分

> 当前状态：M0-01 已完成。`crates/backend` 可独立构建和运行，提供 `/api/health`；`src-tauri` 已接入 backend 依赖。SQLite、Tauri HTTP 宿主和业务 API 仍待后续实施文档落地。

## 开发

```sh
npm ci                 # 安装锁定依赖
npm run dev            # 浏览器模式 Vite
npm run build          # vue-tsc 类型检查 + 生产构建
npm run tauri dev      # Tauri 桌面窗口
npm run tauri build    # 桌面安装包
cargo build            # 构建 Cargo workspace
cargo run -p task-board-backend --bin server -- --port 17820
cargo test
```

Vite 固定端口 `1420`（`strictPort`），不要修改。Rust 检查包括 `cargo check`、`cargo fmt --check`、`cargo clippy --all-targets --all-features -- -D warnings`。

## IDE

- [VS Code](https://code.visualstudio.com/) + [Vue - Official](https://marketplace.visualstudio.com/items?itemName=Vue.volar) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
