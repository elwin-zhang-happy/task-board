# M0-03 · httpd 插件与 api_config

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | M0-02 |
| 预计 | 1 天 |
| 对应需求 | NFR-03、NFR-10 |
| 对应设计 | [§2.1](../../task-board-design.md#21-运行形态)、[§2.2](../../task-board-design.md#22-采用-tauri-plugin-httpd) |
| 状态 | [ ] 未开始 |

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
4. 构建 `AppState` 与 `Router`（含 Auth、CORS、Tenant 层）。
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

6. `setup` 中用 `tauri::async_runtime::block_on(start(...))`，把配置写入 managed state。
7. `api_config` command 只返回配置，不承载业务。
8. `RunEvent::ExitRequested` 调 `httpd().stop_service("api")`。
9. CORS 白名单：`tauri://localhost`、`http://tauri.localhost`、`https://tauri.localhost`、`http://localhost:1420`。
10. CSP：按设计 §12.4 配置完整策略；生产环境不能保留 `csp: null`，并移除不需要的 `opener:default` 权限。

## 验收

- [ ] 应用启动后 `GET /api/health` 可用。
- [ ] `invoke("api_config")` 返回正确的 base URL、token、tenant id。
- [ ] 17820 被占用时自动使用 17821，前端仍能连接。
- [ ] 退出应用后端口释放。
- [ ] 第二个实例只聚焦已有窗口。

## 测试

- 三平台（macOS/Windows/Linux）各做一次启动 + `api_config` + health 冒烟。
- Windows 检查 `https://tauri.localhost` 到 `http://127.0.0.1` 的混合内容与 CORS。
- 插件版本锁定后，`cargo update` 不会升级到不兼容版本。

## 风险

- `tauri-plugin-httpd` 是 0.1.0；若卡住，把插件约 200 行核心逻辑 vendor 进 `src-tauri`。
- 插件不代理请求；前端直接 fetch，不需要 JS 权限。
- `block_on` 只用于毫秒级的 `listen`，不要在其中做迁移等长任务。
- 先做插件注册与 `listen` 的 PoC，再排 M0 其余工作，避免到最后才发现 0.1.0 不可用。
