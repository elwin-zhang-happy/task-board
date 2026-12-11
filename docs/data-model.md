# Lighthouse Task Board 数据模型

本文描述后端 SQLite 数据库的结构、约束、索引与生命周期。接口字段的完整定义见
[http-api.md](http-api.md)，模块实现见 [backend.md](backend.md)。文档导航见
[README.md](README.md)。

- 数据库为单文件 SQLite，桌面应用与独立 `server` 共用；启动时启用 WAL、
  `synchronous=NORMAL`、外键约束与 5 秒 busy timeout。
- 除 `tenant`、`status_def`、`board_revision` 等系统表外，所有业务表都带
  `tenant_id`，查询、唯一约束、外键与索引均以租户为前缀。
- 业务实体主键是 UUID 字符串，使用 UUID v7（时间有序）；例外是 `status_def.key`
  （固定状态键）、`board_revision.id`（固定 1）和迁移生成的确定性默认项目 id
  `default-<tenant_id>`。时间戳为 RFC 3339 UTC 文本。任务编号 `number` 是租户内
  自增整数，和 UUID 主键并存。
- schema 由 `crates/backend/migrations/` 下的 10 个迁移文件定义，编译期嵌入
  `sqlx::migrate!`，启动时自动执行。

## 1. 实体关系

```mermaid
erDiagram
    tenant ||--o{ project : "拥有"
    tenant ||--o{ issue : "拥有"
    tenant ||--o{ label : "拥有"
    tenant ||--o{ agent : "配置"
    tenant ||--|| issue_number_counter : "编号计数"
    project ||--o{ issue : "归类"
    issue ||--o{ issue : "parent_id 自引用"
    issue ||--o{ issue_comment : "评论"
    issue_comment ||--o{ issue_comment : "parent_id 一级回复"
    issue ||--o{ issue_activity : "活动"
    issue ||--o{ run : "运行"
    agent ||--o{ run : "执行"
    issue_label }o--|| issue : "关联任务"
    issue_label }o--|| label : "关联标签"
    run ||--o{ run_event : "事件"
    run ||--o{ run : "parent_run_id 续聊"

    tenant {
        TEXT id PK
        TEXT name
    }
    issue_number_counter {
        TEXT tenant_id PK
        INTEGER next_number
    }
    project {
        TEXT id PK
        TEXT tenant_id FK
        TEXT name
        TEXT color
        INTEGER is_default
    }
    issue {
        TEXT id PK
        INTEGER number
        TEXT title
        TEXT status
        TEXT priority
        REAL position
        INTEGER revision
        TEXT parent_id
        TEXT project_id
        TEXT archived_at
    }
    label {
        TEXT id PK
        TEXT name
        TEXT color
    }
    issue_label {
        TEXT tenant_id PK
        TEXT issue_id PK
        TEXT label_id PK
    }
    issue_comment {
        TEXT id PK
        TEXT issue_id FK
        TEXT parent_id FK
        TEXT author_type
        TEXT body
    }
    issue_activity {
        TEXT id PK
        TEXT issue_id FK
        TEXT kind
        TEXT payload
    }
    agent {
        TEXT id PK
        TEXT runtime
        TEXT repo_path
        TEXT permission_mode
        INTEGER concurrency
        TEXT cli_path
        INTEGER enabled
    }
    run {
        TEXT id PK
        TEXT issue_id FK
        TEXT agent_id FK
        TEXT status
        TEXT prompt
        TEXT session_id
        TEXT worktree_path
        TEXT branch
        TEXT parent_run_id
    }
    run_event {
        TEXT tenant_id PK
        TEXT run_id PK
        INTEGER seq PK
        TEXT kind
        TEXT payload
    }
```

> `issue_label` 与 `issue_fts` 等联表/索引表未画出全部字段；`tenant` 与
> `issue_number_counter` 是一对一关系。

## 2. 表定义与约束

### 2.1 `tenant`

| 列 | 类型 | 约束 | 说明 |
| --- | --- | --- | --- |
| `id` | TEXT | PK | 租户 UUID |
| `name` | TEXT | NOT NULL | 显示名 |
| `created_at` | TEXT | NOT NULL | RFC 3339 |

