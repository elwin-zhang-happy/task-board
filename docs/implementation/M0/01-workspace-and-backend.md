# M0-01 · Cargo workspace 与 backend 骨架

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | 无 |
| 预计 | 0.5 天 |
| 对应需求 | NFR-10 |
| 对应设计 | [§4 仓库结构](../../task-board-design.md#4-仓库结构) |
| 状态 | [x] 已完成 |

## 目标

- 建立 Cargo workspace：`crates/backend` + `src-tauri`。
- `backend` 不依赖 `tauri`，能被独立编译与运行。
- 提供 `router(AppState)` 与 `/api/health`。
- 提供 `server` 二进制，作为未来服务器部署的入口。

## 涉及文件

```
Cargo.toml
crates/backend/Cargo.toml
crates/backend/src/lib.rs
crates/backend/src/main.rs
crates/backend/src/platform/{config,db,error}.rs
src-tauri/Cargo.toml
```

## 步骤

1. 根 `Cargo.toml` 声明 workspace：

```toml
[workspace]
members = ["crates/backend", "src-tauri"]
resolver = "2"
```

2. `crates/backend/Cargo.toml` 加入 axum 0.8、tokio、serde、sqlx、tower-http、uuid、time、thiserror、tracing；**不要加 tauri**。
3. `lib.rs` 暴露：

```rust
pub fn router(state: AppState) -> axum::Router { /* /api/health */ }
pub async fn serve(config: AppConfig) -> anyhow::Result<()> { /* axum::serve */ }
```

4. `main.rs` 读取 `--db` / `--port` / `DATABASE_URL`，调用 `serve`。
5. `src-tauri/Cargo.toml` 添加 `backend = { path = "../crates/backend" }`。

## 验收

- [x] `cargo build` 通过。
- [x] `cargo run -p task-board-backend --bin server -- --port 17820` 启动。
- [x] `curl http://127.0.0.1:17820/api/health` 返回 `{"status":"ok"}`。
- [x] `cargo tree -p task-board-backend --prefix none | grep '^tauri '` 无输出。

## 测试

- [x] `router` 的 `/api/health` 使用 `tower::ServiceExt::oneshot` 测试。
- [x] 独立 server 的启动/关闭做一次冒烟（监听 `17820`，Ctrl-C 后日志确认停止）。

## 风险

- workspace 与 Tauri 的 `src-tauri` 默认 crate 名冲突；确认 `[lib] name` 唯一。
- 不要让 `backend` 为了方便引用 `tauri::AppHandle`；需要平台信息时通过配置传入。
