# 后端实现

本文描述 `crates/backend` 的模块结构、请求处理链路、业务规则与运行子系统实现。
接口契约见 [http-api.md](http-api.md)，表结构见 [data-model.md](data-model.md)，
进程与部署视角见 [architecture.md](architecture.md)。文档导航见 [README.md](README.md)。

## 1. Crate 结构与入口

```text
crates/backend/
  Cargo.toml            lib = lighthouse_task_board_backend, bin = server
  migrations/*.sql      编译期嵌入的 SQLite 迁移
  src/lib.rs            AppState、router、serve、健康检查、测试支持
  src/main.rs           独立服务器：clap 参数、日志、serve
  src/platform/         与业务无关的基础设施
  src/modules/          业务模块，每个模块 api/dto/[service]/repo
```

`lib.rs` 不依赖 Tauri；桌面外壳与独立服务器共用同一个 `router(AppState)`。
`main.rs` 的 `server` 二进制支持：

| 参数 | 环境变量 | 默认值 |
| --- | --- | --- |
| `--db` | `DATABASE_URL` | `sqlite://lighthouse-task-board.db?mode=rwc` |
| `--port` | `PORT` | `17820` |
| `--token` | `API_TOKEN` | 无；缺省时在数据库同目录生成/复用 `api-token` |

未显式提供 token 时走 `ApiToken::load_or_create`（Unix `0600`）；提供时走
`serve_with_token`。两者都绑定 `127.0.0.1`。

模块清单：

| 模块 | 职责 | 有 service 层 |
| --- | --- | --- |
| `meta` | 租户、状态列、优先级 | 否（直连 repo） |
| `issues` | 任务 CRUD、移动、批量、子任务 | 是 |
| `labels` | 标签 CRUD 与级联 | 是 |
| `projects` | 项目 CRUD、默认项目 | 是 |
| `comments` | 评论与一级回复 | 是 |
| `activity` | 活动时间线（只读 + 内部记录） | 是 |
| `search` | FTS5 全文搜索 | 是 |
| `agents` | 智能体配置、CLI 探测/测试 | 是 |
| `runs` | 运行队列、执行、事件流、worktree | 是 |

模块内部约定：

- `api.rs`：路由表 + handler，只做提取、调用 service、映射响应；
- `dto.rs`：serde 请求/响应类型；
- `service.rs`：校验、业务规则、事务编排；
- `repo.rs`：SQL 与行映射，不写业务规则。

## 2. 启动与关闭

`AppState::initialize_with_token` 的启动顺序：

1. `initialize_database`：打开 SQLite、执行迁移（见 §4.2）。
2. 创建 `EventBus`，以 `RunEventStore` 作为运行事件 sink。
3. 创建 `WorktreeManager`（根为数据目录）与 `ClaudeRuntime`（执行器）。
4. `spawn_external_watch`：用独立连接每 2 秒轮询 `board_revision`，发现变化时
   广播 `board.changed`；内存数据库跳过。
5. `runs.recover()`：把上次进程遗留的 `running` 运行标记为
   `failed(interrupted)`，并把仍在 `in_progress` 的任务置为 `blocked`；`queued`
   运行保留，调度器随后继续消费。
6. 后台探测所有启用的智能体 CLI（`agents::service::probe_enabled`），失败只记日志。
7. 后台执行 worktree GC（默认保留 7 天，脏目录不删）。

关闭时 `serve_with_token` 在 axum 优雅退出后调用 `state.shutdown_runs()`：
先把运行中的行标记为中断，再向执行器发取消信号，并等待进程组退出（有上限）。
这样应用退出记录的是 `interrupted`，而不是用户取消。

`AppState` 字段：

| 字段 | 说明 |
| --- | --- |
| `pool` | SQLite 连接池（文件库最多 5 连接，内存库 1） |
| `api_token` | 本地 Bearer token |
| `local_tenant` | `00000000-0000-0000-0000-000000000001` |
| `write_lock` | 进程级写锁，串行化应用写入 |
| `runs` | `Arc<RunService>` 调度器 |
| `events` | SSE 广播总线 |
| `config` | 数据库 URL 与绑定地址 |