迁移内置本地租户 `00000000-0000-0000-0000-000000000001`（名称 `Local`）。
单机版所有数据都属于它；结构上为将来多租户/服务器拆分预留。

### 2.2 `status_def`（固定工作流）

| 列 | 类型 | 约束 |
| --- | --- | --- |
| `key` | TEXT | PK |
| `name` | TEXT | NOT NULL |
| `color` | TEXT | NOT NULL |
| `category` | TEXT | CHECK `unstarted / started / done / closed` |
| `position` | INTEGER | NOT NULL UNIQUE |
| `is_system` | INTEGER | 默认 1 |

种子数据固定 7 列，顺序不可变：

| position | key | 名称 | category |
| --- | --- | --- | --- |
| 1 | `backlog` | 待办池 | unstarted |
| 2 | `todo` | 待开始 | unstarted |
| 3 | `in_progress` | 进行中 | started |
| 4 | `in_review` | 待验收 | started |
| 5 | `done` | 已完成 | done |
| 6 | `blocked` | 阻塞 | started |
| 7 | `cancelled` | 已取消 | closed |

`issue.status` 以 `REFERENCES status_def(key)` 约束；状态定义只能由迁移修改，
没有写接口。

### 2.3 `issue`（任务）

| 列 | 类型 | 约束/默认 | 说明 |
| --- | --- | --- | --- |
| `id` | TEXT | PK | UUID v7 |
| `tenant_id` | TEXT | FK → `tenant(id)` | 租户作用域 |
| `number` | INTEGER | `UNIQUE(tenant_id, number)` | 租户内自增编号 |
| `title` | TEXT | CHECK 去空格后 1–200 字符 | |
| `description` | TEXT | 默认 `''` | 上限 20000 由服务层校验 |
| `status` | TEXT | FK → `status_def(key)` | 默认由服务层写入 |
| `priority` | TEXT | CHECK `urgent/high/medium/low/none`，默认 `none` | |
| `due_date` | TEXT | GLOB `YYYY-MM-DD` 或 NULL | |
| `position` | REAL | NOT NULL | 列内排序值 |
| `revision` | INTEGER | 默认 0 | 每次写入递增，乐观并发 |
| `parent_id` | TEXT | 同租户任务或 NULL | 子任务自引用 |
| `project_id` | TEXT | 同租户项目 | 每卡必属一个项目 |
| `archived_at` | TEXT | NULL | 软删除时间 |
| `created_at` | TEXT | NOT NULL | |
| `updated_at` | TEXT | NOT NULL | |

索引（全部只覆盖未归档卡片）：

- `issue_board_idx (tenant_id, status, position) WHERE archived_at IS NULL`
- `issue_due_idx (tenant_id, due_date) WHERE archived_at IS NULL`
- `ix_issue_parent (tenant_id, parent_id, position)`
- `ix_issue_project (tenant_id, project_id, position)`

约束补充：

- `UNIQUE(tenant_id, id)` 让 `(tenant_id, id)` 可作为其他表的复合外键目标。
- SQLite 不支持给已有表追加复合外键，`parent_id` 用 `issue_parent_insert_guard`
  与 `issue_parent_update_guard` 两个触发器替代：父任务必须同租户、不能是自身。
  成环检测在服务层完成，以便返回字段级 422。
- `project_id` 同样由 `issue_project_insert_guard` / `issue_project_update_guard`
  保证非空且属于本租户。

### 2.4 `issue_number_counter`

`(tenant_id PK, next_number)`。`next_number` 在任务创建的同一事务内递增并取号；
被校验拒绝的创建不会消耗编号。

### 2.5 `label` / `issue_label`

- `label`：`id`、`tenant_id`、`name`（1–40 字符，租户内唯一）、`color`
  （`#RRGGBB` 的 GLOB 校验）、`created_at`。
- `issue_label`：复合主键 `(tenant_id, issue_id, label_id)`，两个复合外键
  `(tenant_id, issue_id)` 与 `(tenant_id, label_id)` 都 `ON DELETE CASCADE`。
  删除标签会自动清除关联；删除任务会清除其标签关系。

### 2.6 `issue_comment`

