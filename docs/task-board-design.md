# 任务看板 技术设计文档

| 项目 | 内容 |
|---|---|
| 版本 | v1.3 |
| 日期 | 2026-11-27 |
| 状态 | 待评审 |
| 范围 | MVP：任务看板；V1.1：本地 Claude Code 执行 |
| 关联 | [需求文档](kanban-requirements.md) · [实施任务清单](task-board-plan.md) |
| 参考 | Multica 的分层、租户作用域、状态归属、移动语义与错误模型 |

---

## 1. 设计目标

1. **Tauri 只是壳**：桌面壳只负责窗口、插件初始化与平台能力；所有业务一律走 HTTP。
2. **边界清晰**：业务规则只在 Axum 后端；Vue 只做展示、交互与缓存。
3. **本地优先**：单机运行，无账号、无网络依赖，数据落在本机 SQLite。
4. **可拆分**：同一份后端既能被 `tauri-plugin-httpd` 托管，也能独立部署成服务器；前端只改 API 地址。
5. **租户从第一天开始**：所有业务表带 `tenant_id`，所有查询带租户作用域；MVP 只有一个本地租户。
6. **可恢复**：任何失败都不白屏、不静默丢数据；拖拽、编辑与运行都有明确的回滚路径。

## 2. 总体架构

### 2.1 运行形态

```
┌─────────────────────────────────────────────────────────────────┐
│ Tauri 2 外壳                                                     │
│                                                                 │
│  ┌───────────────────────┐   HTTP + SSE   ┌───────────────────┐ │
│  │ Vue 3 WebView         │ ─────────────> │ tauri-plugin-httpd│ │
│  │ Vue Query / Pinia     │ <───────────── │ 127.0.0.1:<port>  │ │
│  └───────────────────────┘                │        │          │ │
│             │ invoke("api_config")         │        ▼          │ │
│             └──────────────────────────────│  Axum Router      │ │
│                                            │  (backend crate)  │ │
│                                            │   ├─ modules      │ │
│                                            │   ├─ SQLite       │ │
│                                            │   └─ agent/ V1.1  │ │
│                                            └────────┬──────────┘ │
│                                                     │ spawn      │
│                                           ┌─────────▼─────────┐  │
│                                           │ claude CLI        │  │
│                                           │ (worktree 内执行)  │  │
│                                           └───────────────────┘  │
└─────────────────────────────────────────────────────────────────┘
```

运行时序：

1. Tauri `setup` 解析应用数据目录，打开 SQLite，执行迁移与租户/状态种子。
2. 生成一次性本地 token，解析本地租户 `tenant_id`。
3. 由 `backend` crate 构建 `Router`（业务路由 + 鉴权 + CORS + 租户中间件）。
4. 调用 `app.handle().httpd().listen("api", port, router)`，端口从 `17820` 起逐个尝试。
5. 把 `{base_url, token, tenant_id}` 存入 managed state；`api_config` 命令只做这件事。
6. 前端启动调用 `invoke("api_config")`，之后所有业务请求只走 HTTP。
7. 退出时调用 `httpd().stop_service("api")`，等待服务停止。

独立部署形态：

- `crates/backend` 编译出 `server` 二进制，直接用 `axum::serve` 托管同一个 `Router`；
- 前端把 `base_url` 指向远端，并接入登录流程；`tenant_id` 改由认证声明提供；
- 服务器模式还需要 token 签发、TLS、CORS 与凭证存储，不能只改 API 地址；
- Tauri 外壳可以完全移除（浏览器/PWA 也能用）。

### 2.2 采用 `tauri-plugin-httpd`

| 项 | 说明 |
|---|---|
| 选型 | `tauri-plugin-httpd` v0.1.0（MIT） |
| 底层 | axum ^0.8.9、tauri ^2.11.0、tokio、tower-http |
| 能力 | 在 Tauri 进程内绑定 `127.0.0.1:<port>` 运行任意 Axum `Router`；另支持静态目录 |
| API | `app.httpd().listen(label, port, router)`、`stop_service(label)` |
| 体量 | 约 200 行 Rust，单版本，下载量低 |
| 风险 | 0.1.0、文档少、无登记仓库；核心代码短，必要时 vendor |

使用方式（`src-tauri/src/httpd.rs`）：

```rust
pub async fn start(app: &AppHandle, router: Router) -> Result<u16, String> {
    for port in 17820..17840 {
        match app.httpd().listen("api", port, router.clone()).await {
            Ok(()) => return Ok(port),
            Err(_) => continue, // 端口占用，换下一个
        }
    }
    Err("no free port in 17820-17839".into())
}
```

退出：

```rust
.run(|app, event| {
    if let RunEvent::ExitRequested { .. } = event {
        let _ = app.httpd().stop_service("api");
    }
})
```

插件不提供的部分，由我们自己补：

| 缺口 | 方案 |
|---|---|
| 随机端口 | 插件只接受固定端口；从 17820 起逐个 `listen` 重试，记录成功端口 |
| 鉴权 | 在 `Router` 上挂 Bearer token 中间件 |
| CORS | 在 `Router` 上挂 `tower-http::cors` 白名单 |
| 启动就绪 | `listen` 在 `setup` 中 `block_on` 完成（毫秒级），绑定成功后窗口才加载 |
| 优雅关闭 | `RunEvent::ExitRequested` 调 `stop_service("api")` |
| 版本风险 | 锁定 `=0.1.0`；若上游停滞，将 200 行 vendor 到 `src-tauri/src/vendor/httpd/` |

注意：插件的 JS 包只提供 `getServices` / `stopService` / `listenStatic`，**不代理业务请求**。业务请求由前端直接 `fetch` 到 `http://127.0.0.1:<port>`；`listen` 在 Rust 侧调用，不需要额外的 JS 权限。

其他插件对比：

| 插件 | 原理 | 结论 |
|---|---|---|
| `tauri-plugin-axum` | 自定义协议（`axum://localhost`） | 不支持流式，V1.1 不可用 |
| `tauri-plugin-localhost` | 静态资源 localhost | 不能挂 Router |
| `tauri-plugin-http` | HTTP 客户端 | 不是服务器 |

### 2.3 硬性边界：所有业务走 HTTP

| 层 | 允许 | 禁止 |
|---|---|---|
| Vue (`src/`) | `fetch` 调 `/api/*`；`invoke("api_config")` | 调 `invoke` 做业务；访问 SQLite；拼 SQL |
| Tauri (`src-tauri/`) | 初始化插件、选端口、`api_config`、窗口/平台能力 | 写业务规则、读写数据库、返回业务数据 |
| 后端 (`crates/backend/`) | 全部业务、SQL、事务、租户、执行 | `use tauri::*`；依赖 `src-tauri` |

强制执行（CI）：

