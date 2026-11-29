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

> 当前状态：M0–M5 已完成（M0-03 的 Windows/Linux 冒烟待补），V1.1-01「智能体配置与探测」与 V1.1-02「运行队列」已完成，后续 worktree、事件流与运行面板待做。`crates/backend` 提供 SQLite 租户基础设施、`/api/health`、`/api/meta`、Issue 的列表/创建/详情/更新/归档、位置算法、标签、子任务、评论/活动、FTS5 搜索与批量编辑；Tauri 外壳通过 `tauri-plugin-httpd` 托管 API，前端经 `api_config` 与 HTTP 访问。前端提供看板/表格两种视图、跨列拖拽、筛选与本地视图、搜索、批量操作，以及任务详情侧栏（字段自动保存、子任务、评论与活动）。V1.1 设置页支持租户内智能体配置、CLI 绝对路径解析与 `--version` 探测、用户主动触发的最小连接测试（会产生少量费用）；未安装 CLI 时明确提示并禁用运行入口。运行队列提供 `/api/issues/{id}/run`（202）、`/api/runs` 历史与 `/api/runs/{id}/cancel`，按 agent 并发上限 FIFO 调度，支持排队/运行中取消、超时、启动与退出恢复；本阶段以可注入的 `RunExecutor` 占位，worktree 与 CLI 进程由 V1.1-03 接入。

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

## IDE

- [VS Code](https://code.visualstudio.com/) + [Vue - Official](https://marketplace.visualstudio.com/items?itemName=Vue.volar) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