构造函数 `with_token`（测试用 `HoldExecutor`）、`with_executor`、
`with_executor_and_events` 允许在不启动真实 CLI 的情况下测试整个 API。

## 3. 请求生命周期

### 3.1 中间件

`router` 的层从外到内依次是：

1. `track_request`：生成/接受 `X-Request-Id`，建立带 `request_id`、`tenant_id`、
   `method`、`path` 的 tracing span，记录状态码与耗时；错误响应体注入
   `request_id`。
2. `CatchPanicLayer`：handler panic 转成 500 JSON 错误，panic 消息只进日志。
3. `CorsLayer`：只允许 `tauri://localhost`、`http://tauri.localhost`、
   `https://tauri.localhost`、`http://localhost:1420`；允许
   `authorization/content-type/x-request-id/x-tenant-id`，暴露 `x-request-id`。
4. `require_auth`：除 `/api/health` 外要求 `Authorization: Bearer <token>`，
   token 用 `subtle` 做常量时间比较。
5. `require_tenant`：除 `/api/health` 外要求 `X-Tenant-ID`，必须是 UUID 且
   `tenant` 表存在；结果写入请求扩展，后续 handler 以
   `Extension<TenantId>` 读取。缺少 → 400 `tenant_required`，非法 →
   400，未知租户 → 404 `tenant_not_found`。
6. `DefaultBodyLimit::max(1 MiB)`。

### 3.2 提取器

`platform/extract.rs` 提供 `ApiJson<T>` 与 `ApiQuery<T>`，把 axum 的提取失败
统一映射为 `400 bad_request`（包括超大 body，不返回 413）。

### 3.3 错误模型

`AppError` 是唯一跨 HTTP 边界的错误类型：

| 变体 | 状态码 | `code` |
| --- | --- | --- |
| `Unauthorized` | 401 | `unauthorized` |
| `BadRequest` | 400 | `bad_request` |
| `Validation { fields }` | 422 | `validation_failed` |
| `RevisionConflict` | 409 | `revision_conflict` |
| `PositionConflict` | 409 | `position_conflict` |
| `Conflict { code, message }` | 409 | 自定义（如 `run_already_active`） |
| `TenantRequired` | 400 | `tenant_required` |
| `InvalidTenantHeader` | 400 | `bad_request` |
| `TenantNotFound` | 404 | `tenant_not_found` |
| `NotFound` | 404 | `not_found` |
| `Database` / `Unexpected` | 500 | `internal` |

错误体统一为 `{"error":{"code","message","fields?","request_id"}}`；
5xx 用 `Debug` 记录底层 sqlx/anyhow 原因，响应体不泄露细节。
`FieldErrors`（`platform/validation.rs`）按字段收集第一个错误码，一次性返回
422；字段错误码包括 `required / too_long / invalid / unknown / not_nullable /
not_allowed / duplicate / nested / self` 等。

### 3.4 写事务

业务 API 的跨表写入都走 `AppState::with_write_tx`：

```text
acquire AppState.write_lock
→ BEGIN IMMEDIATE
→ operation(transaction)
→ commit / rollback
→ 提交成功后 UPDATE board_revision SET revision = revision + 1
```

- 进程内写锁避免多个请求在 SQLite 写锁上互相等待；
- `BEGIN IMMEDIATE` 立即取得写锁，事务内不做网络/进程等待；
- 版本号自增在提交后以自动提交语句执行，失败只影响跨进程刷新，不影响写结果；
- 运行日志事件写入**不**经过该路径，因此 agent 输出不会触发整板刷新；
- `RunService` 使用同一把 `write_lock` 与 `BEGIN IMMEDIATE`，但走自己的
  `with_write_tx`，**不**自增 `board_revision`（运行行与运行引发的任务状态回写
  依赖本进程的 SSE；跨进程看板轮询只跟踪 API 写入）。

## 4. 平台层

### 4.1 配置（`config.rs`）

`AppConfig { database_url, bind_addr }`，默认
`sqlite://lighthouse-task-board.db?mode=rwc` + `127.0.0.1:17820`。
`data_dir()` 从数据库路径推导：去掉 `sqlite://`/`sqlite:`、截断查询串、取父目录；
内存库或相对路径回退到当前目录。

### 4.2 数据库（`db.rs`）