| 列 | 说明 |
| --- | --- |
| `id` / `tenant_id` / `issue_id` | 所属任务 |
| `parent_id` | 一级回复目标；可为 NULL |
| `author_type` | CHECK `user / agent / system` |
| `author_name` | 智能体名称或 NULL |
| `body` | CHECK 去空格后 1–20000 字符 |
| `metadata` | 可选 JSON 文本（运行结果元数据） |
| `created_at` / `updated_at` | |

- `UNIQUE(tenant_id, id)` + 复合外键保证回复只能指向同租户评论。
- 业务规则只允许一层回复（回复不能有回复），由服务层返回
  `422 {"parent_id":"nested"}`。
- 索引 `ix_comment_issue (tenant_id, issue_id, created_at)`。

### 2.7 `issue_activity`

`id`、`tenant_id`、`issue_id`、`kind`、`payload`（JSON 文本）、`created_at`。
活动由服务层在写事务内显式插入，`kind` 取值 `created / updated / moved /
archived`，`payload` 形状见 [http-api.md](http-api.md)。
索引 `ix_activity_issue (tenant_id, issue_id, created_at)`。

### 2.8 `issue_fts`（全文索引）

```sql
CREATE VIRTUAL TABLE issue_fts USING fts5(
    title, description,
    content='issue', content_rowid='rowid'
);
```

- external-content 索引：正文只存一份在 `issue`，FTS 表只存倒排索引。
- 三个触发器在任务插入、删除、或 `title/description` 更新时同步索引；
  只改状态/位置不会触碰索引。
- 迁移末尾执行 `INSERT INTO issue_fts(issue_fts) VALUES('rebuild')` 回填历史数据。
- 搜索时 `search` 与 `issue` 联表，租户与归档过滤仍在 `issue` 上完成。

### 2.9 `project`

| 列 | 约束 |
| --- | --- |
| `id` / `tenant_id` | |
| `name` | CHECK 1–60 字符，`UNIQUE(tenant_id, name)` |
| `color` | `#RRGGBB` |
| `is_default` | 0/1 |
| `created_at` | |

- `project_default_idx (tenant_id) WHERE is_default = 1` 保证每租户至多一个默认项目。
- 迁移为每个已有租户插入确定性 id 的默认项目 `default-<tenant_id>`（不是 UUID），
  并把旧卡片回填到该项目。
- 默认项目不能删除；仍有卡片（含已归档）的项目也不能删除。
- 租户的第一个项目自动成为默认项目；`ensure_default_project` 在任务写事务内
  兜底创建或提升。

### 2.10 `agent`

| 列 | 约束/默认 | 说明 |
| --- | --- | --- |
| `id` / `tenant_id` | | |
| `name` | NOT NULL | 展示名 |
| `runtime` | 默认 `claude-code` | 当前唯一运行时 |
| `model` | NULL | 留空用 CLI 默认 |
| `repo_path` | NOT NULL | 绝对 git 工作树路径 |
| `permission_mode` | CHECK `plan / acceptEdits / dontAsk`，默认 `acceptEdits` | 不提供 `bypassPermissions` |
| `max_turns` | NULL | 1–1000 |
| `timeout_secs` | 默认 1800 | 1–86400 |
| `concurrency` | 默认 1 | CHECK 1–4 |
| `max_budget_usd` | NULL | 单次运行预算 |
| `cli_path` | NULL | 解析后的 CLI 绝对路径 |
| `enabled` | 默认 1 | |
| `created_at` / `updated_at` | | |

索引 `ix_agent_tenant (tenant_id, enabled)`。`cli_path` 存储绝对路径，因为
GUI 启动的应用继承的 `PATH` 很窄；NULL 表示下次探测/测试时重新解析。

### 2.11 `run`（运行）

| 列 | 说明 |
| --- | --- |
| `id` / `tenant_id` / `issue_id` / `agent_id` | |
| `status` | CHECK `queued / running / succeeded / failed / cancelled` |
| `prompt` | 触发时固化的任务快照（普通运行）或跟进消息（续聊） |
| `previous_status` | 运行前任务状态，取消/超时恢复用 |
| `issue_revision` | 触发时任务版本 |
| `session_id` / `worktree_path` / `branch` | 运行产物；续聊时继承父运行 |
| `parent_run_id` | 续聊指向父运行 |
| `exit_code` / `error_code` / `error_message` / `cost_usd` | 结果 |
| `cancel_requested_at` | 取消请求时间 |
| `started_at` / `ended_at` / `created_at` / `updated_at` | |

