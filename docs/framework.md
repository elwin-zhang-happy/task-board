# 框架设计

本文说明项目采用的技术框架、分层约定、扩展落点与工程规范；具体实现见
[frontend.md](frontend.md)、[backend.md](backend.md)、[desktop-cli.md](desktop-cli.md)。
文档导航见 [README.md](README.md)。

## 1. 技术栈

### 1.1 前端

| 依赖 | 版本 | 用途 |
| --- | --- | --- |
| Vue | 3.5 | 组合式 API + `<script setup lang="ts">` SFC |
| TypeScript | 6.0 | 严格模式，`vue-tsc --noEmit` 类型检查 |
| Vite | 8 | 开发服务器（固定 1420）与生产构建 |
| Pinia | 4 | 仅 UI 状态与本地偏好 |
| @tanstack/vue-query | 5 | 服务端状态、缓存、失效、轮询 |
| zod | 4 | 响应边界校验与类型推导 |
| vue-draggable-plus | 0.6 | 看板拖拽（SortableJS 封装） |
| Vitest + Vue Test Utils + happy-dom | 5 / 2 / 21 | 单元、组合式与组件测试 |

不引入 vue-router（单窗口两视图）、UI 组件库、CSS 预处理器或全局状态持久化
插件；样式用原生 CSS 变量 + scoped CSS。

### 1.2 后端

| 依赖 | 版本 | 用途 |
| --- | --- | --- |
| Rust | edition 2024 | workspace：`crates/backend`、`crates/tb`、`src-tauri` |
| Axum | 0.8 | HTTP 路由与中间件 |
| Tokio | 1 | 异步运行时、进程、信号、定时器 |
| SQLx（sqlx-core/sqlite/macros） | 0.8 | SQLite 连接池、迁移、查询 |
| tower-http | 0.6 | CORS、panic 捕获 |
| tracing + tracing-subscriber | 0.1 / 0.3 | 结构化日志 |
| thiserror / anyhow | 2 / 1 | 领域错误 / 上下文错误 |
| uuid v7、time、clap、subtle、getrandom | | ID、时间、参数、常量时间比较、随机数 |
| tikv-jemallocator（Linux/macOS） | 0.7 | 长期运行服务器的堆管理 |

### 1.3 桌面与 CLI

| 依赖 | 版本 | 用途 |
| --- | --- | --- |
| Tauri | 2 | 窗口、托盘、单实例、IPC、打包 |
| tauri-plugin-httpd | 0.1 | 在桌面进程内托管 Axum Router |
| tauri-plugin-single-instance | 2 | 单实例与二次启动聚焦 |
| reqwest（blocking） | 0.13 | `tb` 的 HTTP 客户端（无 TLS，仅回环） |
| clap | 4 | `tb` 子命令与 `server` 参数 |

## 2. 前端框架约定

### 2.1 组件与目录

- 页面级组件在 `features/<area>/`，文件名 PascalCase；组合式函数 `useXxx.ts`；
  纯逻辑在 `shared/`，不依赖 Vue。
- SFC 一律 `<script setup lang="ts">`，模板在前、样式 `<style scoped>` 在后。
- 组件通过 props/emit 通信，不直接读全局路由或 URL；页面级编排集中在
  `useBoard` / `useRuns` / `useIssueDraft` / `useAgents`。
- 不使用 `any`；API 类型全部来自 zod 的 `z.infer`。

### 2.2 状态分层

| 状态 | 归属 | 规则 |
| --- | --- | --- |
| 服务端实体（issue、meta、label、run…） | Vue Query | 唯一副本；不复制进 Pinia |
| 界面状态（面板、选中、拖拽、批量） | Pinia `ui` | 不保存实体 |
| 运行事件缓冲 | Pinia `runStore` | 按 seq 去重、限量 |
| 本地偏好（视图、列、排序、布局） | Pinia + localStorage | 读写容错、启动恢复 |
| 草稿编辑 | `useIssueDraft` 本地 ref | 防抖 + 串行保存 + 回滚 |

Query key 必须包含 tenantId 与全部查询参数；写操作按前缀失效，不手工拼 key。

### 2.3 网络边界

- 组件不调用 `fetch`；只调用 `src/api/` 的资源函数。
- `apiFetch` 统一注入 Bearer、租户头、请求 ID，并把非 2xx 转成 `ApiError`。
- 每个响应都过 zod；schema 不一致时记录并降级，不白屏。
- SSE 由 `api/events.ts` 解析帧，`useRuns` 负责重连、退避与事件分发。