- 连接选项：`create_if_missing`、WAL、`synchronous=NORMAL`、`foreign_keys=ON`、
  `busy_timeout=5s`。
- 迁移：`sqlx_macros::migrate!("./migrations")` 编译期嵌入；启动时记录数据库
  是否已存在，若有待执行迁移则先用 `VACUUM INTO` 备份到 `backups/`，并做
  `PRAGMA integrity_check`；迁移失败时关闭连接池、删除 `-wal/-shm/-journal`、
  用备份覆盖数据库；成功后只保留最近 10 份备份。
- `with_write_tx`：`BEGIN IMMEDIATE` + 成功提交/失败回滚。
- `open_monitor_connection`：为跨进程 watcher 单独持有一条连接，不占用连接池；
  内存库返回 `None`。
- 升级前的迁移校验和固定，重复构建不会因文件时间变化而误判。

### 4.3 鉴权与租户

- `ApiToken`：32 字节随机数编码为 64 位十六进制；`load_or_create` 读取/创建
  `api-token`，Unix 下强制 `0600`；`Debug` 输出 `[REDACTED]`。
- `TenantId` 是 UUID newtype，`LOCAL_TENANT_ID` 为全 0 结尾 1 的固定 UUID。
- 租户存在性在每次请求时查询；跨租户资源在查询层表现为不存在。

### 4.4 请求 ID 与日志

- 合法 UUID 的 `X-Request-Id` 原样使用，否则生成 UUID v7；响应头始终回写；
  错误体注入同一个 id；错误体缓冲上限 1 MiB，超过则不动 body。
- `logging::init_logging` 同时写 stderr 与 `<data_dir>/logs/`；按 UTC 日期
  滚动，保留 7 天，文件 `0600`；过滤级别取 `RUST_LOG`，否则用调用方默认值。

### 4.5 位置算法（`position.rs`）

- `POSITION_STEP = 1024.0`，`MIN_POSITION_GAP = 1e-3`。
- `position_between(before, after)`：空列返回 1024；只有一侧时 ±1024；两侧取
  中点；两侧非有限、顺序颠倒或间距不足返回 `None`，调用方重排整列。
- `rebalanced_position(index) = 1.0 + 1024 × index`，重排后位置恰好是中点，
  重试同一移动会得到相同结果。

### 4.6 时钟与校验

所有持久化时间戳只通过 `clock::now_rfc3339()` 获取；`FieldErrors` 与
`missing_field` 统一字段错误与内部一致性错误。

## 5. 业务模块

### 5.1 `meta`

`GET /api/meta` 直接查询 `tenant`、`status_def` 并返回静态优先级列表；
读操作无需 service。状态颜色与顺序由数据库定义，客户端不得硬编码。

### 5.2 `issues`

**创建**（`service::create`）：

1. 校验标题（trim 后 1–200）、描述（≤20000）、优先级、截止日期、标签 UUID；
2. 校验状态存在；父任务同租户且不构成环；
3. 指定项目必须存在；未指定时 `projects::ensure_default_project` 取/建默认项目；
4. 同一事务内：取 `next_number`、取目标列顶部位置（`next_position`）、插入、
   替换标签、写 `created` 活动、hydrate 完整对象；
5. 提交后发布 `issue.updated`。

编号只在事务内成功创建时消耗；被校验拒绝的创建不占号。

**列表**（`service::list`）：

- 多值参数内部去重，同参数多值为 OR，不同参数之间 AND；
- `status` 必须是已存在状态；`priority` 必须在枚举内；`label_id`、
  `project_id` 必须是本租户 UUID/项目；
- `q` 为标题+描述的大小写不敏感子串，最长 200 字符；
- `sort` 白名单：`board / number / title / status / priority / due_date /
  created_at / updated_at`，`order` 为 `asc/desc`；
- `limit` 默认 2000、上限 2000，`offset` 默认 0；返回 `{items,total}`，
  `total` 忽略分页；
- 结果批量 hydrate：标签、父任务摘要、项目摘要、直接子任务进度各用一次查询。

**修改**（`service::update`）：

- 只处理出现的字段；`null` 对不可空字段返回 `not_nullable`；
- `status` 不允许出现在 PATCH 中（`not_allowed`），状态变更只走 move；
- 可选的 `expected_revision` 与当前 `revision` 比较，不匹配返回
  `revision_conflict`；