关键索引：

- `ix_run_issue (tenant_id, issue_id, created_at DESC)`：任务运行历史。
- `ix_run_queue (tenant_id, status, created_at)`：调度扫描。
- `ux_run_active_issue (tenant_id, issue_id) WHERE status IN ('queued','running')`：
  「每个任务至多一个活动运行」的数据库兜底；服务层在同一写事务内先检查，并把
  唯一约束冲突映射为 `409 run_already_active`。

`run.issue_id` 与 `run.agent_id` 都是复合外键（同租户）；删除任务会级联删除运行，
但智能体有历史运行时禁止删除（服务层 `409`）。

### 2.12 `run_event`

`(tenant_id, run_id, seq)` 复合主键，`seq` 从 1 开始稠密递增，`kind` 为
`init / assistant / tool_result / delta / result / stderr / raw / warning`，
`payload` 为已脱敏 JSON 文本，`created_at` 为 RFC 3339。

- 外键 `(tenant_id, run_id) → run(tenant_id, id) ON DELETE CASCADE`，租户隔离
  由主键结构保证。
- 单次运行最多保留 50,000 条；达到上限后低价值事件被丢弃并产生一条 `warning`，
  `result` 与 `warning` 始终保留。
- 回放接口返回 `after_seq` 之后最新的 2,000 条。

### 2.13 `board_revision`

单行表 `(id=1 CHECK, revision INTEGER)`。通过 `AppState::with_write_tx` 的
应用写事务提交后把 `revision + 1`，供跨进程看板轮询。运行日志与运行队列写入
刻意不经过该路径，避免高频 agent 输出触发整板刷新。

### 2.14 迁移元数据

sqlx 自动维护 `_sqlx_migrations`（版本、校验和、执行时间）。迁移文件在编译期
嵌入二进制，校验和随内容固定；升级构建后不会因文件时间戳变化而误判。

### 2.15 同步表（`0011_sync.sql`，默认不启用）

迁移只建表；业务触发器由 `modules/sync/triggers.rs` 在启用同步且拿到租约后
安装，关闭同步时删除。未启用时业务写入不产生任何同步开销。

| 表 | 作用 |
| --- | --- |
| `sync_meta` | 键值元数据：`last_hlc`、`last_pull_cursor`、`clock_offset`、`last_sync_at`、`triggers_installed` 等 |
| `sync_dirty` | 触发器记录的待捕获实体/字段；`fields` 是 JSON 数组，`["*"]` 为整条，`["__deleted__"]` 为删除哨兵 |
| `sync_outbox` | 已捕获、等待推送的变更；`op_id` 唯一，服务器按它幂等；离线时只增不减 |
| `sync_entity_state` | 每个实体已知的字段 HLC 与墓碑；`deleted = 1` 阻止迟到的 upsert 复活实体 |
| `sync_conflict` | 仅本地保存的冲突记录（远端胜出时的本地旧值），不参与同步 |
| `sync_number_block` | 从服务器预留的号码段及 `next_number` |
| `sync_lease` | 单行租约：`owner` 为进程实例 UUID，`renewed_at` 为毫秒时间戳；60 秒未续期可被接管 |
| `sync_guard` | 单行 `applying` 标志，应用远端变更时抑制业务触发器；与写事务同提交 |

约束与生命周期：

- 每实体一行 `sync_entity_state`；`sync_dirty` 通常只有几行，`sync_outbox` 只在
  离线时增长。
- 进程正常退出会释放租约但保留触发器；崩溃后租约在 60 秒后过期，新进程接管
  时用 `CREATE TRIGGER IF NOT EXISTS` 复用触发器并继续消费 outbox，不丢变更。
- 关闭同步（或清除配置）时只有租约持有者删除触发器，并把本地编号计数器推进到
  `max(number)+1`；非持有者不碰别人的触发器。
- 清除配置不会删除同步表和 outbox；重新接入同一设备可继续消费。切换服务器或
  设备身份会清空 outbox，非空时本地 API 要求显式 `force`。

## 3. 关键不变式