1. `cargo tree -p task-board-backend --prefix none | grep -q '^tauri '` 必须失败。
2. `rg "invoke\\(" src --glob '!src/platform/**'` 必须无结果；`api_config` 封装在 `src/platform/tauri.ts`。
3. `rg "sqlite|rusqlite|sqlx" src` 必须无结果。
4. `src-tauri/` 中不出现 `sqlx` 查询与业务函数。

拆分路径：

```
桌面：Vue ──> httpd(plugin) ──> backend Router ──> SQLite
服务器：Vue ──> axum::serve ──> backend Router ──> Postgres/SQLite
```

同一份 `Router`、同一套 DTO；差异只在传输托管与认证实现。

## 3. 技术选型

| 层 | 选型 | 理由 |
|---|---|---|
| 桌面壳 | Tauri 2 | 已有基线；安装包小 |
| HTTP 宿主 | `tauri-plugin-httpd` 0.1.0 | 用户指定插件形式；托管 Axum Router |
| 前端 | Vue 3 + TypeScript + Vite | 项目现状 |
| 服务端状态 | `@tanstack/vue-query` | 缓存、失效、乐观更新、重试 |
| UI 状态 | Pinia | 面板、草稿、筛选、隐藏列 |
| 校验 | zod | 响应宽松解析；与 TS 类型同源 |
| 后端 | Axum 0.8 + Tokio | 轻量、类型安全、可独立部署 |
| 数据访问 | sqlx（SQLite） | 连接池、迁移、事务 |
| 序列化 | serde / serde_json | 标准 |
| ID | UUID v7 | 时间有序；后端生成 |
| 租户 | `tenant_id` + `X-Tenant-ID` | 单租户运行，结构预留多租户 |
| 时间 | `time` | RFC 3339；日期单独 `YYYY-MM-DD` |
| 日志 | tracing + tracing-subscriber | 结构化日志、request id、tenant id |
| 拖拽 | `vue-draggable-plus` | SortableJS 封装 |
| 子进程（V1.1） | `tokio::process` | 复用 Tauri 的 tokio |
| 流式（V1.1） | `axum::response::sse` | 标准 SSE |
| Git（V1.1） | 系统 `git` | 尊重用户配置与凭据 |

`crates/backend` 不得依赖 `tauri`；`src-tauri` 只依赖 `backend` 的 `router()` 与配置类型。

### 3.1 sqlx 查询方式

MVP 使用运行时校验查询（`sqlx::query_as` + 显式结构体），避免构建期依赖 `DATABASE_URL`；用集成测试覆盖漂移。

## 4. 仓库结构

```
task-board/
├── Cargo.toml                     # [workspace] members = ["crates/backend", "src-tauri"]
├── crates/
│   └── backend/
│       ├── Cargo.toml             # 不得依赖 tauri
│       ├── migrations/
│       │   ├── 0001_init.sql
│       │   └── NNNN_<feature>.sql  # 按实际合并顺序追加，禁止插入已发布编号
│       └── src/
│           ├── lib.rs             # router(state) -> Router; serve(config)
│           ├── main.rs            # 独立 server 二进制
│           ├── platform/
│           │   ├── config.rs
│           │   ├── db.rs
│           │   ├── error.rs
│           │   ├── auth.rs        # Bearer token / 未来的 JWT
│           │   ├── tenant.rs      # TenantId、中间件、作用域
│           │   └── position.rs
│           ├── modules/
│           │   ├── issues/{mod,api,service,repo,dto}.rs
│           │   ├── labels/...
│           │   └── meta/...
│           └── agent/             # V1.1
│               ├── mod.rs
│               ├── runtime.rs
│               ├── claude.rs
│               ├── worktree.rs
│               ├── service.rs
│               └── api.rs
├── src-tauri/
│   ├── Cargo.toml                 # tauri + tauri-plugin-httpd + backend
│   └── src/
│       ├── lib.rs                 # 插件初始化、setup、退出
│       ├── httpd.rs               # 端口选择、listen、stop
│       ├── api_config.rs          # 唯一的业务相关 command
│       └── state.rs
├── src/
│   ├── platform/tauri.ts          # 唯一允许 invoke 的地方
│   ├── api/{client,config,errors,schemas,keys,issues,labels,meta,events}.ts
│   ├── features/{board,issue,runs,settings}/
│   ├── stores/
│   ├── components/
│   ├── router/
│   └── styles/
└── docs/
```

## 5. 后端设计

### 5.1 模块与分层

| 层 | 可以做 | 不可以做 |
|---|---|---|
| `api` | 解析请求、鉴权、租户提取、DTO 映射 | 写 SQL、跨表事务 |
| `service` | 业务规则、事务、编号、排序、租户校验 | 依赖 axum 类型 |
| `repo` | SQL 与行映射；**每个方法必须接收 `TenantId`** | 无租户参数的查询 |
| `dto` | 请求/响应结构 | 数据库访问 |
| `platform` | 连接池、配置、错误、租户、通用算法 | 业务规则 |

### 5.2 AppState

```rust
pub struct AppState {
    pub pool: SqlitePool,
    pub token: Arc<String>,
    pub local_tenant: TenantId,
    pub write_lock: Arc<tokio::sync::Mutex<()>>,
    pub events: EventBus,       // V1.1
    pub runner: Arc<Runner>,    // V1.1
}
```

### 5.3 错误模型

```json
{
  "error": {
    "code": "validation_failed",
    "message": "标题不能为空",
    "fields": { "title": "required" },
    "request_id": "01JC..."
  }
}
```

| HTTP | code | 场景 |
|---|---|---|
| 400 | `bad_request` / `tenant_required` | JSON 错误 / 缺少租户头 |
| 401 | `unauthorized` | 缺少/错误 token |
| 404 | `not_found` | 任务、标签或租户不存在；跨租户访问也返回 404 |
| 409 | `position_conflict` / `run_already_active` | 移动冲突 / 重复触发 |
| 422 | `validation_failed` | 字段校验失败 |
| 500 | `internal` | 未预期错误 |

### 5.4 中间件顺序

```
Recover → TraceLayer → RequestId → CORS → Auth → Tenant → Router
```

- `Recover` 放最外层，兜住 handler 与中间件 panic。
- `Auth`：本地模式校验 Bearer token；服务器模式校验 JWT/session。
- `Tenant`：解析并验证租户，写入 request extensions。
- `/api/health` 豁免 Auth 与 Tenant。

### 5.5 数据库连接

```rust
SqliteConnectOptions::new()
    .filename(path)
    .create_if_missing(true)
    .journal_mode(SqliteJournalMode::Wal)
    .synchronous(SqliteSynchronous::Normal)
    .foreign_keys(true)
    .busy_timeout(Duration::from_secs(5))
```