- 先比较再写：所有字段相同（标签按集合比较）直接返回，不 bump revision、
  不写活动；
- 写成功后按字段差异记录 `updated` 活动；描述与标签只记录字段名，不记录
  大段内容。

**归档**：已是归档状态时原样返回（幂等）；否则写 `archived_at` 与 `archived`
活动。归档是软删除，不级联删除评论/运行/子任务。

**移动**（`service::move_issue`）：

- 客户端只报告目标状态与落点两侧的锚点：`before_id`（上方卡片）、
  `after_id`（下方卡片）；位置由服务端计算；
- 读取目标列（排除被移动卡片），两个锚点必须相邻，否则 `409 position_conflict`；
  锚点不存在于租户 → 404，存在于租户但不在目标列（已归档/已移动）→ 409；
- 若卡片已经处于请求的落点，直接返回成功（重试幂等），并忽略过期的
  `expected_revision/expected_status`；
- `expected_revision` 与 `expected_status` 是可选的乐观并发守卫；
- 位置取中点；间距耗尽时整列重排（`rebalanced_column`），并把实际变化的
  兄弟卡片作为 `sibling_updates` 返回；
- 状态变化时写 `moved` 活动；响应包含最新任务与兄弟位置。

**批量**（`service::batch_update`）：

- `issue_ids` 去重，最多 200 个；`patch` 支持 `status / priority / label_ids /
  archive`；
- `archive` 不能与其他字段同时出现（`conflict`），非归档时至少一个字段；
- 同一写事务内逐项处理，每项一个 `SAVEPOINT`：失败项回滚到保存点并记录
  `skipped`，不影响其他项；
- 结果逐项为 `updated / unchanged / skipped`，`skipped` 带机器可读原因
  （`not_found / archived / invalid_status / too_long_title / revision_conflict`
  等）；改状态统一移到目标列顶部。

**子任务**：`GET /api/issues/{id}/children` 返回直接、未归档子任务；父任务允许
已归档。`subtask_progress` 只统计直接子任务的 `total/completed`。

### 5.3 `labels`

CRUD + 租户内名称唯一。创建/修改校验名称 1–40、颜色 `#RRGGBB`；重名返回
`422 {"name":"duplicate"}`。删除标签前先删除 `issue_label` 关联，再删标签；
关联删除同样是写事务。标签变更后任务列表/详情自动反映（无冗余名称）。

### 5.4 `projects`

- 列表按名称/默认项目优先；创建时名称 1–60、租户内唯一，颜色缺省从固定调色板
  按项目数取色；租户的第一个项目自动成为默认项目；
- 默认项目不能删除（`409 project_default`）；仍有卡片（含已归档）的项目不能
  删除（`409 project_in_use`）；
- `ensure_default_project` 在任务创建事务内兜底：已有默认 → 返回；有项目但无
  默认 → 提升第一个；一个都没有 → 创建「默认项目」。

### 5.5 `comments`

- 列表按创建时间升序；任务不存在或跨租户 → 404；
- 创建：正文 trim 后 1–20000；`parent_id` 必须是同一任务的一级评论，否则
  `unknown`；回复的回复返回 `nested`；API 创建的评论为
  `author_type = "user"`、`author_name = null`；
- 修改：只替换正文，相同正文为 no-op；`null` → `not_nullable`；
- 删除：先删直接回复再删自身；
- 每次写后发布 `comment.updated`（带 `issue_id` 与完整评论）。

### 5.6 `activity`

`record` 由其他服务在**同一写事务内**调用，客户端不能直接写活动。列表按
`created_at, id` 升序；payload 解析失败时降级为空对象并记日志。

### 5.7 `search`

- `q` 必填、trim 后非空、≤200 字符；`limit` 默认 20、上限 100；
- 用户输入按空白切词，每个词用双引号包成 FTS5 短语（内部 `"` 转义为 `""`），
  词间为隐式 AND；因此 `*`、`(`、`OR` 等按普通文本处理，不会改变查询结构；