### 2.4 交互约定

- 写操作默认乐观更新：快照 → 本地更新 → 失败回滚 / 422 保留输入 → 后台重取。
- 破坏性操作二段确认（归档、删除标签/项目/智能体、取消运行、退出登录项）。
- 拖拽只在落点合法时提交；同一卡片的移动串行执行。
- 快捷键在输入控件或详情面板打开时让位。
- 所有用户可见错误使用中文，并尽量给出下一步动作。

## 3. 后端框架约定

### 3.1 模块模板

每个业务模块遵循同一形状：

```text
modules/<name>/
  mod.rs      模块导出与常量
  api.rs      Router + handler + 路由级测试
  dto.rs      请求/响应 serde 类型
  service.rs  校验、业务规则、事务
  repo.rs     SQL 与行映射 + 单元测试
```

`meta` 这类只有一个只读查询的模块可以省略 service，直接调用 repo。

### 3.2 路由与中间件

- `lib.rs::router` 汇总各模块 `routes()`；业务路由全部要求 Bearer + 租户。
- 层顺序：request id → panic 捕获 → CORS → 鉴权 → 租户 → body limit。
- `/api/health` 在鉴权与租户中间件中按路径豁免。
- 请求体/查询参数使用 `ApiJson` / `ApiQuery`，统一 400 错误。
- 静态路径先于 `{id}` 注册（如 `/api/issues/batch`）。

### 3.3 错误与校验

- handler 返回 `Result<Json<T>, AppError>`；`AppError` 是唯一错误出口。
- 字段校验用 `FieldErrors` 聚合，一次返回 422 + `fields`。
- 业务冲突用 `AppError::Conflict { code, message }`，不新增字符串散落在 handler。
- 数据库/内部错误不向客户端暴露细节；日志记录 `Debug` 原因。

### 3.4 事务模板

```rust
state.with_write_tx(|tx| Box::pin(async move {
    let conn = &mut **tx;
    // 1. 读取当前状态（带 tenant）
    // 2. 校验/规范化
    // 3. 业务写入 + 活动
    // 4. hydrate 并返回 DTO
})).await
```

- 事务内不做网络、进程或长时间计算。
- 需要乐观并发时用 `UPDATE ... WHERE revision = ? RETURNING ...`，`None` 映射
  为 409。
- 需要部分成功时用命名 SAVEPOINT；保存点名称只含循环下标，不含请求数据。
- 提交后再发布 SSE，避免客户端读到未提交状态。

### 3.5 数据访问

- 业务表的 SQL 都带 `tenant_id`；跨租户 id 视为不存在。
- 任务列表查询单独执行 COUNT，`total` 不受分页影响。
- 多值筛选用 `QueryBuilder` + `push_bind`，不字符串拼接用户输入。
- 批量 hydrate：标签、父任务、项目、子任务进度各一次查询，避免 N+1。
- 时间戳统一 `clock::now_rfc3339()`；ID 统一 UUID v7。

### 3.6 异步与进程

- 运行队列是常驻 tokio 任务，`Notify` 驱动；信号量按智能体限额。
- 外部进程不经过 shell；标准输出逐行解析，stderr 有环形缓冲。
- 取消用 `tokio::sync::watch`；超时与取消共用同一条收尾路径。
- 事件写入异步批处理，运行线程从不等待 SQLite 或慢 SSE 客户端。
- 长任务在后台 `tokio::spawn` 并记录错误，不阻塞 API 启动。

### 3.7 迁移

- 只新增迁移文件，不修改已发布迁移。
- 迁移在编译期嵌入，启动时自动执行；有待执行迁移时先备份。
- 复杂约束优先用触发器补齐（SQLite 无法追加复合外键），业务语义仍放服务层。

## 4. 桌面框架约定

- `src-tauri` 只做宿主：窗口、托盘、单实例、自启、sidecar 安装、HTTP 托管、
  `api_config` 命令；不承载业务规则。
- 业务 Router 由 `crates/backend` 提供；桌面与独立服务器共用。
- Tauri 能力最小化：`capabilities/default.json` 只授权 `core:default`；需要
  原生能力时优先在 Rust 侧实现，不扩大前端权限。
- 启动状态通过 `StartupState`（watch 通道）暴露：`Starting / Ready / Failed`；
  `api_config` 等待 `Ready`，失败以字符串跨 IPC 返回。
- 关闭行为、后台模式、托盘菜单属于产品行为，改动需同步 `features.md` 与
  [desktop-cli.md](desktop-cli.md)。