- `max_connections(5)`；写操作持有 `write_lock`。
- 写事务显式 `BEGIN IMMEDIATE`。
- 启动时 `sqlx::migrate!`；迁移前用 SQLite Backup API 或 `VACUUM INTO` 做一致性备份，不能用 `cp` 直接复制主库文件。
- 备份文件带时间戳保留多份，备份后执行 `PRAGMA integrity_check`；迁移失败时按备份恢复，并保留恢复演练脚本。

### 5.6 编号分配（按租户）

```sql
UPDATE issue_number_counter
SET next_number = next_number + 1
WHERE tenant_id = ?1
RETURNING next_number - 1;
```

首次使用时插入 `(tenant_id, 1)`；编号只在租户内唯一。

### 5.7 位置算法（按租户 + 状态）

移动请求：

```json
{ "status": "in_progress", "before_id": "uuid-a", "after_id": "uuid-b" }
```

- 邻居查询必须带 `tenant_id` 与目标 `status`。
- 步长 1024；顶部 `after - 1024`、底部 `before + 1024`、中间取中点。
- 空列初始 position 为 1024；`before_id` 与 `after_id` 同时为 `null` 表示空列。
- `before_id` 与 `after_id` 指向同一任务、或指向被移动任务自身时返回 422。
- 同一 `issue_id` 的重复 move 请求必须幂等；可用 `expected_status` 或 `revision` 拒绝过期请求。
- 锚点属于其他租户或不存在都返回 404，不泄露资源是否存在。
- 差值 `< 1e-3` 时对该租户该列整体重排，返回 `sibling_updates`。
- 全部在 `BEGIN IMMEDIATE` 内完成，并递增 `issue.revision`。

### 5.8 事务边界

同一事务内完成：

1. 创建任务 + 分配租户内编号。
2. 移动任务 + 可能的整列重排；`status` 只能通过这条路径修改。
3. 编辑任务字段（不含 `status`），递增 `revision`。
4. 归档任务，递增 `revision`。
5. V1.1：创建 run + 状态变更 + 评论；回写前校验 issue 仍为 `in_progress` 且 `archived_at IS NULL`。

`PATCH /api/issues/{id}` 不接收 `status`；如果收到必须返回 422。详情面板的状态下拉内部调用 move，而不是 PATCH。

### 5.9 启动与关闭

- Tauri：`setup` → 建目录 → DB → 迁移/种子 → token/租户 → 构建 Router → `httpd().listen`。
- 独立：`main` → 读环境 → 同样构建 → `axum::serve`。
- 关闭：`stop_service("api")`；独立模式用 `with_graceful_shutdown`。
- 单实例：`tauri-plugin-single-instance`。

### 5.10 租户隔离（从第一天开始）

**数据层**

- 每张业务表都有 `tenant_id TEXT NOT NULL REFERENCES tenant(id)`。
- 所有唯一约束包含租户：`(tenant_id, number)`、`(tenant_id, name)`。
- 所有索引以 `tenant_id` 开头：`(tenant_id, status, position)`。
- 被关联的实体提供 `UNIQUE (tenant_id, id)`；关联表使用 `(tenant_id, issue_id)`、`(tenant_id, label_id)` 等复合外键，避免应用层漏校验时写出跨租户关联。
- `status_def` 是系统级配置表，不带租户；租户自定义状态是后续版本。

**代码层**

```rust
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TenantId(pub Uuid);
```

- 每个 `repo` 方法签名必须包含 `tenant: TenantId`。
- 服务层从 `TenantContext` 提取，不从请求体读取。
- 任何返回列表的查询都带 `WHERE tenant_id = ?`。
- 跨租户访问统一返回 404，不泄露资源是否存在。

**请求层**

- 本地模式：`X-Tenant-ID` 头；Tauri 通过 `api_config` 注入本地租户，前端自动携带。
- 服务器模式：租户来自认证声明（JWT claim 或 session）；`X-Tenant-ID` 只能用于校验一致性，**不能作为授权依据**。
- 缺失租户：`400 tenant_required`；不存在：`404 tenant_not_found`。

**测试**

- 每个资源至少一条“跨租户 404”测试。
- 每个关联表至少一条“跨租户关联被数据库拒绝”测试。
- 缺少 `X-Tenant-ID` 时所有业务端点返回 400。
- 迁移从第一版就带 `tenant_id`，禁止后续 backfill。

## 6. 前端设计

### 6.1 状态归属

| 数据 | 归属 | 说明 |
|---|---|---|
| meta | Vue Query | 含租户信息、状态、优先级 |
| issues | Vue Query | 服务端状态唯一副本 |
| issue 详情 | Vue Query | 由列表缓存派生 |
| labels | Vue Query | 低频 |
| runs / events（V1.1） | Vue Query + SSE | 增量写入缓存 |
| 打开的面板 | Pinia | UI 状态 |
| 筛选 / 隐藏列 / 保存视图 | Pinia + URL/localStorage | 用户偏好；保存视图不建服务端表 |
| 草稿 | 组件本地 | 不进入服务端状态 |

禁止把 issue/run 对象复制进 Pinia。

### 6.2 API 客户端

```ts
export type ApiConfig = {
  baseUrl: string;
  token: string;
  tenantId: string;
};
```

- 桌面：`invoke("api_config")`（唯一允许的业务相关 invoke）。
- Web/开发：`VITE_API_URL`、`VITE_API_TOKEN`、`VITE_TENANT_ID`。
- 远程模式：登录响应或 `/api/meta` 返回 `tenant_id`；服务端以认证声明为准，`X-Tenant-ID` 仅用于一致性校验。
- 每个请求注入：
  - `Authorization: Bearer <token>`
  - `X-Tenant-ID: <tenantId>`
  - `X-Request-Id: <uuid>`
- 响应统一 `safeParse`；失败降级并记录，不白屏。

### 6.3 Query keys

```ts
export const keys = {
  meta: (tenantId: string) => ["meta", tenantId] as const,
  issues: (tenantId: string, filters: IssueFilters) =>
    ["issues", tenantId, filters] as const,
  issue: (tenantId: string, id: string) => ["issue", tenantId, id] as const,
  labels: (tenantId: string) => ["labels", tenantId] as const,
  runs: (tenantId: string, issueId: string) => ["runs", tenantId, issueId] as const,
  run: (tenantId: string, id: string) => ["run", tenantId, id] as const,
};
```

租户进 key，为未来切换租户/多窗口做准备。

### 6.4 拖拽与乐观更新

1. 计算目标 `status`、`before_id`、`after_id`，并带上当前 `revision` 或 `expected_status`。
2. `onMutate`：快照 + 本地更新。
3. `POST /api/issues/{id}/move`（自动带租户头）。
4. 成功：覆盖 `issue` + `sibling_updates`。
5. 失败：回滚 + 提示 + 刷新该列。
6. 同一 issue 串行化移动请求。

### 6.5 详情侧栏