- SQL 用 FTS5 `snippet()` 生成摘要，命中词用私有区字符包裹；
- 服务层先整体 HTML 转义（`& < > " '`），再把私有标记替换为
  `<mark>…</mark>`，所以标题/描述里的 HTML 不会注入；
- 只检索未归档任务，结果按相关度排序，并 hydrate 成完整任务对象。

### 5.8 `agents`

- 校验：名称 ≤80、runtime 固定 `claude-code`、model ≤100、权限模式
  `plan/acceptEdits/dontAsk`、`max_turns` 1–1000、超时 1–86400、并发 1–4、
  预算 `(0, 10000]`；
- `repo_path` 必须存在、是目录且包含 `.git`，保存 canonical 路径；
- `cli_path` 留空时按 PATH、常见绝对路径（`/usr/local/bin/claude` 等）和
  `$HOME` 下常见位置解析；
- 列表/详情根据 `cli_path` 是否存在且可执行计算 `cli_available`，不启动进程；
- `probe` 执行 `claude --version`，3 秒超时，解析版本并写回绝对路径；结果
  `installed` 只表示二进制可运行，不推断登录状态；
- `test` 用 `--max-turns 1 --max-budget-usd 0.01 --permission-mode plan`
  发起最小调用，120 秒超时，会返回费用；
- 有活动运行 → 禁止删除（`409 agent_has_active_runs`）；有历史运行 →
  `409 agent_has_runs`；
- 启动后后台 `probe_enabled` 探测所有启用项，失败按智能体记日志。

## 6. 运行子系统

### 6.1 执行器抽象

`runs/executor.rs` 定义：

- `RunExecutor::execute(RunContext) -> RunFuture`，可选 `cancel(run_id)`；
- `RunContext`：运行/租户/任务编号与标题、agent id、固化 prompt、仓库路径、
  CLI 绝对路径、权限模式、模型、轮次/预算、`ResumeTarget`、取消 watch；
- `RunOutcome`：`kind（Succeeded/Failed/Cancelled/TimedOut）`、退出码、错误码/
  消息、stderr 尾部、费用、session、worktree、branch、持久化产物；
- `HoldExecutor`：只等待取消信号，用于测试队列、并发、取消与恢复，不启动进程。

### 6.2 队列与调度（`runs/service.rs`）

`run` 表是事实来源，内存只保存 claim、取消通道与每智能体信号量。`RunService`
的调度流程：

1. `trigger`：写事务内校验任务未归档、智能体启用且 CLI 可用、该任务无活动
   运行；固化任务快照为 prompt，记录 `previous_status` 与 `issue_revision`；
   插入 `queued` 行；唯一索引冲突映射为 `409 run_already_active`。发布
   `run.updated` 后唤醒 worker。
2. `follow_up`：父运行必须终态，且带 `session_id / worktree_path / branch`；
   新运行继承这些字段与 agent，prompt 为跟进消息；其余校验与 trigger 相同。
3. `dispatch`：扫描全部租户的 `queued` 行（按创建时间 FIFO）；每个智能体一个
   信号量（上限 `concurrency`），拿不到许可的智能体加入 `blocked_agents`，
   其后续排队项不能插队；取得许可后 claim 运行并 spawn。
4. `promote`：重新检查 CLI；在写事务内确认任务仍存在、未归档、状态仍等于
   `previous_status`；把任务 CAS 到 `in_progress`（revision + 1），再把运行
   置为 `running`。排队期间任务被改/归档 → 运行 `failed(issue_changed)` 并写
   说明评论，不启动子进程。
5. `execute`：`select!` 同时等待执行器、取消信号与超时；取消时先
   `executor.cancel`，再给一个宽限期等执行器收尾；超时复用取消通道，终态记为
   `failed(timeout)`。
6. `finalize`：写终态与产物；成功 → 任务 `in_review`；失败 → `blocked`；
   取消/超时 → 恢复 `previous_status`（原本就是 `in_progress` 则不变）。
   状态回写只在该任务仍为 `in_progress` 且未归档时生效；否则保留用户操作并写
   「未覆盖当前状态」评论。随后写一条 `author_type = "agent"` 的结果评论
   （分支、commit/patch、改动文件、错误与 stderr 尾部）。