1. **租户隔离**：业务表都有 `tenant_id`；跨租户引用由复合外键或触发器拒绝，
   跨租户读取在查询层返回 `404`，不泄露存在性。
2. **单默认项目**：每租户有且仅有一个 `is_default = 1` 的项目；每张卡片必须有
   一个同租户项目。
3. **子任务同租户且无自引用**：触发器保证；环检测由服务层在写事务内完成。
4. **单活动运行**：部分唯一索引 + 写事务内检查 + 409 映射三重保证。
5. **活动运行与任务状态一致**：运行启动时任务 CAS 到 `in_progress`；成功/失败/
   取消/超时只在任务仍为 `in_progress` 且未归档时回写，否则保留用户操作。
6. **软删除**：归档只写 `archived_at`，列表默认过滤；详情接口仍可读取。
7. **写入串行化**：进程内 `write_lock` + SQLite `BEGIN IMMEDIATE`，所有跨表
   写入在同一事务内完成。

## 4. 编号与排序

- **编号**：`issue_number_counter.next_number` 在创建事务内自增；按租户独立，
  归档不回收编号。
- **排序**：`position` 为 f64，列内升序。
  - 空列从 `1024.0` 开始；顶部为最小值减 1024，底部为最大值加 1024；
  - 两卡之间取中点；
  - 相邻间距小于 `1e-3` 或非有限值时整列重排：从 `1.0` 起按 1024 步长重新编号，
    返回受影响的兄弟卡片新位置。
- 卡片在相同 `position` 时按 `id` 升序，保证顺序确定。
- 新建卡片插入目标列顶部；批量改状态同样移到列顶。

## 5. 数据目录与生命周期

桌面应用与独立服务器的数据目录都由数据库路径推导（`AppConfig::data_dir`）：

```text
<data_dir>/
  lighthouse-task-board.db          # SQLite 主库（WAL 会生成 -wal/-shm）
  api-token                         # 独立服务器 token（0600）
  backups/                          # 迁移前备份，保留 10 份
  logs/                             # 按天滚动，保留 7 天
  tenants/<tenant_id>/
    worktrees/<run_id>/             # 每次运行的 git worktree
    runs/<run_id>/
      stdout.ndjson                 # 原始 stdout（已脱敏）
      stderr.log                    # 原始 stderr（已脱敏）
      run.json                      # 运行元数据
      changes.patch                 # commit 失败时的补丁备份
```

- 数据库迁移前若有待执行迁移且库已存在，会用 `VACUUM INTO` 备份并做
  `PRAGMA integrity_check`；迁移失败自动恢复备份，备份保留最近 10 份。
- 归档卡片永久保留，不提供自动清理；`run_event` 有 5 万条上限。
- worktree 默认保留 7 天，启动时只回收干净且过期的目录；脏目录、补丁文件与
  分支永不自动删除。清理策略可用 `LIGHTHOUSE_TASK_BOARD_WORKTREE_CLEANUP`
  覆盖。

## 6. 迁移清单

| 版本 | 文件 | 内容 |
| --- | --- | --- |
| 0001 | `0001_init.sql` | 租户、状态、任务、标签、编号计数器与种子数据 |
| 0002 | `0002_issue_parent.sql` | 子任务 `parent_id` 与同租户触发器 |
| 0003 | `0003_comments_activity.sql` | 评论与活动表 |
| 0004 | `0004_issue_fts.sql` | FTS5 external-content 索引与同步触发器 |
| 0005 | `0005_agent.sql` | 智能体配置 |
| 0006 | `0006_run.sql` | 持久运行队列与活动运行唯一索引 |
| 0007 | `0007_run_event.sql` | 运行事件持久化 |
| 0008 | `0008_board_revision.sql` | 跨进程看板版本号 |
| 0009 | `0009_follow_up_run.sql` | `run.parent_run_id` 续聊关联 |
| 0010 | `0010_project.sql` | 项目、默认项目回填与项目触发器 |
| 0011 | `0011_sync.sql` | 同步元数据、dirty/outbox/entity state、冲突、号码段、租约与应用守卫（触发器由代码安装） |

迁移是只进不退的：新版本可能写入旧代码不认识的表/列，旧版本启动会因迁移
校验失败而拒绝打开数据库。升级前请保留迁移自动生成的备份。