## 5. Agent 接入框架

- 唯一入口是技能 + `tb` CLI；不注册 MCP，不注入工具定义。
- 技能文件是 agent 的工作流契约：建卡五节、状态流转、验收证据、禁止归档。
- CLI 的契约包括：命令集合、参数、退出码、20 秒请求超时、60 秒硬超时、
  输出上限、回环限制、归档保护。
- 新增 agent 能力时，先加 HTTP 接口，再加 `tb` 子命令，最后更新技能文档与
  `reference.md`；三者保持同一语义。

## 6. 测试框架与策略

### 6.1 前端

- Vitest + happy-dom，`vmThreads`，`restoreMocks`。
- API 测试：stub 环境变量 + mock `fetch`，断言请求与错误映射。
- 组合式/纯逻辑：直接调用，不起组件。
- 组件：每个用例新建 Pinia 与 QueryClient（`retry:false`）；
  `BoardPage.spec.ts` 用内存 `FakeBackend` 模拟完整后端，覆盖拖拽、乐观更新与
  422。
- 命名按可观察行为，如 `moves_card_to_another_column`。

### 6.2 后端

- 无独立 `tests/` 目录；模块内 `#[cfg(test)]`。
- API 测试用 `tower::ServiceExt::oneshot` 调 Router，临时目录数据库；
  `test_support` 提供认证请求、原始请求、响应解析。
- 运行相关测试注入 `HoldExecutor` 或假 CLI；涉及 shell/git 的测试限 `cfg(unix)`。
- 迁移、FTS、触发器、跨租户外键、备份恢复、队列并发、超时、恢复、SSE 顺序
  都有覆盖。

### 6.3 提交前检查

```sh
npm run build          # vue-tsc + vite build
npm test               # Vitest
cargo check
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

桌面 UI 改动需手动冒烟：`npm run tauri dev`，验证托盘、关闭/恢复、拖拽、
运行触发与设置页。

## 7. 构建与发布

```text
npm run tb:sidecar
  └─ scripts/build-tb-sidecar.mjs
       └─ cargo build -p lighthouse-task-board-tb [--release]
            └─ src-tauri/binaries/tb-<target-triple>[.exe]

npm run build
  └─ vue-tsc --noEmit && vite build → dist/

npm run tauri build
  └─ beforeBuildCommand（sidecar + 前端）→ cargo build → 平台安装包
```

- `tauri.conf.json` 的 `externalBin` 打包 `tb` sidecar；目标三元组由
  `TAURI_ENV_TARGET_TRIPLE` 或 `rustc -vV` 决定。
- `beforeDevCommand` / `beforeBuildCommand` 保证 sidecar 与前端先于 Tauri 构建。
- workspace release：`codegen-units=1`、`lto=true`、`opt-level=3`、`strip=true`；
  保留 unwind，让后端 panic 恢复层能把 handler panic 转成 500。
- Vite 固定 1420；不要修改端口或加反向代理，桌面 CSP 与 CORS 都依赖它。

## 8. 代码风格

- TypeScript：两空格、双引号、分号；组件 PascalCase，组合式 `useXxx`，
  变量/函数 camelCase。
- Rust：`snake_case` 项、`PascalCase` 类型、4 空格；标准 `rustfmt`；clippy
  零警告。
- 注释只解释「为什么」：隐藏约束、取舍、兼容性原因；不复述代码。
- 提交使用 Conventional Commits：`feat(board): ...`、`fix(tauri): ...`、
  `docs(arch): ...`。
- 不手改 `dist/`、`src-tauri/gen/`、`src-tauri/target/`。

## 9. 扩展落点速查

| 需求 | 落点 |
| --- | --- |
| 新业务接口 | `modules/<name>/api.rs` + service + repo，注册到 `router` |
| 新任务字段 | 迁移 → DTO/service → repo → schema.ts → 表单/表格 |
| 新前端页面区域 | `features/<area>/` + `useXxx.ts` + 测试 |
| 新本地偏好 | `shared/` 读写函数 + `stores/ui.ts` |
| 新 SSE 事件 | 后端 publish + `api/events.ts` 注释 + `useRuns.handleEvent` 失效 |
| 新 CLI 命令 | `crates/tb/src/main.rs` + `contract.md` / `reference.md` / `SKILL.md` |
| 新桌面能力 | `src-tauri/src/` + `tauri.conf.json` + capabilities（谨慎） |
| 新运行产物 | `RunOutcome` 字段 + `run` 表迁移 + `run.json` + 前端时间线 |