7. `recover`：启动时 `running → failed(interrupted)`，任务若仍在
   `in_progress` 且未归档则 `blocked`；`queued` 不动，worker 继续消费。
8. `shutdown`：先 reconcile，再向所有在跑执行器发取消，最多等待宽限期让进程组
   退出。

并发控制：每智能体 `Semaphore` 按 `(tenant, agent)` 缓存；调高并发立即
`add_permits`，调低在运行结束后自然生效，不会中途撤销许可。队列位置按智能体
分别计算，`queue_position` 只在 `queued` 时返回。

取消语义：排队中直接 `cancelled`；运行中写 `cancel_requested_at` 并发布
`run.updated`（先于终态，保证 SSE 顺序），再发取消信号；终态运行重复取消
原样返回（幂等）。

### 6.3 Claude 运行时（`runs/claude.rs`）

每次执行：

1. **准备 worktree**：新运行 `worktree add -b agent/TASK-<编号>-<运行短id> <path> HEAD`；
   续聊调用 `restore` 复用/恢复父 worktree。
2. **组装命令**：无 shell，直接 `Command::new(cli_path)`：
   `-p --output-format stream-json --verbose --permission-mode <mode>`，
   新会话 `--session-id <uuid v7>`，续聊 `--resume <session>`；可选
   `--model / --max-turns / --max-budget-usd`；工作目录为 worktree，
   `PWD` 同步。prompt 长度 ≤32 KiB 时作为位置参数，否则从 stdin 写入。
3. **环境**：只保留显式白名单变量（PATH、HOME、Claude 登录相关等），不继承
   任意环境；Unix 下 `process_group(0)` 便于整组终止。
4. **读取输出**：stdout 按行解析 `stream-json`；无法解析的行作为 `raw` 事件
   （脱敏后）。`type` 映射为事件 kind：`system→init`、`assistant→assistant`、
   `user→tool_result`、`stream_event→delta`、`result→result`，未知类型保留
   原名。stderr 逐行脱敏并保留最后 200 行（单行 ≤8 KiB）。
5. **会话**：新运行记录 CLI 回报的 `session_id`，未回报则用预生成 id；续聊
   必须与父 session 一致，否则 `resume_mismatch`，且不回写新 id。
6. **结果分类**：非零退出、`is_error`、缺少 `result` 分别映射为
   `exit_nonzero / not_authenticated / context_exhausted / parse_error /
   spawn_failed` 等；错误消息包含 result 文本与 stderr 尾部（≤4000 字符）。
7. **持久化改动**：成功后 `git status --porcelain` 判断：
   - 干净且 HEAD 变化 → agent 自行提交，记录 commit；
   - 干净且 HEAD 未变 → `no changes`；
   - 脏 → `git add -A` + 以机器人身份 commit；commit 失败（如 hook）则
     `git diff HEAD --binary` 导出到 `runs/<run_id>/changes.patch`，并确认
     文件非空才算 `persisted`；未持久化则运行失败为 `persist_failed`，禁止清理。
8. **产物与日志**：`tenants/<tenant>/runs/<run_id>/` 下写 `stdout.ndjson`、
   `stderr.log`、`run.json`（含 worktree、base HEAD、session、费用、事件数、
   changes）；文件以私有权限创建。
9. **终止**：Unix 下向进程组发 SIGTERM，4 秒内未退出再 SIGKILL；Windows 使用
   `taskkill /T`（必要时 `/F`）终止进程树；读取任务最多再等 5 秒，避免管道挂起
   阻塞收尾。
10. **清理策略**：`CleanupPolicy` 支持 `KeepDays(n)`（默认 7）、`OnSuccess`
    （成功后立即删 worktree）、`Never`；由环境变量
    `LIGHTHOUSE_TASK_BOARD_WORKTREE_CLEANUP` 覆盖。分支永不自动删除。

### 6.4 Worktree（`runs/worktree.rs`）

- `validate_repo`：路径存在、是目录、`git rev-parse --show-toplevel` 成功、
  剩余空间 ≥1 GiB；数据目录不得位于源仓库内。
- `create`：在 `tenants/<tenant>/worktrees/<run_id>` 创建，分支名冲突时最多
  尝试 5 个后缀；记录 `base_head`。
