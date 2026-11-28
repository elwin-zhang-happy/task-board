# M0-03 · httpd 插件与 api_config

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | M0-02 |
| 预计 | 1 天 |
| 对应需求 | NFR-03、NFR-10 |
| 对应设计 | [§2.1](../../task-board-design.md#21-运行形态)、[§2.2](../../task-board-design.md#22-采用-tauri-plugin-httpd) |
| 状态 | [ ] 验证中（实现完成；macOS 已通过，Windows/Linux 冒烟待验证） |

## 目标

- `src-tauri` 初始化 `tauri-plugin-httpd`，托管 `backend::router(state)`。
- 从 17820 起重试端口，记录成功端口。
- `api_config` 返回 `{base_url, token, tenant_id}`。
- 退出时停止服务；启动时只允许一个实例。

## 涉及文件

```
src-tauri/Cargo.toml
src-tauri/src/lib.rs
src-tauri/src/httpd.rs
src-tauri/src/api_config.rs
src-tauri/src/state.rs
crates/backend/src/platform/{auth,tenant,error,request_id}.rs
src/platform/tauri.ts
src/App.vue
```

## 步骤

1. `Cargo.toml`：

```toml
tauri-plugin-httpd = "=0.1.0"
tauri-plugin-single-instance = "2"
backend = { path = "../crates/backend" }
```

2. `lib.rs` 按插件文档注册插件（通常是 `.plugin(tauri_plugin_httpd::init())`）。如果只从 Rust 侧调用 `app.httpd()`，通常不需要额外 JS capability；若使用插件 JS API，再补最小 capability。开工前先做 PoC 确认 0.1.0 可用。
3. 生成 32 字节随机 token；读取本地租户 id。
4. 构建 `AppState` 与 `Router`（含 Auth、CORS、Tenant 层）。RequestId 中间件读取或生成 `X-Request-Id`，写入响应头与 JSON 错误体，并记录 `request_id`、`tenant_id`、method、path、status、duration；它替代 `TraceLayer`，避免重复请求日志。CORS 通过 `Access-Control-Expose-Headers` 暴露 `x-request-id`。
5. `httpd.rs`：

```rust
pub async fn start(app: &AppHandle, router: Router) -> Result<u16, String> {
    for port in 17820..17840 {
        if app.httpd().listen("api", port, router.clone()).await.is_ok() {
            return Ok(port);
        }
    }
    Err("no free port".into())
}
```

6. `setup` 中启动异步后端初始化与 `start(...)`；`api_config` 等待启动结果后再返回配置，避免在 `block_on` 中执行数据库迁移。
7. `api_config` command 只返回配置，不承载业务。
8. `RunEvent::ExitRequested` 调 `httpd().stop_service("api")`。
9. CORS 白名单：`tauri://localhost`、`http://tauri.localhost`、`https://tauri.localhost`、`http://localhost:1420`。
10. CSP：按设计 §12.4 配置完整策略；生产环境不能保留 `csp: null`，并移除不需要的 `opener:default` 权限。Windows 窗口显式设置 `useHttpsScheme: false`，保持 `http://tauri.localhost` Origin，避免 HTTPS WebView 访问回环 HTTP API 时被混合内容策略阻断；CORS 仍保留 `https://tauri.localhost` 以兼容未来切换。

## 验收

- [x] 应用启动后 `GET /api/health` 可用。
- [x] `invoke("api_config")` 返回正确的 base URL、token、tenant id。
- [x] 17820 被占用时自动使用 17821，前端仍能连接。
- [x] 退出应用后端口释放。
- [x] 第二个实例只聚焦已有窗口。

## 测试

- [x] macOS 启动 + `api_config` IPC 测试 + 真实 health 冒烟。
- [ ] Windows/Linux 启动 + `api_config` + health 冒烟。
- [ ] Windows 检查 `http://tauri.localhost` 到 `http://127.0.0.1` 的 CORS，并确认未启用 `useHttpsScheme` 导致混合内容阻断。
- [x] 插件版本锁定后，`cargo update` 不会升级到不兼容版本。

## 验证记录

- `cargo test -p task-board-backend --offline`：34 个测试通过，包含租户/鉴权/CORS、request_id 生成与错误体注入、仅在存在待执行迁移时备份、token 文件创建与权限收紧等用例。
- `cargo test -p task-board --offline`：5 个测试通过，新增真实 TCP 集成测试验证 `backend::router` 的健康检查与 CORS；其余覆盖启动等待、`api_config` ready/error IPC、端口回退与停止释放。
- `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`：通过。
- 补齐设计 §5.4 的 Recover 层：handler panic 转换为 500 `internal`，响应头与错误体都带 `request_id`；release 配置移除 `panic = "abort"`，否则该层在发布构建中无法捕获 panic。新增 `panicking_handler_returns_internal_error_with_request_id`，后端测试增至 82 个。
- `npm run build`：通过。
- 桌面端已初始化 tracing subscriber；backend 的备份、请求与错误日志会在 stderr 输出，`RUST_LOG` 可覆盖默认过滤级别。
- 独立 `server` 支持 `API_TOKEN` / `--token`；未提供时在数据库同目录创建 0600 的 `api-token` 并复用，不把 token 写入日志。
- macOS 实机：应用数据目录写入 `task-board.db` 和备份；健康检查返回 200；第二实例退出后仅保留一个 API 监听；退出后端口释放。

## 风险

- `tauri-plugin-httpd` 是 0.1.0；若卡住，把插件约 200 行核心逻辑 vendor 进 `src-tauri`。
- 插件不代理请求；前端直接 fetch，不需要 JS 权限。
- 数据库初始化、迁移和 `listen` 在 Tauri async runtime 中执行；`api_config` 等待 ready/failed 状态，避免阻塞主线程。
- 先做插件注册与 `listen` 的 PoC，再排 M0 其余工作，避免到最后才发现 0.1.0 不可用。