- `openIssueId` 控制；可选 `/issue/:id` 深链。
- 500ms 防抖 `PATCH`；关闭前 flush。
- 状态下拉不调用 PATCH，内部调用 `POST /api/issues/{id}/move`。
- 422 保留输入；失败回滚到上次保存值。

### 6.6 错误与空态

- 全局横幅：健康检查失败 / 租户缺失 / issues 查询连续失败。
- 空看板：引导文案 + 新建。
- 列级错误不影响其他列。

### 6.7 Tauri 调用白名单

```ts
// src/platform/tauri.ts
import { invoke } from "@tauri-apps/api/core";
export const getApiConfig = () => invoke<ApiConfig>("api_config");
```

- `invoke` 只允许出现在 `src/platform/tauri.ts`。
- 其他任何业务调用走 `apiFetch`。
- ESLint `no-restricted-syntax` 或 CI `rg` 强制。

## 7. API 设计（MVP）

### 7.1 通用约定

- 前缀 `/api`；JSON；`snake_case`。
- 请求头：
  - `Authorization: Bearer <token>`（`/api/health` 豁免）
  - `X-Tenant-ID: <uuid>`（`/api/health` 豁免）
  - `X-Request-Id: <uuid>`（可选，服务端生成兜底）
- 时间戳 RFC 3339 UTC；日期 `YYYY-MM-DD`。

### 7.2 接口清单

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/health` | 健康检查 |
| GET | `/api/meta` | 租户信息、状态、优先级 |
| GET | `/api/issues` | 列表；`include_archived`、`status`、`priority`、`label_id`、`q`、`limit`、`offset` |
| POST | `/api/issues` | 新建 |
| GET | `/api/issues/{id}` | 详情 |
| PATCH | `/api/issues/{id}` | 局部更新；**不接收 `status`**，状态变更走 move |
| DELETE | `/api/issues/{id}` | 归档 |
| POST | `/api/issues/{id}/move` | 状态 + 位置 |
| GET | `/api/labels` | 标签列表 |
| POST | `/api/labels` | 新建标签 |
| PATCH | `/api/labels/{id}` | 更新标签 |
| DELETE | `/api/labels/{id}` | 删除标签 |

### 7.3 示例

`GET /api/issues`：

```json
{
  "items": [
    {
      "id": "01930f3e-...",
      "tenant_id": "00000000-0000-0000-0000-000000000001",
      "number": 12,
      "title": "登录页支持回车提交",
      "description": "…",
      "status": "todo",
      "priority": "high",
      "due_date": "2026-12-01",
      "position": 2048.0,
      "revision": 0,
      "labels": [{ "id": "…", "name": "bug", "color": "#ef4444" }],
      "archived_at": null,
      "created_at": "2026-11-27T05:00:00Z",
      "updated_at": "2026-11-27T05:00:00Z"
    }
  ],
  "total": 1
}
```

`POST /api/issues/{id}/move`：

```json
{ "status": "in_progress", "before_id": null, "after_id": "01930f3e-..." }
```

响应：

```json
{
  "issue": { "…": "更新后的完整任务" },
  "sibling_updates": [{ "id": "01930f3e-...", "position": 2048.0 }]
}
```

### 7.4 校验规则

| 字段 | 规则 |
|---|---|
| `title` | 必填，trim 后 1–200 字符 |
| `description` | 可选，最长 20,000 字符 |
| `status` | 只在 move 中接收；PATCH 收到 `status` 返回 422 |
| `priority` | `urgent/high/medium/low/none` |
| `due_date` | `YYYY-MM-DD` 的真实日期或 null；格式与真实日期都要校验 |
| `before_id` / `after_id` | 同租户、同目标状态；二者不能相同；不能指向被移动任务自身 |
| `expected_revision` | 可选；用于 PATCH/move 的乐观并发校验，不匹配返回 409 |
| `label.name` / `label.color` | 名称 1–40 字符；颜色 `#RRGGBB` |
| 请求体 | 上限 1 MiB；PATCH 字段缺失表示不修改，显式 `null` 表示清空可空字段 |

## 8. 智能体执行设计（V1.1）