- `restore`：路径已存在时只接受「属于同一 repo 且 checkout 在同一 branch」；
  路径缺失时先校验其仍位于租户 worktree 根内，再 `git worktree prune` 并
  从记录的 branch 在**原路径**重建。任何不匹配都返回 `ResumeUnavailable`，
  绝不删除、reset 或 checkout 目录。
- `persist`：见 §6.3 第 7 步。
- `remove`：只删除数据目录内的路径；`worktree remove --force` 失败则
  `prune` 后 `remove_dir_all`；分支保留。
- `gc`：只回收超过保留期、干净且仍在租户根内的 worktree；脏目录、
  含 `changes.patch` 的运行目录、非法 git 目录都跳过并计入报告。

### 6.5 事件、SSE 与跨进程

- `RunEventSink` 是运行输出与存储之间的缝；`RunEventStore` 异步接收事件：
  - 每批最多 20 条或 50ms（先到者）；
  - 为每个 `(tenant, run)` 分配从 1 开始稠密递增的 `seq`；
  - 超过 50,000 条后丢弃低价值事件，只保留 `result/warning`，并写一条
    `warning`；
  - 先批量写 `run_event`，再把相同事件以 `run.log` 广播。
- `EventBus` 为 `tokio::sync::broadcast`，容量 1024；慢消费者收到 `Lagged`
  时服务端改为发送 `resync {skipped}`，客户端应重新拉取。
- `GET /api/events/stream`：先订阅总线，再查询 snapshot（默认任务列表 +
  `queued/running` 运行），因此查询期间产生的事件不会丢失；连接每 15 秒发送
  心跳注释；事件按租户过滤。
- `spawn_external_watch`：用独立 SQLite 连接每 2 秒读 `board_revision`；
  变化时 `publish_all("board.changed", {revision})`。桌面进程与独立服务器
  因此能在 2 秒内看到对方的写入。

### 6.6 脱敏（`runs/redact.rs`）

- 对象键名包含 `authorization/api_key/apikey/api-key/access_token/auth_token/
  refresh_token/secret/password/private_key`，或以 `_token/_key` 结尾，值整体
  替换为 `[redacted]`；
- 文本行命中敏感标记时整行替换为 `[redacted line]`；
- 自由文本中的 `Bearer <token>` 与 `sk-…`（长度 ≥8）替换为 `[redacted]`；
- 脱敏发生在写入磁盘与广播之前，原始未脱敏内容不落地。

## 7. 测试

- 单元测试与模块测试都放在源文件底部 `#[cfg(test)] mod tests`；
- API 测试用 `tower::ServiceExt::oneshot` 直接调用 `router`，`test_support`
  提供临时目录数据库、认证请求、原始请求与响应解析；
- `AppState::with_token` 使用 `HoldExecutor`，运行相关测试可注入自定义执行器
  或假 CLI（Unix shell 脚本）验证参数、环境、会话续接、取消与持久化；
- 迁移、FTS 触发器、跨租户外键、备份/恢复、位置重算、SSE 顺序、慢消费者、
  队列并发、超时、恢复与关闭都有覆盖；
- 常用命令：`cargo test`、`cargo clippy --all-targets --all-features -- -D
  warnings`、`cargo fmt --check`。

## 8. 扩展指南

- **新增模块**：建 `modules/<name>/{api,dto,service,repo}.rs`，在
  `modules/mod.rs` 注册，在 `router` 中 `.merge(<name>::api::routes())`；
  service 通过 `AppState::with_write_tx` 写库，读写都带 `TenantId`。
- **新增写路径**：在同一事务内写业务表、活动/关联与 `board_revision` 之外的
  一切；提交后发布对应 SSE 事件；确保跨租户 id 表现为 404。
- **新增状态/枚举**：状态必须通过迁移写入 `status_def`；优先级需同时更新
  `meta::PRIORITIES` 与数据库 CHECK。
- **新增运行能力**：优先扩展 `RunExecutor/RunOutcome`，不要把进程管理塞进
  `RunService`；事件必须经 `RunEventSink` 且先脱敏。
- **禁止**：在 handler 里写 SQL、在 repo 里做业务判断、绕过 `write_lock` 写
  业务表、在响应中返回内部错误文本、记录未脱敏的运行输出。