> 不在 MVP 范围。需求见[需求文档 §13](kanban-requirements.md#13-后续版本-v11本地-claude-code-执行需求摘要)，任务见 [V1.1 实现文档](implementation/V1.1/README.md)。
> 可运行参考实现：[docs/examples/claude-cli-axum](examples/claude-cli-axum/README.md)。

### 8.1 范围

**做**：卡片触发一次本地 `claude` 运行；流式日志；git worktree 隔离；取消、超时、并发队列；结束后自动评论并推进状态。

**不做**：云端沙箱、多 runtime、远程执行机、MCP 配置管理、审批 UI、多租户调度。

### 8.2 组件与职责

```
Trigger (POST /api/issues/{id}/run)
   │
   ▼
RunService ── insert run(queued, tenant_id) ──▶ SQLite
   │                                              ▲
   │ enqueue                                      │ 状态/事件
   ▼                                              │
Runner (tokio task + Semaphore) ──────────────────┘
   ├─ WorktreeManager: <app_data>/tenants/<tenant>/worktrees/<run>
   ├─ ClaudeCodeRuntime: spawn claude, parse NDJSON
   ├─ EventSink: run_event + broadcast
   └─ finalize: 评论 + 状态回写 + 清理
```

`Runtime` 契约：

```rust
#[async_trait]
pub trait Runtime: Send + Sync + 'static {
    fn id(&self) -> &'static str;
    async fn probe(&self) -> Result<RuntimeInfo, RunError>;
    async fn run(&self, ctx: RunContext, sink: EventSink) -> Result<RunOutcome, RunError>;
    async fn cancel(&self, run_id: &str) -> Result<(), RunError>;
}
```

### 8.3 数据模型（agent 迁移，全部带租户）

> 迁移编号按实际合并顺序追加；`issue_comment` 由 M4-02 先行定义，V1.1 只引用，不重复建表。

```sql
CREATE TABLE agent (
  id              TEXT PRIMARY KEY,
  tenant_id       TEXT NOT NULL REFERENCES tenant(id),
  name            TEXT NOT NULL,
  runtime         TEXT NOT NULL DEFAULT 'claude-code',
  model           TEXT,
  repo_path       TEXT NOT NULL,
  permission_mode TEXT NOT NULL DEFAULT 'acceptEdits'
                  CHECK (permission_mode IN ('plan','acceptEdits','dontAsk')),
  max_turns       INTEGER,
  timeout_secs    INTEGER NOT NULL DEFAULT 1800,
  concurrency     INTEGER NOT NULL DEFAULT 1 CHECK (concurrency BETWEEN 1 AND 4),
  max_budget_usd  REAL,
  enabled         INTEGER NOT NULL DEFAULT 1,
  created_at      TEXT NOT NULL,
  updated_at      TEXT NOT NULL,
  UNIQUE (tenant_id, id)
);
CREATE INDEX ix_agent_tenant ON agent(tenant_id, enabled);

CREATE TABLE run (
  id                  TEXT PRIMARY KEY,
  tenant_id           TEXT NOT NULL REFERENCES tenant(id),
  issue_id            TEXT NOT NULL,
  agent_id            TEXT NOT NULL,
  status              TEXT NOT NULL
                      CHECK (status IN ('queued','running','succeeded','failed','cancelled')),
  prompt              TEXT NOT NULL,
  session_id          TEXT,
  previous_status     TEXT,
  issue_revision      INTEGER NOT NULL,
  worktree_path       TEXT,
  branch              TEXT,
  exit_code           INTEGER,
  error_code          TEXT,
  error_message       TEXT,
  cost_usd            REAL,
  cancel_requested_at TEXT,
  started_at          TEXT,
  ended_at            TEXT,
  created_at          TEXT NOT NULL,
  updated_at          TEXT NOT NULL,
  UNIQUE (tenant_id, id),
  FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY (tenant_id, agent_id) REFERENCES agent(tenant_id, id)
);
CREATE INDEX ix_run_issue ON run(tenant_id, issue_id, created_at DESC);
CREATE INDEX ix_run_queue ON run(tenant_id, status, created_at);
CREATE UNIQUE INDEX ux_run_active_issue ON run(tenant_id, issue_id)
  WHERE status IN ('queued','running');

CREATE TABLE run_event (
  tenant_id  TEXT NOT NULL REFERENCES tenant(id),
  run_id     TEXT NOT NULL,
  seq        INTEGER NOT NULL,
  kind       TEXT NOT NULL,
  payload    TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (tenant_id, run_id, seq),
  FOREIGN KEY (tenant_id, run_id) REFERENCES run(tenant_id, id) ON DELETE CASCADE
);

-- issue_comment 由 M4-02 定义，V1.1 只写入 author_type='agent'/'system' 的评论。
-- 字段：id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata, created_at, updated_at
-- 外键：(tenant_id, issue_id) -> issue(tenant_id, id)

-- 实现取舍：不在 issue 上重复保存 assignee_kind/assignee_id。
-- 每次运行的执行者由 run.agent_id 唯一记录，避免同一任务多次运行时覆盖历史；
-- 需要“当前指派”时可由最新 run 派生。
```

- `previous_status` 在 run 真正开始时写入，排队阶段可为空；多次运行互不覆盖。
- `issue_revision` 在触发时先写当前值，run 进入 `running` 后更新为置 `in_progress` 后的 revision，作为审计快照；finalize 的可写性判定用 `issue.status='in_progress'` 且 `archived_at IS NULL`，避免用户改标题等非状态字段时误判冲突。
- `run.prompt` 会包含任务描述，按敏感数据保存：限制文件/数据库权限、设置保留期限，必要时加密或只存摘要。
- 唯一活跃 run 索引包含 `tenant_id`。
- `run_event` 主键包含租户，回放查询天然隔离。
- 评论表由 M4-02 唯一拥有；V1.1 不重复建表，只写 agent/system 评论。

### 8.4 配置与探测

| 字段 | 说明 |
|---|---|
| `name` | 智能体名称 |
| `runtime` | 固定 `claude-code` |
| `model` | 可选 |
| `repo_path` | 必须存在且是 git 仓库 |
| `permission_mode` | `plan` / `acceptEdits` / `dontAsk` |
| `max_turns` / `timeout_secs` / `concurrency` / `max_budget_usd` | 运行限制；预算为空表示不设上限 |

探测：解析 CLI 绝对路径 → `claude --version`（3s 超时）→ 版本。登录状态不猜测；“测试连接”由用户主动触发 `--max-turns 1 --max-budget-usd 0.01`。探测失败不允许创建 `queued` run。

### 8.5 触发、队列与并发

```
POST /api/issues/{id}/run { agent_id }
  ├─ 校验租户、agent、issue
  ├─ probe 可用
  ├─ BEGIN IMMEDIATE
  ├─ 检查 ux_run_active_issue(tenant_id, issue_id)
  ├─ INSERT run(queued, tenant_id, issue_revision = issue.revision)
  ├─ 不修改 issue.status（排队只显示徽标）
  └─ COMMIT → 入队 → 202

Runner 取得 permit
  ├─ 重新读取 issue
  ├─ previous_status = issue.status
  ├─ issue → in_progress（CAS，递增 revision）
  ├─ run.issue_revision = 更新后的 issue.revision
  └─ run → running
```

- 排队中的 run 不改变任务状态；真正开始执行时才进入 `in_progress`。
- 若排队期间用户已改状态，Runner 的 CAS 失败：run → `failed`，`error_code=issue_changed`，不启动子进程，只写评论说明。
- 取消排队中的 run 不需要恢复状态；取消运行中的 run 只在 issue 仍为 `in_progress` 且未归档时恢复 `previous_status`。
- 队列 FIFO；`run` 表是持久化真相。
- 每个 agent 一个 `Semaphore`（默认 1，上限 4）。
- 同一 issue 一个活跃 run；同一 `session_id` 不可并发。

### 8.6 执行流程

```
Runner 取出 run
  ├─ acquire permit
  ├─ worktree add <app_data>/tenants/<tenant>/worktrees/<run_id> -b agent/TASK-<n>-<slug>
  ├─ 拼 prompt
  ├─ spawn claude（cwd=worktree，进程组）
  ├─ NDJSON → run_event → 广播
  ├─ stderr 环形缓冲（尾部 200 行）
  └─ finalize
```

参数：

```bash
"$CLAUDE_BIN" -p "$PROMPT" \
  --output-format stream-json \
  --permission-mode "<agent.permission_mode>" \
  [--model <model>] [--max-turns <n>] [--max-budget-usd <n>] [--session-id <uuid>]
```

- 绝对路径；cwd 只允许 worktree；`bypassPermissions` 不暴露。
- `permission_mode` 必须来自 agent 配置，不能硬编码 `acceptEdits`。
- Prompt 默认走 `-p`；超过 32KB 走 stdin（需在目标 CLI 版本验证）。
- 过滤受控参数，避免破坏协议。

### 8.7 事件流与回放

| CLI `type` | `run_event.kind` | 提取 |
|---|---|---|
| `system` | `init` | session_id、模型、工具 |
| `assistant` | `assistant` | 文本、`tool_use` |
| `user` | `tool_result` | 工具返回摘要 |
| `stream_event` | `delta` | 增量文本 |
| `result` | `result` | `is_error`、usage、cost |
| stderr | `stderr` | 尾部 200 行 |

- 每 20 条或 50ms 批量写库；单 run 事件总量设上限（如 50,000 条），超出后丢弃低价值事件并记录告警。
- 未知事件原样保存，但写入前经过敏感信息过滤。
- 原始 stdout/stderr 存 `tenants/<tenant>/runs/<run_id>/`，权限 `0600`；按保留期限清理。
- 日志脱敏：`Authorization`、`*_TOKEN`、`*_KEY`、`ANTHROPIC_*`、常见密钥模式；tool_use 参数和 stderr 同样处理。
- SSE：`GET /api/events/stream`，事件 `snapshot` / `issue.updated` / `run.updated` / `run.log`。
- 前端用 `fetch` 读流（`EventSource` 不能带 Authorization 头）。
- 断线重连：`snapshot` + `GET /api/runs/{id}/events?after_seq=` 补齐。

### 8.8 状态机与自动评论

```
run:   queued ─▶ running ─┬─▶ succeeded
                          ├─▶ failed
                          └─▶ cancelled

issue: 原状态 ─(runner started)─▶ in_progress
       ├─(succeeded)─▶ in_review
       ├─(failed)────▶ blocked
       └─(cancelled)─▶ previous_status
```

- 永不自动进入 `done`。
- 评论与状态变更同事务，评论带 `tenant_id`。
- 成功：摘要 + 分支 + 改动持久化位置（commit 或 patch）+ 变更文件。
- 失败：error_code + stderr 尾部。
- 回写前校验 issue 仍为 `in_progress` 且 `archived_at IS NULL`；否则跳过状态回写并追加一条评论说明，不能覆盖用户在运行期间的操作。
- 取消时只在 issue 仍为 `in_progress` 且未归档时恢复 `previous_status`。

### 8.9 worktree 隔离与清理

```bash
git -C "$REPO" worktree add \
  -b "agent/TASK-<number>-<run-short>" \
  "<app_data>/tenants/<tenant>/worktrees/<run_id>" HEAD
```

- 放在应用数据目录、按租户隔离；不在仓库内部。
- 非 git 项目禁止运行。
- 清理策略：`keep_days`（默认 7）/ `on_success_delete` / `never`。
- 清理前必须由运行器 `git add -A && git commit`，或导出 `git diff` patch 并校验保存成功；未持久化的改动不得删除。
- `on_success_delete` 只在“改动已 commit 或 patch 已保存”时允许。
- 分支永不自动删除；启动时 `git worktree prune`。
- **边界**：worktree 只隔离 Git 工作树，不是文件系统沙箱；不承诺主工作区绝对不被访问。

### 8.10 取消、超时与恢复

- 取消排队中的 run：直接 `cancelled`，不修改 issue 状态。
- 取消运行中的 run：写 `cancel_requested_at` → 进程组 `SIGTERM` → 5s 后 `SIGKILL` → `wait()`；只有 issue 仍为 `in_progress` 且未归档时才恢复 `previous_status`。
- 超时等同取消，`error_code = timeout`。
- 退出/崩溃：`running` → `failed(interrupted)`，issue → `blocked`（仅当仍为 `in_progress` 且未归档）；`queued` 下次继续。
- 启动扫描残留 `running`；状态已变化时只写评论说明，不覆盖用户操作。

### 8.11 安全

- 环境变量采用显式 allowlist（`PATH`、`HOME`、`LANG`、必要的 `CLAUDE_*` 等）；不要用 `*_KEY`/`*_TOKEN` 这种宽匹配，否则会误删 `ANTHROPIC_API_KEY`/`ANTHROPIC_AUTH_TOKEN`，与保留登录态冲突。
- 必须保留的认证变量只传给子进程，不写入日志。
- 日志、`tool_use` 参数、stderr 统一按敏感信息规则脱敏；原始输出按保留期限清理。
- 不拼 shell；issue 文本作为独立 argv/stdin。
- 默认 `acceptEdits`；权限模式从 agent 配置传入；`bypassPermissions` 不暴露。
- 每次 `tool_use` 落审计事件。
- 运行文件权限 `0600`，目录 `0700`。
- **租户隔离**：run/agent/comment 全部带 `tenant_id`；worktree 与日志按租户分目录。

### 8.12 接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET/POST | `/api/agents` | 租户内配置 |
| PATCH/DELETE | `/api/agents/{id}` | 更新/删除（有活跃 run 时 409） |
| POST | `/api/agents/{id}/probe` | 探测 CLI |
| POST | `/api/agents/{id}/test` | 用户主动最小调用 |
| POST | `/api/issues/{id}/run` | 触发，202 |
| GET | `/api/runs?issue_id=&status=` | 运行历史 |
| GET | `/api/runs/{id}` | 详情 |
| POST | `/api/runs/{id}/cancel` | 取消（幂等） |
| GET | `/api/runs/{id}/events?after_seq=` | 事件回放 |
| GET | `/api/events/stream` | SSE |

所有端点同样需要 `Authorization` 与 `X-Tenant-ID`。

### 8.13 前端

- `RunButton` / `RunBadge` / `RunPanel` / `RunTimeline`。
- 时间线虚拟滚动；内存保留最近 2000 条。
- SSE 客户端指数退避重连；`snapshot` 覆盖缓存；`after_seq` 补齐。
- Query key 带 `tenantId`。
- 关闭再打开：状态与日志可恢复。

### 8.14 失败分类

`cli_not_found` / `not_authenticated` / `spawn_failed` / `worktree_failed` / `parse_error` / `resume_rejected` / `context_exhausted` / `timeout` / `cancelled` / `interrupted` / `issue_changed` / `exit_nonzero`。

`failed(interrupted)` 是简写：数据库里是 `status='failed'`、`error_code='interrupted'`。

### 8.15 测试

- 默认不调用真实 CLI；`fake-claude.sh` 覆盖成功/失败/挂起/超大输出/认证失败。
- 覆盖：重复触发 409、并发 FIFO、取消排队/运行、超时、启动恢复、CAS 冲突、worktree 清理前持久化、事件回放、SSE 重连。
- 每个 run 接口补“跨租户 404”。

### 8.16 风险与工作量

| 风险 | 应对 |
|---|---|
| CLI 版本漂移 | 宽松解析 + 原样保存 + fixture |
| `~/.claude` 不可写 | 探测可写性；提示 `CLAUDE_CONFIG_DIR` |
| Windows 进程树 | Job Object / `taskkill /T /F` |
| 日志膨胀 | 批量落库 + 2000 条上限 + 轮转 + 单 run 事件上限 |
| worktree 占磁盘 | 启动 GC + 磁盘阈值 + 清理策略 |
| 租户串数据 | 复合外键 + 所有查询带 `tenant_id`；跨租户测试 |

工作量：单人 4–6 周（MVP 完成后）。

### 8.17 与 MVP 的兼容边界

- 看板接口不变；新增 `/api/agents`、`/api/runs`、`/api/events/stream`。
- `issue` 不新增列；执行者由 `run.agent_id` 记录，V1.1 表全部带 `tenant_id`。
- `agent/` 不被 `modules/` 反向依赖；关闭 V1.1 仍可编译运行。

## 9. 数据模型（MVP）

```sql
CREATE TABLE tenant (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    created_at TEXT NOT NULL
);
-- 本地单租户种子
INSERT INTO tenant (id, name, created_at)
VALUES ('00000000-0000-0000-0000-000000000001', 'Local', '2026-11-27T00:00:00Z');

CREATE TABLE status_def (
    key       TEXT PRIMARY KEY,
    name      TEXT NOT NULL,
    color     TEXT NOT NULL,
    category  TEXT NOT NULL CHECK (category IN ('unstarted','started','done','closed')),
    position  INTEGER NOT NULL UNIQUE,
    is_system INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE issue (
    id          TEXT PRIMARY KEY,
    tenant_id   TEXT NOT NULL REFERENCES tenant(id),
    number      INTEGER NOT NULL,
    title       TEXT NOT NULL CHECK (length(trim(title)) BETWEEN 1 AND 200),
    description TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL REFERENCES status_def(key),
    priority    TEXT NOT NULL DEFAULT 'none'
                CHECK (priority IN ('urgent','high','medium','low','none')),
    due_date    TEXT CHECK (due_date IS NULL OR due_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    position    REAL NOT NULL,
    revision    INTEGER NOT NULL DEFAULT 0,
    archived_at TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    UNIQUE (tenant_id, number),
    UNIQUE (tenant_id, id)
);

CREATE INDEX issue_board_idx ON issue (tenant_id, status, position)
    WHERE archived_at IS NULL;
CREATE INDEX issue_due_idx ON issue (tenant_id, due_date)
    WHERE archived_at IS NULL;

CREATE TABLE label (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenant(id),
    name       TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 40),
    color      TEXT NOT NULL CHECK (color GLOB '#[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]'),
    created_at TEXT NOT NULL,
    UNIQUE (tenant_id, name),
    UNIQUE (tenant_id, id)
);

CREATE TABLE issue_label (
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    issue_id  TEXT NOT NULL,
    label_id  TEXT NOT NULL,
    PRIMARY KEY (tenant_id, issue_id, label_id),
    FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, label_id) REFERENCES label(tenant_id, id) ON DELETE CASCADE
);

CREATE TABLE issue_number_counter (
    tenant_id   TEXT PRIMARY KEY REFERENCES tenant(id),
    next_number INTEGER NOT NULL
);
```

状态种子（系统级，不带租户）：

```sql
INSERT INTO status_def (key, name, color, category, position) VALUES
  ('backlog',     '待办池', '#94a3b8', 'unstarted', 1),
  ('todo',        '待开始', '#64748b', 'unstarted', 2),
  ('in_progress', '进行中', '#3b82f6', 'started',   3),
  ('in_review',   '待验收', '#f59e0b', 'started',   4),
  ('done',        '已完成', '#22c55e', 'done',      5),
  ('blocked',     '阻塞',   '#ef4444', 'started',   6),
  ('cancelled',   '已取消', '#6b7280', 'closed',    7);
```

说明：

- `tenant_id` 从第一张表开始，禁止后续 backfill。
- `status_def` 是系统配置；租户自定义状态属于后续版本。
- 外键与级联删除保留：SQLite 单写者、迁移简单。
- `position` 在 `(tenant_id, status)` 内比较。
- `due_date` 的 GLOB 只做格式兜底；`2026-99-99` 这类值由 service 按真实日期拒绝。
- `revision` 每次成功写入递增；并发 PATCH/move 用它做 CAS。
- 关联表使用 `(tenant_id, issue_id)` / `(tenant_id, label_id)` 复合外键，避免跨租户关联。
- 保存视图不建服务端表，存 localStorage；后续表（`project`、`issue_comment`、`issue_activity`、`parent_id`）由对应实施文档定义。`issue_comment` 的唯一 owner 是 M4-02；`project` 尚无文档，v0.3 落地时新增。

## 10. 关键流程（MVP）

### 10.1 启动

```
Tauri setup
  ├─ 解析 app_data_dir
  ├─ 打开 SQLite（WAL / FK / busy_timeout）
  ├─ 一致性备份（Backup API / VACUUM INTO）→ backups/db-<timestamp>.bak
  ├─ PRAGMA integrity_check
  ├─ sqlx::migrate!
  ├─ 种子：tenant + status_def
  ├─ 生成 token；读取本地 tenant_id
  ├─ backend::router(state) → Router
  ├─ 尝试 httpd().listen("api", 17820..17839, router)
  ├─ 存入 ApiConfig { base_url, token, tenant_id }
  └─ 窗口加载
前端
  ├─ invoke("api_config")
  ├─ GET /api/meta
  └─ GET /api/issues（带 Authorization + X-Tenant-ID）
```

### 10.2 拖拽移动

```
用户松手
  ├─ 计算 status/before_id/after_id
  ├─ 乐观更新
  ├─ POST /api/issues/{id}/move（带租户头）
  │    ├─ 鉴权 + 租户校验
  │    ├─ BEGIN IMMEDIATE
  │    ├─ 租户内邻居 → position
  │    ├─ UPDATE issue
  │    └─ COMMIT + sibling_updates
  ├─ 成功覆盖缓存
  └─ 失败回滚 + 刷新该列
```

### 10.3 编辑自动保存

```
输入 → draft
  ├─ 500ms 防抖
  ├─ PATCH /api/issues/{id}
  ├─ 422：字段错误；保留输入
  └─ 失败：回滚 + 提示
```

### 10.4 后端不可用

```
请求失败
  ├─ 查询 error
  ├─ 顶部横幅 + 重试
  ├─ 保留最后成功缓存（只读）
  └─ 重试成功恢复
```

## 11. 与 Multica 的对应关系

### 11.1 借鉴

| Multica | 本项目 |
|---|---|
| `router → middleware → handler → service → sqlc` | `router → layers → api → service → repo(sqlx)` |
| 稳定机器码错误结构 | `{error:{code,message,fields,request_id}}` |
| `MoveIssueRequest { status, before_id, after_id }` | 完全沿用 |
| 数据库为最终状态 | 相同；SSE 只做增量投影 |
| TanStack Query / Zustand 分工 | Vue Query / Pinia |
| zod 边界校验 + 降级 | `safeParse` + 降级 + 日志 |
| `workspace_id` 作用域 | `tenant_id` 作用域（单租户运行） |
| Run 一等实体、worktree、状态回写 | V1.1 的 `run` / `agent` / worktree |
| 进程组终止、事件落库 | V1.1 取消与 `run_event` |

### 11.2 放弃

多租户 UI、PostgreSQL/Redis、daemon、31 个 CLI 适配、席位计费、780 个迁移、编译期 sqlc。

### 11.3 与 CLI 示例的关系

`docs/examples/claude-cli-axum` 是 V1.1 的可运行参考；本项目把它产品化：持久化、队列、并发、取消、worktree 生命周期、SSE、前端运行面板，并保留其安全约束。

## 12. 安全设计

1. **只绑回环**：插件绑定 `127.0.0.1`。
2. **本地 token**：启动生成，只注入 WebView 内存。
3. **CORS 白名单**：Tauri 与开发地址。
4. **CSP**：生产环境至少 `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; object-src 'none'; frame-src 'none'; connect-src 'self' http://127.0.0.1:*`；开发环境单独配置 `devCsp` 允许 Vite HMR。不能保留 `csp: null`。
5. **SQL 参数化**：禁止拼接。
6. **日志脱敏**：不记录 token、完整描述；`run.prompt` 会保存任务描述，按敏感数据保护（权限 0600、保留期限，必要时加密）；记录 tenant id。
7. **租户隔离**：
   - 本地模式信任 `X-Tenant-ID`（仅一个租户，风险可控）；
   - 服务器模式必须从认证声明取租户，头只用于一致性校验；
   - 跨租户统一 404。
8. **Tauri 边界**：`src-tauri` 不承载业务；`backend` 不依赖 tauri。

## 13. 性能设计

| 场景 | 目标 | 手段 |
|---|---|---|
| 首屏（1000 任务） | < 500ms | `(tenant_id, status, position)` 索引；无 N+1 |
| 拖拽 | 60fps | 乐观更新；只移动 DOM |
| 保存 | P95 < 150ms | 单行 UPDATE；WAL |
| 启动 | < 3s | 迁移幂等；meta/issues 并行 |
| 插件开销 | 可忽略 | 同进程 Axum，仅多一次 TCP 回环 |
| 运行日志（V1.1） | 不阻塞看板 | 批量落库 + 虚拟滚动 + 2000 条上限 |

标签用两条 SQL 批量取，避免 N+1；单列超过 500 卡片再加虚拟滚动。

## 14. 可观测性

- 请求日志：`tenant_id`、`request_id`、method、path、status、duration。
- 慢查询 > 100ms 记录 SQL 摘要（参数脱敏）。
- 前端记录 `code/status/request_id`；schema 降级记录端点。
- V1.1：run 记录 `tenant_id/run_id/issue_id/agent_id/耗时/退出码/cost`。
- 日志按天滚动保留 7 天；运行原始输出按租户分目录。

## 15. 测试策略

| 层 | 工具 | 覆盖 |
|---|---|---|
| position | `cargo test` | 顶部/底部/中间/间隙耗尽/空列 |
| repo | `cargo test` + 临时 DB | 迁移、CRUD、事务回滚、租户隔离 |
| service | `cargo test` | 编号唯一、移动冲突、归档幂等 |
| API | `tower::ServiceExt::oneshot` | 状态码、错误体、鉴权、缺失租户、跨租户 404 |
| 插件集成 | Tauri 冒烟 | `listen` 成功、`api_config`、健康检查 |
| 前端组件 | Vitest + Vue Test Utils | 卡片、列、面板、键盘 |
| 前端数据 | Vitest + mock client | 乐观更新、回滚、租户头 |
| E2E | Playwright（Web 模式 + 真后端） | 新建→拖拽→编辑→重启→归档 |
| V1.1 | fake CLI | 成功/失败/挂起/取消/超时/恢复 |

E2E 不启动 Tauri，直接连独立后端；这也验证“可拆分”。

## 16. 部署与升级

**桌面**

- `cargo tauri build`；backend 作为库；`tauri-plugin-httpd` 托管。
- 数据目录：macOS `~/Library/Application Support/com.taskboard.app/`，Windows `%APPDATA%\com.taskboard.app\`，Linux `~/.local/share/com.taskboard.app/`。
- 子目录：`task-board.db`、`tenants/<tenant>/worktrees/`、`tenants/<tenant>/runs/`、`logs/`。
- 升级：启动迁移，迁移前做一致性备份；迁移失败按备份恢复并拒绝启动。

**服务器（未来）**

- `cargo build -p task-board-backend --bin server`。
- 同一 Router；认证改 JWT/session；租户从 claim 取。
- 数据库可换 Postgres；`tenant_id` 已就位。
- 前端改 `VITE_API_URL`；桌面壳可移除。

## 17. 风险与备选方案

| 风险 | 影响 | 应对 |
|---|---|---|
| `tauri-plugin-httpd` 0.1.0 | 维护/文档风险 | 锁定版本；必要时 vendor 200 行核心代码 |
| 端口冲突 | 启动失败 | 17820–17839 重试；仍失败则提示 |
| Tauri CORS/CSP | 前端无法访问 | M0 三平台验证；完整 CSP + `connect-src` 白名单 |
| 租户串数据 | 严重 | `TenantId` newtype + repo 签名 + 跨租户测试 |
| 服务器模式误信租户头 | 越权 | 租户只从认证声明取；头仅校验 |
| SQLite 写锁 | 拖拽卡顿 | 写锁串行 + 短事务 |
| 1000 卡片 DOM | 掉帧 | 测量后加虚拟滚动 |
| 拖拽库兼容 | 进度 | `vue-draggable-plus`，备用手写 |
| 乐观更新不一致 | 错位 | 返回完整 issue + sibling_updates；冲突刷新 |
| PATCH 改状态绕过 move | 排序错乱 | PATCH 禁止 `status`；详情下拉调用 move |
| 运行回写覆盖用户操作 | 状态被回滚 | 状态 CAS（`status` + `archived_at`）；`revision` 用于 PATCH/move 并发 |
| 把 worktree 当沙箱 | 安全误判 | 明确“受信任的本机执行”；清理前 commit 或保存 patch |
| WAL 下 cp 备份不完整 | 数据丢失 | Backup API / `VACUUM INTO` + 完整性校验 + 恢复演练 |
| 迁移失败 | 无法启动 | 迁移前一致性备份；失败按备份恢复 |
| CLI 版本漂移 | V1.1 解析失败 | 宽松解析 + 原样保存 + fixture |

## 18. 演进路线

1. **MVP / v0.1**：看板、卡片、拖拽、详情、归档、标签、筛选、列隐藏、基础快捷键；插件托管 + 租户字段。
2. **v0.2**：列表/表格、FTS5 搜索、批量编辑、扩展快捷键。
3. **v0.3**：项目、子任务、评论、活动。
4. **V1.1**：本地 Claude Code 执行（§8）。
5. **v0.5**：独立服务器部署 + JWT + 多租户；桌面壳可切换远程。
6. **远期**：SSE 全局同步、多用户权限、导入导出。

不变式：

- 所有业务走 HTTP；
- 业务规则只在后端；
- 数据库是最终状态，客户端缓存可重建；
- 所有业务数据带 `tenant_id`。
