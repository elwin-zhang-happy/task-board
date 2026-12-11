# 多设备数据同步设计

> 状态：设计稿（2026-12-10）；M1 协议与合并核心已在 `crates/sync-core`
> 实现并冻结 `protocol = 1`（见 §7.9），其余阶段尚未实现。实现后，接口细节应迁移到
> [http-api.md](http-api.md) 或独立的同步协议文档，表结构变更同步到
> [data-model.md](data-model.md)。本文是当前的设计基线；按里程碑实施的
> 任务拆分、测试门禁与验收剧本见
> [sync-implementation-plan.md](sync-implementation-plan.md)。
>
> 一句话概括：每台设备保留完整的本地 SQLite；新增一个独立的同步中继
> `sync-server`，设备通过 HTTPS + 设备密钥与它交换字段级变更。没有账号，
> 一个服务器就是一个工作区；每台设备一把可吊销的密钥。

## 0. 决策摘要

| 主题 | 决策 |
| --- | --- |
| 拓扑 | 本地优先的全量副本 + 中心同步中继；不是瘦客户端，也不是共享远程数据库 |
| 同步范围 | 项目、标签、卡片、评论、活动；不同步智能体、运行、运行日志 |
| 合并 | 卡片按字段 LWW（Last-Write-Wins）；其它实体按记录 LWW；删除为终态 |
| 时间 | HLC（混合逻辑时钟），不依赖设备墙钟绝对正确 |
| 编号 | 服务器按设备发放号码段；设备离线也能创建，不会撞号 |
| 鉴权 | 每设备一把 256-bit 连接密钥；服务端只存 SHA-256 哈希；CLI 吊销/轮换 |
| 服务器 | 独立 `sync-server` 二进制 + SQLite，单工作区；不暴露现有任务 API |
| 传输 | HTTPS + JSON；`push`/`pull` 游标；NDJSON 快照；SSE 作为加速通知 |
| 冲突 | 自动合并；本地保留冲突记录，设置页可见，不自动写评论 |
| 端到端加密 | v1 不做；服务器可见明文数据，需 TLS 与服务端磁盘保护 |
| 代码位置 | `crates/sync-core`、`crates/sync-server`、`crates/backend/src/modules/sync` |

## 1. 目标与非目标

### 1.1 目标

1. **多设备一致**：同一工作区的卡片、项目、标签、评论和活动在联网后收敛到
   相同状态；任何一台设备都可以离线读写。
2. **本地优先**：桌面应用、`tb` CLI、agent 执行链路的本地 HTTP API 与延迟
   不因同步改变；断网时看板仍然完整可用。
3. **无账号、低运维**：不引入登录、密码、OAuth、用户表；设备接入只需要
   服务器地址 + 一把密钥。服务器是单个二进制 + 单个 SQLite 文件。
4. **可撤销**：密钥按设备签发，可单独吊销或轮换；吊销立即生效。
5. **可恢复**：推送幂等；拉取有游标；历史被清理时能检测并要求全量重建；
   服务器升级前自动备份。
6. **可演进**：协议有版本；新增字段向前兼容；未来可加账号、多工作区、
   E2EE 或运行摘要同步，而不推翻当前模型。

### 1.2 非目标

- **不做实时协同编辑**：不追求多人同时编辑同一字段的 CRDT 级合并；卡片是
  低冲突实体，字段级 LWW 足够。
- **不做账号、权限、用户归属**：持有密钥即可读写整个工作区；评论仍显示为
  `user`，不区分是谁。
- **不同步 agent 配置与运行产物**：`agent.repo_path`、`cli_path`、worktree、
  Claude session、运行日志都与具体机器绑定，跨机同步会产生误导。
  跨设备只同步运行产生的**卡片状态、评论和活动**。
- **不做端到端加密**：服务器需要解析文档做合并；v1 信任服务器运营者。
- **不做多工作区/多租户托管**：一个服务器一个工作区；未来加账号时再扩展。
- **不做文件附件**：当前数据模型没有附件。

## 2. 拓扑选择

### 2.1 备选方案

| 方案 | 做法 | 优点 | 为什么不选 |
| --- | --- | --- | --- |
| A. 中心 API，设备瘦客户端 | 设备只渲染，所有读写走远程服务器 | 数据只有一份 | 断网不可用；agent 与 `tb` 依赖本地 API；现有本地 SQLite 全部作废 |
| B. 中心主库 + 本地缓存 | 服务器是主库，本地只缓存读 | 冲突少 | 写仍需联网；离线队列、缓存失效、运行系统都要重写，复杂度接近 C 但体验更差 |
| C. 全量副本 + 同步中继 | 每台设备完整本地库，服务器做变更中继与合并 | 离线完整；本地 API 不变；实现可控 | 需要变更捕获、HLC、冲突与编号方案 |
| D. 点对点 | 设备之间直接同步 | 无中心服务器 | 需要 NAT 穿透、在线发现、设备拓扑管理；用户明确要服务器 |

### 2.2 推荐：C，全量副本 + 同步中继

每台设备继续运行现有的 `crates/backend`，本地 SQLite 是完整副本。新增的
`sync-server` 不是任务 API，而是**只负责同步的中继**：

- 它保存每个实体的当前文档和一条追加式变更日志；
- 它按 HLC 做字段级合并，不执行业务规则（编号除外）；
- 它不暴露 `/api/issues` 等任务接口，攻击面小，升级节奏独立；
- 设备通过 `POST /api/sync/push` 上报本地变更，通过
  `GET /api/sync/pull?since=<cursor>` 拉取别人的变更。

这样，桌面应用、独立 `server`、Vue 前端和 `tb` CLI 的现有行为不变；同步只是
后端里的一个可选子系统。

### 2.3 与现有独立 `server` 的关系

| 进程 | 职责 | 是否参与同步 |
| --- | --- | --- |
| 桌面 Tauri 进程 | 本地 API、运行队列、看板 | 是；同步客户端在这里运行 |
| 现有 `server` 二进制 | 无界面的本地/共享任务 API | 可以，但同一本地库只允许一个同步所有者 |
| 新 `sync-server` 二进制 | 多设备变更中继 | 它是服务器端，不是客户端 |
| `tb` CLI | agent 读写本地 API | 不感知同步，无需改动 |

现有架构允许桌面与独立 `server` 共享同一个 SQLite。同步引入一个**本地库级
租约**（`sync_lease`），只有持有租约的进程执行捕获/推送/拉取，避免两个进程
重复上报。租约是设计的一部分，见 §5.3。

## 3. 总体架构

```mermaid
flowchart LR
    subgraph A["设备 A（桌面 / 独立 server）"]
        VUA["Vue 看板"]
        APIA["本地 Axum API"]
        DBA[("本地 SQLite<br/>业务表 + sync_*")]
        SYA["SyncService<br/>capture / push / pull / apply"]
        VUA -->|"HTTP + SSE"| APIA
        APIA --> DBA
        APIA --- SYA
        SYA --> DBA
    end

    subgraph B["设备 B"]
        VUB["Vue 看板"]
        APIB["本地 Axum API"]
        DBB[("本地 SQLite")]
        SYB["SyncService"]
        VUB --> APIB --> DBB
        APIB --- SYB
        SYB --> DBB
    end

    subgraph H["sync-server（独立部署）"]
        HAPI["Axum /api/sync/*"]
        HDB[("SQLite<br/>workspace / device<br/>entity / change")]
        HAPI --> HDB
    end

    ADMIN["管理员 CLI<br/>key create / revoke"] --> HDB
    SYA <-->|"HTTPS + Bearer 设备密钥"| HAPI
    SYB <-->|"HTTPS + Bearer 设备密钥"| HAPI
```

数据流：

1. 本地一次业务写（用户或 agent）提交后，SQLite 触发器把受影响实体和字段写进
   `sync_dirty`；
2. 同步 worker 把 `sync_dirty` 转成 `sync_outbox`（生成 HLC 和实体文档）；
3. worker 把 outbox 分批 `POST /api/sync/push`，服务器做 HLC 合并并追加到
   `change`；
4. worker `GET /api/sync/pull?since=<cursor>`，把别人的变更应用到本地；
5. 应用完成后更新游标、`ack`，并广播一次 `board.changed` 让 Vue 重新拉取。

### 3.1 Monorepo 代码布局

```text
crates/
  sync-core/                     # 新增：纯协议与合并逻辑，无 axum/sqlx
    src/lib.rs
    src/hlc.rs                   # HLC 类型、生成、比较、解析
    src/protocol.rs              # Change / PushRequest / PullResponse 等 DTO
    src/entity.rs                # 实体类型、字段白名单、文档校验
    src/merge.rs                 # 字段级 LWW、删除终态、合并结果
  sync-server/                   # 新增：独立二进制
    migrations/0001_init.sql
    src/main.rs                  # clap: serve / init / key ...
    src/lib.rs                   # router、AppState
    src/{auth,store,merge,numbers,sse,config,db,admin}.rs
  backend/                       # 现有
    migrations/0011_sync.sql     # 新增：本地同步表和触发器（表由迁移建，触发器由代码装）
    src/modules/sync/
      mod.rs
      dto.rs                     # 本地设置/状态 API 的 DTO
      config.rs                  # sync.json / sync-key
      documents.rs               # 业务行 <-> JSON 文档
      capture.rs                 # dirty -> outbox
      apply.rs                   # pull 变更 -> 本地表
      client.rs                  # HTTP 传输（reqwest）与重试
      service.rs                 # worker、租约、状态机
      api.rs                     # 本地 /api/sync/* 设置接口
  tb/                            # 现有，不需要改
src/
  api/sync.ts                    # 本地同步设置/状态 API
  features/sync/                 # 状态与设置组件（或并入 SettingsPage）
src-tauri/                       # 生命周期接入；不新增业务逻辑
docs/
  sync.md                        # 本文
deploy/
  sync-server/                   # Dockerfile / compose / Caddyfile / systemd
```

依赖方向：

```text
sync-core  ←  sync-server
sync-core  ←  backend（同步客户端模块）
backend    ←  desktop / server
sync-server 不依赖 backend，也不依赖 Tauri
```

`sync-core` 只依赖 `serde`、`serde_json`、`uuid`、`thiserror`，保证协议与合并
逻辑可以脱离数据库和 HTTP 做单元测试、属性测试。服务器端与客户端共享同一个
合并函数，避免两边规则漂移。

## 4. 同步范围与数据契约

### 4.1 同步的实体

| `entity_type` | 来源表 | 同步字段 | 合并粒度 | 删除语义 |
| --- | --- | --- | --- | --- |
| `project` | `project` | `id,name,color,created_at` | 记录级 LWW | 终态软删除 |
| `label` | `label` | `id,name,color,created_at` | 记录级 LWW | 终态软删除 |
| `issue` | `issue` + `issue_label` | §4.2 | **字段级 LWW** | 不支持删除，只有 `archived_at` |
| `comment` | `issue_comment` | `id,issue_id,parent_id,author_type,author_name,body,metadata,created_at` | 记录级 LWW | 终态删除 |
| `activity` | `issue_activity` | `id,issue_id,kind,payload,created_at` | 只增不改 | 不支持删除 |

不同步：

- `tenant`、`status_def`：由迁移和协议版本定义；所有设备必须运行兼容版本。
- `agent`：`repo_path`、`cli_path`、权限模式、并发等都是机器本地配置。
- `run`、`run_event`：worktree、分支、Claude session、日志都在执行机本地；
  运行结果通过卡片状态、评论和活动体现。
- `issue_number_counter`：本地编号计数器只在“未启用同步”时使用；启用后由
  服务器号码段接管，见 §6。
- `project.is_default`：**故意不同步**。默认项目是每台设备自己的选择，避免
  两台设备同时把不同项目设为默认时产生唯一索引冲突。卡片始终带 `project_id`，
  不依赖远端默认值。
- `revision`、`updated_at`：本地并发控制与展示元数据，不参与合并；远端变更
  应用后本地 `revision + 1`，`updated_at` 刷新为本地时间。
- `board_revision`、`api-token`：进程/安装本地状态。

`status_def` 由迁移定义。新增/删除状态列、改变优先级枚举、或给实体增加
必填字段，都属于**破坏性协议变更**，必须同时 bump `protocol` 版本；服务器
拒绝不匹配的客户端，避免旧设备把未知状态写入本地外键失败。

### 4.2 卡片文档

```json
{
  "id": "01932f7c-...",
  "number": 42,
  "title": "修复登录页闪烁",
  "description": "…最多 20000 字符…",
  "status": "in_progress",
  "priority": "high",
  "due_date": "2026-12-20",
  "position": 3072.0,
  "parent_id": null,
  "project_id": "default-00000000-0000-0000-0000-000000000001",
  "archived_at": null,
  "label_ids": ["01932f80-...", "01932f81-..."],
  "created_at": "2026-12-10T09:00:00Z"
}
```

对应字段 HLC：

```json
{
  "title": "0000019b3f4a2c10-0000-01932f7c-...",
  "description": "0000019b3f4a2c10-0000-01932f7c-...",
  "status": "0000019b3f4b0000-0000-01932f7c-...",
  "position": "0000019b3f4b0000-0000-01932f7c-...",
  "priority": "0000019b3f4a2c10-0000-01932f7c-...",
  "due_date": "0000019b3f4a2c10-0000-01932f7c-...",
  "parent_id": "0000019b3f4a2c10-0000-01932f7c-...",
  "project_id": "0000019b3f4a2c10-0000-01932f7c-...",
  "label_ids": "0000019b3f4c0000-0000-01932f7c-...",
  "archived_at": "0000019b3f4a2c10-0000-01932f7c-...",
  "number": "0000019b3f4a2c10-0000-01932f7c-..."
}
```

约定：

- 文档字段是**协议契约**，与数据库列名保持一一对应；`issue_label` 折叠为
  `label_ids` 数组（排序后比较）。
- `metadata`（评论）与 `payload`（活动）按数据库里的 TEXT 原样传输，服务器
  不解析，避免 JSON 重新编码造成差异。
- 更新时间、revision、租户 id 不进文档。
- 未知字段：服务器保存；旧客户端拉取时忽略。旧客户端再次推送同一实体时只
  发送它认识的字段（`field_hlcs` 也只包含这些字段），服务器保留未知字段。
  因此新增字段是向前兼容的。
- 删除一个实体时，`field_hlcs` 为空，文档保留在服务器用于审计；客户端用
  `sync_entity_state.deleted = 1` 记住终态。

### 4.3 为什么卡片是字段级，其它是记录级

卡片是唯一会被多台设备频繁同时编辑的实体：一台改描述、一台拖状态是常见
操作。字段级 LWW 可以让两个修改都保留；记录级 LWW 会丢掉其中一个。

项目、标签、评论的并发编辑概率低，字段也少；记录级 LWW 实现简单，语义可
解释。评论正文的并发编辑会丢一个版本，但会在本地冲突记录里留下败者内容。

## 5. 同步模型

### 5.1 变更捕获：脏表 + 触发器

业务写路径太多（卡片创建/修改/移动/批量/归档、评论、标签、项目、运行回写
状态），逐个在 service 里手写“记一条同步变更”容易漏。方案是让 SQLite 触发器
负责“哪些实体/字段被改了”，由同步 worker 负责生成文档和 HLC。

本地迁移 `0011_sync.sql` 建表：

```sql
CREATE TABLE sync_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- 待捕获的实体与字段。fields 是 JSON 数组；["*"] 表示整条。
CREATE TABLE sync_dirty (
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    fields      TEXT NOT NULL,
    dirty_at_ms INTEGER NOT NULL,
    PRIMARY KEY (entity_type, entity_id)
);

-- 已捕获、待推送的变更。成功后删除；失败保留重试。
CREATE TABLE sync_outbox (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id       TEXT NOT NULL UNIQUE,
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    op          TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
    payload     TEXT,
    field_hlcs  TEXT NOT NULL,
    hlc         TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

-- 每实体已知的字段胜者 HLC；deleted=1 同时充当墓碑。
CREATE TABLE sync_entity_state (
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    field_hlcs  TEXT NOT NULL,
    updated_hlc TEXT NOT NULL,
    deleted     INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (entity_type, entity_id)
);

-- 本地冲突记录：本地未同步值被远端覆盖时写入；不参与同步。
CREATE TABLE sync_conflict (
    id            TEXT PRIMARY KEY,
    entity_type   TEXT NOT NULL,
    entity_id     TEXT NOT NULL,
    field         TEXT,
    local_value   TEXT,
    remote_value  TEXT,
    winner        TEXT NOT NULL CHECK (winner IN ('local', 'remote')),
    remote_device TEXT,
    detected_at   TEXT NOT NULL
);

-- 服务器发放的号码段，见 §6。
CREATE TABLE sync_number_block (
    reservation_id TEXT PRIMARY KEY,
    start_number   INTEGER NOT NULL,
    end_number     INTEGER NOT NULL,
    next_number    INTEGER NOT NULL,
    created_at     TEXT NOT NULL
);

-- 同一本地库只允许一个进程执行同步。
CREATE TABLE sync_lease (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    owner      TEXT NOT NULL,
    renewed_at INTEGER NOT NULL
);
```

迁移同时创建 `sync_guard`（见下）；触发器不在迁移里建，由代码安装。

触发器**不在迁移里创建**，由 `SyncService` 在启用同步时安装、在确认自己持有
租约并停用同步时删除。原因：

- 未启用同步的本地库不应为每次写多付触发器开销；
- 未启用时 `sync_dirty` 不应无界增长；
- 共享数据库时，只有租约持有者能决定触发器的去留。

触发器需要满足“远程应用不产生新的脏记录”。这里使用一个主库开关行：

```sql
CREATE TABLE sync_guard (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    applying INTEGER NOT NULL DEFAULT 0 CHECK (applying IN (0, 1))
);
INSERT INTO sync_guard (id, applying) VALUES (1, 0);
```

触发器条件统一为：

```sql
WHEN (...) AND (SELECT applying FROM sync_guard WHERE id = 1) = 0
```

远程应用在同一个 `BEGIN IMMEDIATE` 事务里先把 `applying` 置 1，应用完再置
0。SQLite 只允许一个写者，应用事务持有写锁期间其它进程/连接的写会等待，
不可能被误抑制；事务崩溃回滚时 `applying` 自动回到 0。这比连接级临时表更
稳妥：不依赖每条连接初始化临时表，也不会让外部工具直接写库时报“表不存在”。

卡片更新触发器的核心形态（实现时按字段清单生成，其它表类似）：

```sql
CREATE TRIGGER IF NOT EXISTS sync_issue_au
AFTER UPDATE ON issue
WHEN (
    NEW.title IS NOT OLD.title
    OR NEW.description IS NOT OLD.description
    OR NEW.status IS NOT OLD.status
    OR NEW.priority IS NOT OLD.priority
    OR NEW.due_date IS NOT OLD.due_date
    OR NEW.position IS NOT OLD.position
    OR NEW.parent_id IS NOT OLD.parent_id
    OR NEW.project_id IS NOT OLD.project_id
    OR NEW.archived_at IS NOT OLD.archived_at
) AND (SELECT applying FROM sync_guard WHERE id = 1) = 0
BEGIN
    INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
    VALUES (
        'issue',
        NEW.id,
        (SELECT json_group_array(field) FROM (
            SELECT 'title' AS field WHERE NEW.title IS NOT OLD.title
            UNION ALL SELECT 'description' WHERE NEW.description IS NOT OLD.description
            UNION ALL SELECT 'status' WHERE NEW.status IS NOT OLD.status
            UNION ALL SELECT 'priority' WHERE NEW.priority IS NOT OLD.priority
            UNION ALL SELECT 'due_date' WHERE NEW.due_date IS NOT OLD.due_date
            UNION ALL SELECT 'position' WHERE NEW.position IS NOT OLD.position
            UNION ALL SELECT 'parent_id' WHERE NEW.parent_id IS NOT OLD.parent_id
            UNION ALL SELECT 'project_id' WHERE NEW.project_id IS NOT OLD.project_id
            UNION ALL SELECT 'archived_at' WHERE NEW.archived_at IS NOT OLD.archived_at
        )),
        CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
    )
    ON CONFLICT(entity_type, entity_id) DO UPDATE SET
        fields = CASE
            WHEN sync_dirty.fields = '["*"]' OR excluded.fields = '["*"]' THEN '["*"]'
            ELSE (SELECT json_group_array(value) FROM (
                SELECT value FROM json_each(sync_dirty.fields)
                UNION
                SELECT value FROM json_each(excluded.fields)
            ))
        END,
        dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
END;
```

需要安装的触发器清单：

| 表 | 事件 | 记录 |
| --- | --- | --- |
| `issue` | INSERT / UPDATE | `["*"]` / 变化的字段 |
| `issue_label` | INSERT / DELETE | 对应 `issue` 的 `["label_ids"]` |
| `label` | INSERT / UPDATE / DELETE | `["*"]` / `name,color` / `["__deleted__"]` |
| `project` | INSERT / UPDATE / DELETE | `["*"]` / `name,color` / `["__deleted__"]` |
| `issue_comment` | INSERT / UPDATE / DELETE | `["*"]` / `["body"]` / `["__deleted__"]` |
| `issue_activity` | INSERT | `["*"]` |

`issue` 没有 DELETE 触发器，因为 API 不提供删除卡片（归档是字段更新）。如果
未来增加删除，必须同时定义运行历史的保留规则。

捕获时按实体是否存在决定 `op`：触发器留下 `["__deleted__"]` 后，如果业务表
里已经没有该行，就生成 `op = "delete"`（`payload = null`，`field_hlcs = {}`）；
如果行还在（极少数删后同 id 重建），按普通 upsert 处理。删除同样要写
`sync_entity_state.deleted = 1`，作为本地墓碑，防止晚到的远端 upsert 复活。

`issue` 与 `activity` 不支持同步删除：服务器对这两类实体的 `delete` 返回
`invalid`，客户端捕获层也不会生成。卡片用 `archived_at` 表达“不再显示”，
活动是只增日志。

### 5.2 HLC：混合逻辑时钟

格式固定宽度，便于字符串直接比较：

```text
<physical_ms:16 位十六进制>-<counter:4 位十六进制>-<device_uuid>
例：0000019b3f4a2c10-0000-01932f7c-2a3b-7c4d-8e9f-0123456789ab
```

生成规则（客户端）：

```text
now = 本地 epoch 毫秒 + 服务器时钟偏移
if now > last.physical:
    physical = now; counter = 0
else:
    physical = last.physical; counter = last.counter + 1
if counter > 0xFFFF:
    physical += 1; counter = 0
last = 新值，持久化到 sync_meta.last_hlc
```

比较规则：按 `(physical, counter, device_uuid)` 字典序比较；device_uuid 保证
全序。所有 HLC 的 node 必须等于当前设备的 `device_id`，服务器校验，防止伪造
别人的时钟参与排序。

时钟偏移：

- `GET /api/sync/info` 返回 `server_time`；客户端计算并保存
  `clock_offset_ms`，HLC 使用修正后的时间。
- 服务器拒绝超过 `server_now + 10min` 的 HLC（`clock_skew`），并在错误里
  返回服务端时间；客户端刷新偏移后重试。
- 偏移修正不回退 HLC：始终 `physical = max(last.physical, corrected_now)`。
- 应用快照或拉取变更后，把 `last_hlc` 推进到所见 HLC 的最大值；否则本机后续
  编辑可能生成比已见远端值更旧的 HLC，导致自己的修改一直输。

为什么不用纯墙钟：设备时钟可能不准或被人为调整，纯墙钟会让某台设备长期
“获胜”。为什么不用向量时钟/CRDT：卡片是低冲突实体，HLC + 字段级 LWW 已经
能保证确定性收敛，复杂度和存储成本低得多。

### 5.3 Outbox、推送、拉取、确认

捕获事务（持有 `write_lock`，不开网络）：

1. 读 `sync_dirty` 中一批实体；
2. 按依赖顺序排序：upsert 依次为 project、label、issue、comment、activity；
   delete 逆序放在后面；
3. 为每个实体生成文档、HLC 和 `op_id`（UUID v7）；
4. 写 `sync_outbox`，更新 `sync_entity_state`，删除对应的 `sync_dirty`；
5. 提交。不增加 `board_revision`（同步内部写不是看板变化）。

推送：

- 按 `seq` 取最多 500 条或 4 MiB 的 outbox，`POST /api/sync/push`；
- 服务器返回 accepted / rejected / number_reassignments / cursor；
- accepted 和 rejected 的 outbox 行都删除（rejected 的当前实体要应用）；
- 网络错误或 5xx 保留 outbox，指数退避重试；`op_id` 保证重复推送幂等。

拉取与应用：

1. `GET /api/sync/pull?since=<last_pull_cursor>&limit=500`；
2. 在取页之后、拿写锁之前，扫描这一页文档引用的 project / label / parent_id；
   本地缺失的用 `GET /api/sync/entity` 补取。**补取是网络 I/O，必须在写锁
   之外完成**，不能在 apply 事务里发 HTTP；
3. 拿到变更页后，获取写锁，并在**同一个 `BEGIN IMMEDIATE` 事务**里：
   先再捕获一次 dirty（写 outbox/state），再把 `sync_guard.applying` 置 1
   应用这一页，最后置 0 提交。这样“捕获”和“应用”之间不会有其它进程的
   业务写插入；
4. 如果应用时仍遇到未知引用（例如补取后被删除），回滚本页、释放锁，走兜底
   规则后重试，避免在写事务里等待网络；
5. 这样在“取页”网络期间发生的本地编辑已经进入 `sync_entity_state`，应用时
   会按 HLC 正确比较，不会被远端静默覆盖；
6. 应用成功后更新游标、写冲突记录；push 响应里 rejected 的“当前实体”也按
   同一套规则应用；
7. 提交后 bump 一次 `board_revision` 并广播 `board.changed`；
8. 异步 `POST /api/sync/ack` 更新服务器上的 `last_ack_seq`（用于清理历史）。

同步循环的伪代码：

```text
loop:
    if not enabled or not lease_owner: sleep
    capture_dirty()
    if outbox not empty: push_batches_until_empty()
    page = pull(since = cursor)
    lock_writes, begin_immediate:
        capture_dirty_in_tx()    # 捕获取页期间的本地编辑
        set_sync_guard(1)
        apply_page(page)         # HLC 合并；不触发 sync_dirty
        set_sync_guard(0)
        cursor = page.next_cursor
        commit
        bump_board_revision()
    unlock
    ack(cursor)
    publish("board.changed")
    sleep(3s) or wait_for(sse_or_manual_wakeup)
```

触发时机：本地写后 2–3 秒内、应用启动后、网络恢复后、每 30 秒兜底、用户点
“立即同步”、收到服务器 SSE 通知。没有本地变更且没有远端通知时，拉取可以
降到 30 秒一次。

### 5.4 合并规则

服务器和客户端共享 `sync-core::merge`：

```rust
pub struct MergeOutcome {
    pub document: serde_json::Value,
    pub field_hlcs: BTreeMap<String, Hlc>,
    pub winning_fields: Vec<String>,
    pub stale_fields: Vec<String>,
    pub deleted: bool,
}
```

规则：

1. **upsert 新实体**：整条插入；所有字段的 HLC 取变更里的字段 HLC。缺少
   必填字段或字段类型/长度非法 → 拒绝 `invalid_document`。
2. **upsert 已存在实体**：逐字段比较。只有 `incoming_hlc > stored_hlc` 的
   字段才写入；相等视为重复（幂等），较旧视为 stale。`field_hlcs` 中未出现
   的字段一律不动。
3. **delete**：删除是终态。实体未删除且 delete HLC 大于实体最近更新时间时
   生效；生效后任何后续 upsert 都拒绝 `deleted`，直到该实体从未删除状态重新
   出现（v1 不允许）。删除较早则拒绝 `stale`。
4. **创建时间**：`created_at` 只在创建时写入；后续变更忽略。
5. **编号**：服务器拥有，见 §6；更新时忽略客户端对 `number` 的修改。
6. **引用**：服务器不校验引用（它是文档中继）；客户端应用时处理缺失引用：
   - 缺 `project_id` / 标签 / 父评论时，先调用
     `GET /api/sync/entity` 补取依赖并应用；补取不到或已被删除，再走下面
     的兜底。这样跨页边界不会把卡片误改到默认项目；
   - `project_id` 仍不存在 → 落到本机默认项目，写冲突记录；
   - `parent_id` 仍不存在 → 置空；
   - `label_ids` 中仍不存在的标签 → 丢弃该 id；
   - 评论的 `parent_id` 仍不存在 → 置空（保留为根评论），避免丢内容；
   - 父任务成环 → 撤销本次 `parent_id`，写冲突记录。
7. **项目/标签重名**：本地 `UNIQUE(tenant_id, name)` 可能被远端同名实体触发。
   应用时若同名但 id 不同，把**远端实体**重命名为
   `"<name> (<entity_id 前 8 位>)"`，写冲突记录，并把它标记为本地脏字段
   `name`，让新名字同步出去。所有设备用同一个 id 后缀，最终收敛。
8. **项目删除**：应用删除前，把本机仍引用该项目的卡片改到默认项目，并把
   这些卡片标记为 `project_id` 脏；如果默认项目正是被删项目，先通过
   `ensure_default_project` 选出/建立另一个默认项目，再删除。
9. **评论删除**：先删除本机该评论的所有直接回复，再删评论，避免
   `parent_id` 外键阻塞；origin 的删除变更通常已经包含回复，但本机可能有
   并发新增的回复。
10. **活动**：正常只插入；core 对同一 id 的重复 upsert 仍按记录级 LWW 合并，
    保证不同应用顺序下结果确定。客户端与服务器不应产生活动更新。

补充约束：

- `label_ids` 作为一个集合整体 LWW。两台设备同时给同一张卡添加**不同**标签
  时，只有一个集合会胜出；这是有意的简单化，标签不是强一致数据。
- 对未知实体的删除也落墓碑（`sync_entity_state.deleted = 1`），否则一个
  晚到的 upsert 会把已删除实体复活。
- `issue` / `activity` 的 delete 变更视为非法，服务器拒绝、客户端忽略。

### 5.5 冲突记录

只有在“本地有未同步修改的字段被远端覆盖”时才写 `sync_conflict`：

- 本地 `sync_dirty` 或未推送的 `sync_outbox` 表明该字段有本地待同步值；
- 远端字段 HLC 胜出，本地值被覆盖；
- 记录实体、字段、本地值、远端值（截断到 4 KiB）、远端设备、时间；
- `winner = 'remote'`。

本地值胜出时不需要在本地记录：远端设备会在它自己的拉取中记录一次，避免
两边都报同一次冲突。

冲突不自动同步，也不自动写评论。设置页显示最近冲突列表，用户可以复制本地
值手工恢复。这样不会在卡片时间线里制造噪音。

### 5.6 本地应用与 UI 刷新

- 应用远程变更走 `write_lock` + `BEGIN IMMEDIATE`，并在同一事务里先再捕获
  一次 dirty，再把 `sync_guard.applying` 置 1，因此业务触发器不会把远端
  变更再次记成脏数据；提交前置回 0（回滚会自动恢复）。
- 每个实体应用后本地 `revision + 1`（卡片），让本地 API 的
  `expected_revision` 乐观并发能感知变化。
- 一页应用完只 bump 一次 `board_revision`，并通过现有 SSE 总线发布
  `board.changed`；前端现有的失效逻辑会重新拉取看板，不需要新的前端事件。
- 如果当前用户正在编辑某张卡片，前端可能被远端更新覆盖草稿；这是同步的
  预期行为，冲突记录里能查到本地被覆盖的值。

## 6. 编号分配

### 6.1 问题

`issue.number` 是租户内自增、用户可见的编号。两个设备离线各自创建卡片时，
本地计数器都会给出同一个号码，合并时违反 `UNIQUE(tenant_id, number)`。

### 6.2 号码段方案

服务器是号码的唯一分配者，但按**段**发放，设备离线也能持续创建：

- 设备首次连接后调用 `POST /api/sync/numbers/reserve` 预留一段，例如 100 个；
- 本地 `sync_number_block` 保存 `next_number`，创建卡片时在写事务内取下一个；
- 剩余不足 20% 时后台再预留一段；
- 服务器 `number_counter` 每次预留直接前进 `count`，因此不同设备的段永不
  重叠；代价是号码会出现空洞（已接受，编号本来就不回收）。

改造点：`issues::service::create` 在进入 `with_write_tx` 之前调用
`SyncService::ensure_number_block()`；`repo::next_number` 在同步启用时改为从
`sync_number_block` 取号，未启用时保持现有 `issue_number_counter` 逻辑。

### 6.3 边界

| 场景 | 处理 |
| --- | --- |
| 设备离线且号码段用完 | 创建返回 `409 number_block_exhausted`，提示联网后重试；不静默改用本地计数器 |
| 首次把已有数据上传到空服务器 | bootstrap 按现有号码导入，服务器计数器置为 max+1；不重排 |
| 加入已有工作区的新设备 | 快照里的最大号码决定本地计数器；随后预留新段 |
| 两台设备合并已有数据 | 服务器发现号码不在该设备段内或已被占用时，分配新号码并在 push 响应里返回映射；客户端先应用映射，再继续拉取 |
| 本地已有卡片号码与拉取到的新卡片冲突 | 先推送本地卡片让服务器重排；应用时若仍冲突，延迟该变更到下一轮，不能覆盖本地号码 |

号码是服务器拥有的字段：新卡片首次 push 时校验/分配，之后客户端对
`number` 的修改一律忽略。服务器用 `issue_number(number PRIMARY KEY,
entity_id UNIQUE)` 保证全局唯一。

停用同步时，在释放租约前把 `issue_number_counter.next_number` 设为
`max(issue.number) + 1`，避免回退到本地计数器后重发已用号码；未用尽的
`sync_number_block` 保留，重新启用时优先消费旧段。

## 7. 服务器端设计

### 7.1 定位

`sync-server` 是一个**同步中继**，不是任务 API：

- 不执行业务校验、不跑 agent、不暴露 `/api/issues`；
- 只做鉴权、协议校验、HLC 合并、变更日志、快照和号码段；
- 一个服务器 = 一个工作区；所有密钥都属于这个工作区；
- SQLite 单文件，WAL，单写者；适合个人/小团队，不适合公网多租户 SaaS。

### 7.2 数据模型

```sql
CREATE TABLE workspace (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    protocol   INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE device (
    id           TEXT PRIMARY KEY,          -- UUID v7；同时是 HLC node
    name         TEXT NOT NULL,
    key_prefix   TEXT NOT NULL,             -- 日志/列表展示用
    key_hash     TEXT NOT NULL,             -- SHA-256(key) 的 hex
    created_at   TEXT NOT NULL,
    last_seen_at TEXT,
    last_ack_seq INTEGER NOT NULL DEFAULT 0,
    revoked_at   TEXT
);

CREATE TABLE entity (
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    deleted     INTEGER NOT NULL DEFAULT 0,
    payload     TEXT NOT NULL,              -- JSON 文档；删除后保留审计
    field_hlcs  TEXT NOT NULL,              -- JSON {field: hlc}
    updated_hlc TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (entity_type, entity_id)
);

CREATE TABLE change (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id       TEXT NOT NULL UNIQUE,       -- 客户端幂等键
    device_id   TEXT NOT NULL REFERENCES device(id),
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    op          TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
    hlc         TEXT NOT NULL,
    payload     TEXT,
    field_hlcs  TEXT,
    received_at TEXT NOT NULL
);
CREATE INDEX ix_change_received ON change (received_at);
CREATE INDEX ix_change_entity ON change (entity_type, entity_id);

CREATE TABLE number_counter (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    next_number INTEGER NOT NULL
);

CREATE TABLE number_block (
    id           TEXT PRIMARY KEY,          -- reservation_id
    device_id    TEXT NOT NULL REFERENCES device(id),
    start_number INTEGER NOT NULL,
    end_number   INTEGER NOT NULL,
    created_at   TEXT NOT NULL,
    UNIQUE (device_id, start_number)
);

CREATE TABLE issue_number (
    number    INTEGER PRIMARY KEY,
    entity_id TEXT NOT NULL UNIQUE
);

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
-- meta: pruned_through / initialized_at / retention_days / last_vacuum_at
```

说明：

- `entity` 是当前状态，`change` 是历史。快照从 `entity` 读，不重放历史。
- 服务器保存完整文档而不是把字段拆成列：避免复制业务 schema、外键和校验；
  新增字段只需改协议，不需要服务器迁移。代价是不能在服务器上做 SQL 查询，
  未来若要做 Web 只读视图，可以加物化读模型。
- 删除服务器从未见过的实体时，写入空文档 `{}` 作为墓碑行，保证
  `payload NOT NULL` 与快照/拉取语义一致。
- `payload` / `field_hlcs` 加 `json_valid` CHECK，防止写入损坏 JSON。
- `issue_number` 让号码唯一性不依赖 JSON 表达式索引。

### 7.3 鉴权与密钥

密钥格式：

```text
lstb_<device_uuid>_<64 位十六进制随机数>
```

- 设备 id 放在密钥里，客户端无需再记一个 id；设备 id 不是秘密。
- 随机数 32 字节，来自操作系统 CSPRNG。
- 服务器只存 `SHA-256(key)`，比较用 `subtle::ConstantTimeEq`。密钥本身是
  256-bit 随机值，不需要 Argon2 这类慢哈希；慢哈希会让每个请求多花几十毫秒。
- 日志只记录设备 id 和 `key_prefix`（前 12 个字符），绝不记录完整密钥或
  `Authorization` 头。
- 设备不存在时也执行一次常量时间的哈希比较（对固定假值），避免时序枚举。

中间件：

1. 取 `Authorization: Bearer <key>`；
2. 解析设备 id 和 secret；查 `device`；
3. 不存在、哈希不匹配、`revoked_at` 非空 → 401（`unauthorized` /
   `device_revoked`）；
4. 失败按 IP 限速（例如 20 次/分钟），返回 429；
5. 成功把 `Device` 放进请求扩展，更新 `last_seen_at`（异步或随推送事务）。

反向代理后所有请求的 socket 对端都是代理地址。只有显式 `--trust-proxy` 时
才读取 `X-Forwarded-For` 作为限速 IP；默认信任直连对端，避免伪造头绕过限速。
认证成功的请求另有每设备限速，二者独立。

管理 CLI（本地执行，不暴露 HTTP）：

```text
sync-server init --data-dir <dir> --name "我的看板"
sync-server key create --data-dir <dir> --name "MacBook"
sync-server key list
sync-server key rotate <device-id|name>
sync-server key revoke <device-id|name>
sync-server serve --data-dir <dir> --bind 127.0.0.1:17830
```

`key create` 只显示一次完整密钥；丢失只能 rotate。CLI 直接打开同一个 SQLite，
服务器每次请求都查库，因此吊销立即生效（不做密钥缓存）。

### 7.4 API 一览

所有路径以 `/api/sync` 为前缀；除 `/api/health` 外都要求 Bearer 密钥。
协议版本用 `X-Sync-Protocol: 1` 头；出现且不等于 `1` 时返回
`426 protocol_mismatch`，缺失时按当前版本处理（便于简单探活）。

| 方法 | 路径 | 作用 |
| --- | --- | --- |
| GET | `/api/health` | 公开健康检查 |
| GET | `/api/sync/info` | 工作区、设备、协议、游标、限额、服务器时间 |
| PATCH | `/api/sync/device` | 修改本设备的显示名（≤80 字符） |
| POST | `/api/sync/bootstrap` | 空工作区首次上传（NDJSON） |
| POST | `/api/sync/push` | 推送一批变更 |
| GET | `/api/sync/pull?since=&limit=` | 按游标拉取变更 |
| POST | `/api/sync/ack` | 确认已应用到哪个游标（用于清理） |
| GET | `/api/sync/snapshot` | 全量快照（NDJSON） |
| GET | `/api/sync/entity?entity_type=&entity_id=` | 取单个当前实体，用于补齐缺失引用 |
| POST | `/api/sync/numbers/reserve` | 预留号码段 |
| GET | `/api/sync/events` | SSE：有新变更时通知 |

`PATCH /api/sync/device` 只更新当前密钥对应设备的显示名，供设置页修改
“设备名称”；它不改变设备 id、不重置游标，也不影响已发放的号码段。

#### `GET /api/sync/info`

```json
{
  "workspace": {"id": "…", "name": "我的看板", "initialized": true},
  "device": {"id": "…", "name": "MacBook", "key_prefix": "lstb_01932f7c"},
  "protocol": 1,
  "server_time": "2026-12-10T12:00:00Z",
  "cursor": {"latest": 57, "pruned_through": 0},
  "counts": {"entities": 120, "changes": 57, "devices": 3},
  "limits": {
    "push_changes": 500,
    "pull_changes": 500,
    "push_bytes": 4194304,
    "pull_bytes": 4194304
  }
}
```

客户端用 `server_time` 修正时钟偏移；`initialized` 以“存在任何 change 或
`meta.initialized_at` 非空”为准，`false` 表示空工作区，可以走 bootstrap。

#### `POST /api/sync/bootstrap`

仅在 `change` 为空且 `meta.initialized_at` 为空时接受，否则
`409 workspace_initialized`。

请求 `Content-Type: application/x-ndjson`，每行一个实体：

```json
{"entity_type":"project","entity_id":"…","payload":{…},"field_hlcs":{…}}
{"entity_type":"label","entity_id":"…","payload":{…},"field_hlcs":{…}}
{"entity_type":"issue","entity_id":"…","payload":{…},"field_hlcs":{…}}
{"entity_type":"comment","entity_id":"…","payload":{…},"field_hlcs":{…}}
{"entity_type":"activity","entity_id":"…","payload":{…},"field_hlcs":{…}}
```

每行可以带可选的 `hlc`（node 必须等于推送设备 id）；省略时服务器取该行
`field_hlcs` 的最大值，若为空则按当前时间生成。所有 HLC 的 node 必须等于
设备 id。

服务器在一个事务里逐行校验、写入 `entity` 和 `change`，把所有卡片号码写入
`issue_number`，`number_counter = max(number) + 1`，设置
`meta.initialized_at`。bootstrap 的 `change.op_id` 由服务器生成（UUID v7），
客户端不需要提供。第一次成功 push 也视为已初始化，避免“有数据但
initialized=false”的空窗。响应：

```json
{"cursor": 120, "next_number": 43, "accepted": 120}
```

bootstrap 的 HLC 由客户端按本机实体的 `updated_at` 或当前时间生成；服务器
不重排号码，保留现有编号。

#### `POST /api/sync/push`

```json
{
  "protocol": 1,
  "base_cursor": 57,
  "changes": [
    {
      "op_id": "01932f90-…",
      "entity_type": "issue",
      "entity_id": "01932f7c-…",
      "op": "upsert",
      "hlc": "0000019b3f4b0000-0000-01932f7c-…",
      "payload": { …完整文档… },
      "field_hlcs": { "title": "…", "status": "…" }
    }
  ]
}
```

响应：

```json
{
  "cursor": 58,
  "accepted": ["01932f90-…"],
  "rejected": [
    {
      "op_id": "01932f91-…",
      "code": "stale",
      "current": {
        "entity_type": "issue",
        "entity_id": "01932f7c-…",
        "deleted": false,
        "payload": { …服务器当前文档… },
        "field_hlcs": { … },
        "updated_hlc": "…"
      }
    }
  ],
  "number_reassignments": [
    {"entity_id": "01932f7c-…", "old": 42, "new": 143}
  ]
}
```

- 一批最多 500 条 / 4 MiB；整个请求体超过 4 MiB 返回 `413 payload_too_large`。
  单条文档最多 256 KiB，超限的那一条以 `invalid` 拒绝（HTTP 仍为 200），不影响
  同批其它条目。
- `base_cursor` 是客户端已应用到的服务器游标；小于 `pruned_through` 时返回
  `409 reset_required`，避免基于已清理历史继续推送。缺省时退回
  `device.last_ack_seq`。
- accepted 与 rejected 都表示“这条 outbox 已处理完”，客户端都删除本地行；
  rejected 的 `current` 要按普通拉取变更应用（远端胜出）。
- 没有字段胜出的变更返回 `stale`；实体已删除返回 `deleted`；协议/哈希/非法
  文档返回 `invalid`；号码被服务器重排时返回映射。
- `op_id` 已存在 → 直接 accepted（幂等），不重复追加 change。
- 响应里的 `cursor` 是服务器当前最新游标，仅用于展示/诊断；**不能**直接写成
  客户端的 `last_pull_cursor`，否则会跳过尚未拉取的变更。

#### `GET /api/sync/pull`

```json
{
  "changes": [
    {
      "seq": 58,
      "op_id": "…",
      "device_id": "…",
      "entity_type": "issue",
      "entity_id": "…",
      "op": "upsert",
      "hlc": "…",
      "payload": { … },
      "field_hlcs": { … },
      "received_at": "2026-12-10T12:00:01Z"
    }
  ],
  "next_cursor": 58,
  "latest_cursor": 58,
  "has_more": false,
  "pruned_through": 0
}
```

- `since < pruned_through` → `409 reset_required`，附 `pruned_through` 与
  `latest`；客户端必须走快照。
- 一页最多 500 条 / 4 MiB；`has_more=true` 时客户端继续拉。
- 删除变更的 `payload` 为 `null`。

#### `POST /api/sync/ack`

```json
{"cursor": 58}
```

更新 `device.last_ack_seq = max(last_ack_seq, cursor)`，返回
`{"pruned_through": 0, "latest": 58}`。`cursor` 大于服务器最新游标时按最新
游标计，避免伪造的 ack 削弱其它设备的清理保护。ack 只用于清理和可观测性，
不参与合并。

#### `GET /api/sync/snapshot`

`Content-Type: application/x-ndjson`，按 project → label → issue → comment →
activity 顺序输出：

```json
{"type":"entity","entity_type":"project","entity_id":"…","deleted":false,"payload":{…},"field_hlcs":{…},"updated_hlc":"…"}
{"type":"entity","entity_type":"issue","entity_id":"…","deleted":false,"payload":{…},"field_hlcs":{…},"updated_hlc":"…"}
{"type":"end","cursor":57,"next_number":143}
```

- 在一个只读事务里取 `cursor = MAX(seq)`，然后流式读取 `entity WHERE
  deleted = 0`；快照开始后提交的变更 seq 更大，客户端随后按游标拉取。
- 只输出存活实体；墓碑不需要发给新设备。
- 大工作区分页/流式传输，服务端不把整库读进内存。

#### `GET /api/sync/entity`

`GET /api/sync/entity?entity_type=project&entity_id=…` 返回该实体当前文档
（结构同快照行；已删除返回 `deleted=true`，不存在返回 404）。客户端只在应用
远端变更遇到缺失引用时调用，用来补取跨页边界的项目/标签/父评论；补取到的
实体也写入本地 `sync_entity_state`，后续拉取到同一变更时按幂等处理。

#### `POST /api/sync/numbers/reserve`

```json
{"reservation_id": "01932fa0-…", "count": 100}
```

响应：

```json
{"reservation_id": "01932fa0-…", "start": 143, "end": 242, "next": 143}
```

- `count` 1–1000；`reservation_id` 幂等，重复请求返回同一段。
- 服务器在一个事务里把 `number_counter` 前进 `count`，写 `number_block`。

#### `GET /api/sync/events`

SSE：

```text
event: sync.available
data: {"cursor":58}

```

- 每次 push 提交后广播最新游标（200ms 去抖）；客户端收到后触发 pull。
- 每 15 秒发一次注释心跳；不重放历史，客户端以自己的游标为准。
- 慢客户端只会错过通知，不会错过数据。

### 7.5 推送算法

```text
push(device, changes):
  BEGIN IMMEDIATE
  if device.revoked: 401
  cursor = request.base_cursor ?? device.last_ack_seq
  if cursor < meta.pruned_through: 409 reset_required
  for change in changes:
    validate envelope (type, id, op, hlc, size)
    if hlc.node != device.id: reject invalid
    for field_hlc in change.field_hlcs.values():
      if field_hlc.node != device.id: reject invalid
    if change.op_id already in change: accepted; continue
    current = entity[type,id]
    if change.op == delete:
      if current is null:
        insert tombstone entity; append change; accepted
      else if current.deleted:
        accepted (no-op)
      else if change.hlc <= current.updated_hlc:
        reject stale(current)
      else:
        entity.deleted = 1; entity.updated_hlc = change.hlc; append change; accepted
    else:
      if current?.deleted: reject deleted
      validate payload
      if type == issue: resolve_number(device, entity_id, payload.number)
      if current is null:
        insert entity(payload, field_hlcs, updated_hlc=max(field_hlcs)); append change; accepted
      else:
        winners = fields where incoming_hlc > current.field_hlcs[field]
        if winners empty: reject stale(current)
        else:
          update payload/field_hlcs for winners; updated_hlc = max(...)
          append change; accepted
  device.last_seen_at = now
  COMMIT
```

- 逐条语义拒绝不影响同批其它条目；数据库错误整批回滚。
- 追加到 `change` 的 payload 使用客户端完整文档（号码重排时用服务器改写后的
  文档），字段 HLC 保留原值，拉取端会自行忽略 stale 字段。
- 服务器不验证引用完整性；引用修复在客户端应用层完成（§5.4）。

### 7.6 拉取、快照与清理

拉取：

```text
SELECT * FROM change WHERE seq > ? ORDER BY seq LIMIT ?
```

按字节数截断，保证响应不超过 4 MiB；`next_cursor` 是本页最后一条的 seq。

清理（后台每小时或启动时）：

1. 计算活跃设备：最近 `retention_days`（默认 30 天）内 `last_seen_at` 非空；
   已吊销设备不参与计算（它们不会再 ack）；
2. `prune_before = MIN(active.last_ack_seq)`；没有活跃设备时保留最近 7 天；
3. 删除 `change` 中 `seq <= prune_before` 且 `received_at < now - 7 days`
   的行；
4. 把 `meta.pruned_through` 更新为已删除的最大 seq；
5. 墓碑 `entity.deleted = 1` 保留 180 天；
6. 定期 `VACUUM`（例如每周）回收文件空间；上次执行时间记录在
   `meta.last_vacuum_at`。

游标低于 `pruned_through` 的设备，`pull` 和 `push` 都返回 409
`reset_required`；客户端必须快照重建。设备离线超过保留期后回来就是这条路径。

### 7.7 部署与运维

```text
/var/lib/lighthouse-sync/
  sync-server.db
  sync-server.db-wal
  backups/
  logs/
```

- `serve` 启动时打开 SQLite、跑迁移（迁移前 `VACUUM INTO` 备份，保留 10 份），
  确保 `workspace` 单行存在。
- 运维命令：`sync-server backup` 立即 `VACUUM INTO` 一份备份（cron 友好）；
  `sync-server maintain` 手动跑一次保留清理与到期 VACUUM。服务运行时每小时
  自动清理、每 7 天 VACUUM；墓碑保留 180 天，变更至少保留 7 天并按最慢活跃
  设备的 ack 游标截断。
- `GET /api/health` 无需密钥，返回 `status` 与 `storage`；数据卷剩余空间低于
  `SYNC_MIN_FREE_BYTES`（默认 1 GiB）时 `status = "degraded"`、`storage = "low"`，
  日志同时告警，但不会自动删除数据。
- v1 部署产物在 `deploy/sync-server/`：多阶段 Dockerfile（非 root、`/data` 卷、
  healthcheck）、compose（仅发布 80/443）、Caddyfile（SSE 关闭缓冲/压缩）、
  systemd 单元和从零部署 README。
- 推荐绑定 `127.0.0.1:17830`，由 Caddy/Nginx 终止 TLS：

```caddyfile
sync.example.com {
    encode gzip
    reverse_proxy 127.0.0.1:17830
}
```

SSE 路径需要关闭代理缓冲/压缩对流的干扰；Caddy 可对 `/api/sync/events`
单独设置 `flush_interval -1`，或把该路径排除在压缩之外。快照/拉取的 gzip
可以保留。

- 也支持 `--tls-cert/--tls-key` 内置 TLS；证书管理仍推荐反向代理。
- 绑定非回环地址且没有 TLS 时默认拒绝启动，除非显式
  `--allow-insecure-http`（仅限局域网/Tailscale 等受信网络）。
- 系统服务示例（systemd）：

```ini
[Unit]
Description=Lighthouse Task Board sync hub
After=network-online.target

[Service]
User=lighthouse
ExecStart=/usr/local/bin/sync-server serve --data-dir /var/lib/lighthouse-sync --bind 127.0.0.1:17830
Restart=on-failure
StateDirectory=lighthouse-sync

[Install]
WantedBy=multi-user.target
```

- Docker：多阶段构建，运行用户非 root，数据卷挂载 `/data`；健康检查
  `GET /api/health`。
- 日志：stderr + `<data_dir>/logs`，按 UTC 日滚动，保留 7 天；记录设备 id、
  条数、耗时、游标，不记录 payload 和密钥。
- 备份：`VACUUM INTO`；迁移前自动备份。服务器数据是明文，磁盘/备份需加密
  或放在受控环境。

### 7.8 限额与错误

| 项 | 值 |
| --- | --- |
| push 批条数 | 500 |
| push 请求体 | 4 MiB |
| 单条文档 | 256 KiB |
| bootstrap | NDJSON 流式，单次上限可配（默认 256 MiB），不套用 push 限额 |
| pull 条数 / 字节 | 500 / 4 MiB |
| snapshot | 流式，无固定总量上限 |
| 号码段 | 1–1000，默认 100 |
| 密钥失败限速 | 20 次/分钟/IP |
| 单设备推送并发 | 建议 1（客户端串行；服务器单写者） |
| SQLite busy timeout | 5 秒 |

错误体沿用现有后端格式：

```json
{"error":{"code":"…","message":"…","request_id":"…","fields":{}}}
```

| 状态 | code | 说明 |
| --- | --- | --- |
| 400 | `bad_request` | 请求格式/JSON 非法 |
| 401 | `unauthorized` | 缺少/错误密钥 |
| 401 | `device_revoked` | 设备已被吊销 |
| 409 | `reset_required` | 游标早于已清理历史 |
| 409 | `workspace_initialized` | bootstrap 时工作区已初始化 |
| 409 | `stale` | push 单条：远端更新 |
| 409 | `deleted` | push 单条：实体已删除 |
| 409 | `reservation_conflict` | 号码段的 `reservation_id` 已被其它设备使用 |
| 413 | `payload_too_large` | 请求体/文档超限 |
| 422 | `invalid_document` | 字段缺失/类型/长度非法 |
| 426 | `protocol_mismatch` | 协议版本不支持 |
| 429 | `rate_limited` | 触发限速 |
| 500 | `internal` | 服务器错误（不泄露细节） |

push 的单条语义拒绝放在 `rejected` 数组里，HTTP 仍是 200。

### 7.9 协议冻结（protocol = 1）

> 冻结日期：2026-12-10。实现：`crates/sync-core`（HLC、DTO、文档校验、合并）。
> `protocol = 1` 是 v1 的唯一线上版本：服务器对不匹配的 `X-Sync-Protocol`
> 返回 `426 protocol_mismatch`。任何字段、格式、校验或合并语义的变更都必须
> 先更新本节并 bump `protocol`；M2–M6 只消费这里的语义。

#### HLC（`sync-core::hlc`）

- 文本格式固定为 `%016x-%04x-<uuid>`，共 58 个字符：physical 16 位、counter
  4 位、小写十六进制，node 为小写带连字符 UUID。
- 排序按 `(physical_ms, counter, node)`；固定宽度保证字符串排序与值排序一致。
- `next(last, now_ms, node)`：`now_ms > last.physical` 时取 `(now, 0)`；
  否则保持 physical、counter + 1。counter 超过 `0xFFFF` 时 physical + 1、
  counter 归零。时钟回退不会让 physical 回退。
- `observe(last, remote, now_ms)`：取本机、远端、当前时间三者的最大值，供快照/
  拉取后推进 `last_hlc`，避免本机后续写入排在已见远端值之后。
- 所有 HLC 的 node 必须等于推送设备的 `device_id`（服务器校验，见 §5.2）。

#### DTO（`sync-core::protocol`）

| 类型 | 字段 |
| --- | --- |
| `Change` | `seq?`, `device_id?`, `op_id`, `entity_type`, `entity_id`, `op`, `hlc`, `payload`, `field_hlcs`, `received_at?` |
| `PushRequest` | `protocol`, `base_cursor?`, `changes` |
| `PushResponse` | `cursor`, `accepted`, `rejected`, `number_reassignments` |
| `RejectedChange` | `op_id`, `code`, `current?` |
| `NumberReassignment` | `entity_id`, `old`, `new` |
| `PullResponse` | `changes`, `next_cursor`, `latest_cursor`, `has_more`, `pruned_through` |
| `SnapshotLine` | `type` = `entity`：`entity_type`, `entity_id`, `deleted`, `payload`, `field_hlcs`, `updated_hlc`；`type` = `end`：`cursor`, `next_number` |
| `InfoResponse` | `workspace{id,name,initialized}`, `device{id,name,key_prefix}`, `protocol`, `server_time`, `cursor{latest,pruned_through}`, `counts{entities,changes,devices}`, `limits{push_changes,pull_changes,push_bytes,pull_bytes}` |
| `EntityResponse` | `entity_type`, `entity_id`, `deleted`, `payload`, `field_hlcs`, `updated_hlc` |
| `ReserveRequest` | `reservation_id`, `count` |
| `ReserveResponse` | `reservation_id`, `start`, `end`, `next` |
| `AckRequest` | `cursor` |
| `AckResponse` | `pruned_through`, `latest` |
| `ApiErrorBody` | `error{code,message,request_id?,fields?}` |

约定：

- `field_hlcs` 是 `BTreeMap<String, Hlc>`，序列化按字段名排序；键必须在白名单内。
- `payload` 是完整文档；删除变更的 `payload` 为 `null`、`field_hlcs` 为 `{}`。
- 推送请求省略 `seq`/`device_id`/`received_at`，由服务器在落库/拉取时填充。
- 未知 JSON 字段被反序列化忽略（向前兼容）；文档内的未知字段由合并原样保留。
- 常量：`PROTOCOL_VERSION = 1`、`PROTOCOL_HEADER = "x-sync-protocol"`。

#### 实体字段与校验（`sync-core::entity`）

| `entity_type` | 同步字段（白名单） | 必填字段 |
| --- | --- | --- |
| `project` | `id,name,color,created_at` | 全部 |
| `label` | `id,name,color,created_at` | 全部 |
| `issue` | `id,number,title,description,status,priority,due_date,position,parent_id,project_id,archived_at,label_ids,created_at` | 除 `due_date,parent_id,archived_at` 外的字段 |
| `comment` | `id,issue_id,parent_id,author_type,author_name,body,metadata,created_at` | `id,issue_id,author_type,body,created_at` |
| `activity` | `id,issue_id,kind,payload,created_at` | 全部 |

字段约束：

- 实体 id 与所有引用 id：1–128 字符，不要求 UUID（允许
  `default-<tenant>` 这类种子 id）。
- `issue.title`：trim 后 1–200 字符；`issue.description`：原始长度 ≤20000；
  `status` ∈ `backlog,todo,in_progress,in_review,done,blocked,cancelled`；
  `priority` ∈ `urgent,high,medium,low,none`；`due_date` 为 null 或
  `YYYY-MM-DD`；`position` 为有限数字；`number` 为非负整数；`label_ids`
  为 id 字符串数组。
- `comment.body`：trim 后 1–20000 字符；`author_type` ∈ `user,agent,system`。
- `project.name`：trim 后 1–60 字符；`label.name`：trim 后 1–40 字符；
  两者 `color` 均为 `#RRGGBB`。
- `created_at`、`kind` 等文本字段非空；`metadata`（评论）与 `payload`（活动）
  为字符串或 null，按数据库 TEXT 原样传输。
- 未知文档字段允许存在并保留；`validate_field_hlcs` 只接受白名单字段。
- `validate_change` 额外校验 upsert 的 payload 存在、文档 `id` 等于
  `entity_id`，以及 issue/activity 不允许 delete。

#### 合并语义（`sync-core::merge`）

- 新实体：整条插入 payload，`field_hlcs` 原样保存，`updated_hlc = change.hlc`。
- `issue` 更新：只写 `field_hlcs` 中 HLC 严格更大的字段；相等视为幂等，
  更旧记入 `stale_fields`。未出现的字段不动；`id`/`created_at` 不重写。
- `project/label/comment/activity` 更新：`change.hlc > updated_hlc` 时整条胜出；
  相等幂等；更旧 stale。`created_at`/`id` 保留首次值。
- 删除：仅 `project/label/comment` 允许；删除 HLC 必须严格大于
  `updated_hlc`。删除是终态：墓碑 `field_hlcs = {}`、payload 保留（未知实体
  写 `{}`），之后任何 upsert 返回 `deleted`；较旧删除返回 `stale`。
- `number` 不在 core 特殊处理：由服务器在调用合并前剥离/改写（见 §6）。
- 结果类型 `UpsertOutcome` / `DeleteOutcome` 返回 `winning_fields`、
  `stale_fields`、`rejected`；`is_stale()` 对应当前实体没有字段胜出。

#### 限额与错误码

限额与 §7.8 一致，并在 `sync-core::protocol` 中提供常量：
push/pull 各 500 条与 4 MiB、单文档 256 KiB、号码段 1–1000（默认 100）。
HTTP 错误码见 §7.8；push 单条 `RejectedChange.code` 仅使用
`stale`、`deleted`、`invalid`。

协议冻结的验收命令：

```sh
cargo test -p lighthouse-task-board-sync-core
cargo clippy -p lighthouse-task-board-sync-core --all-targets -- -D warnings
cargo fmt --check
```

## 8. 客户端集成

### 8.1 配置与密钥存储

数据目录下新增：

```text
<data_dir>/
  sync.json        # enabled / server_url / device_name，权限 0600
  sync-key         # 一行完整密钥，权限 0600；不写数据库、不进日志
```

- 桌面端通过本地 API `PUT /api/sync/settings` 保存；后端写文件，前端永远
  拿不到完整密钥，只拿 `key_prefix`。
- **更改 `server_url` 时必须同时重新输入密钥**，防止本地 API 被滥用后把数据
  静默指向恶意服务器；只改设备名/启用开关不需要重输。
- 独立 `server` 也读写同一套文件；同一本地库只有一个同步所有者（租约）。
- 未来可把 `sync-key` 放进系统钥匙串；v1 与现有 `api-token` 一致，使用
  私有文件权限。Windows 下放在应用数据目录，要求用户目录 ACL 受保护。
- 私有 CA 场景通过可选的 `sync.ca_pem` 配置客户端信任根；不提供“跳过 TLS
  校验”开关。

### 8.2 本地同步 API（仅本机）

沿用现有本地 Bearer + `X-Tenant-ID` 中间件：

| 方法 | 路径 | 作用 |
| --- | --- | --- |
| GET | `/api/sync/settings` | 返回配置（密钥掩码） |
| PUT | `/api/sync/settings` | 保存 URL/设备名/密钥/启用开关；切换远程身份时接受 `force` |
| DELETE | `/api/sync/settings?force=true` | 停止同步并删除本机密钥与配置文件；同步表保留 |
| POST | `/api/sync/test` | 用当前或临时凭据调用服务器 `info` |
| POST | `/api/sync/bootstrap` | 把本机现有数据上传到空服务器（种子设备） |
| POST | `/api/sync/restore` | 从服务器快照恢复/重建本机 |
| POST | `/api/sync/run` | 立即执行一轮 |
| GET | `/api/sync/status` | 状态、待推送数、游标、最近错误、冲突数、号码余额、SSE 连接 |
| GET | `/api/sync/conflicts` | 最近冲突 |
| POST | `/api/sync/conflicts/{id}/dismiss` | 删除一条冲突记录 |

切换 `server_url` / 设备身份会重置游标并清空 outbox；outbox 非空时 PUT 与
DELETE 都要求显式 `force`，否则返回 409 `sync_outbox_not_empty`，设置不落盘。

状态机：`disabled → connecting → idle → syncing → idle`；首次接入还有
`needs_bootstrap`（服务器为空）和 `needs_restore`（本机为空/需要重建）；
异常分支 `offline`（网络）、`auth_failed`（401）、`reset_required`（409）、
`config_error`。UI 只需展示状态和建议动作。`status.sse_connected` 表示当前
`/api/sync/events` 是否已连接。

### 8.3 AppState 与生命周期

`AppState` 新增：

```rust
pub sync: Arc<SyncService>,
```

- `SyncService` 持有 `pool`、`write_lock`、`events`、`AppConfig`、
  `reqwest::Client` 和内存状态。
- `AppState::initialize_with_token` 在数据库初始化后调用 `sync.prepare()`：
  - 读取设置；启用则尝试获取租约、安装触发器；
  - 未启用且本进程持有租约则删除触发器并释放；
  - 未启用且租约在别处则什么都不做（不能删别人的触发器）。
- 启动 worker、租约续期任务和 SSE 监听；`shutdown_runs` / `shutdown` 先停止
  这三个任务、释放租约，再关闭连接池。桌面 `ExitRequested`、独立 `server` 的
  优雅关闭和 `sync-server` 的 Ctrl-C 都走各自的 shutdown 路径。
- 租约细节：`owner` 是进程实例 UUID；独立任务每 20 秒续期一次（不依赖网络
  轮次），60 秒未续期视为过期，可被其它进程接管。进程正常退出时主动释放。
  非租约持有者只写业务表，不做 capture/push/pull/apply，也不安装/删除触发器。
- SSE：持有租约时连接 `GET /api/sync/events`；收到 `sync.available` 且游标
  领先就立即唤醒 worker。连接断开后按 3 秒起、最长 30 秒退避重连；未连接时
  worker 保持 3 秒轮询，连接时降到 30 秒兜底。SSE 断开不影响 push。
- `with_write_tx` 不直接 hook 同步；worker 2–3 秒轮询 `sync_dirty` 即可。
  捕获、推送、拉取、应用都由 worker 串行执行。
- 现有桌面 `ExitRequested`、独立 `server` 的优雅关闭都要调用新的 shutdown。

本地同步事务有两个入口：

- `with_write_tx`：业务写，提交后 bump `board_revision`；
- `with_internal_write_tx`：capture / outbox / state 写，**不** bump；
- `apply` 使用 `with_write_tx`，一页只 bump 一次。

### 8.4 触发器安装

- 迁移只建表，不建触发器。
- `prepare()` 在启用且拿到租约后执行一组 `CREATE TRIGGER IF NOT EXISTS`；
  禁用且持有租约时执行 `DROP TRIGGER IF EXISTS`。
- 安装触发器后先对全库做一次初始脏标记（所有实体 `["*"]`，`dirty_at_ms`
  取实体 `updated_at`/`created_at` 解析值，失败时用当前时间），让首次启用
  时的现有数据也能被捕获；如果服务器是空工作区，客户端走 bootstrap，而不是
  逐条 push。
- 运行时启用/停用同步（设置页切换）与启动时一样，在写锁内完成触发器安装/
  删除和初始脏标记，避免与正在进行的业务写交错。
- `sync_guard` 由迁移创建并保持 `applying = 0`；应用事务负责在事务内置 1/0。

### 8.5 首次接入流程

**服务器为空，本机已有数据（种子设备）**

1. 用户输入 URL + 密钥，`test` 调 `info`，确认 `initialized=false`；
2. 提示“将本机数据作为工作区初始数据”，确认后先 `VACUUM INTO` 备份；
3. 客户端直接读取本地表生成全部文档（不依赖 dirty），按依赖顺序流式
   `POST /api/sync/bootstrap`；
4. 服务器返回 cursor / next_number；客户端为所有实体写
   `sync_entity_state`，清空 bootstrap 期间产生的 dirty/outbox，设置游标并
   ack，预留号码段；
5. 启用触发器，进入正常同步。

**服务器已有数据，本机为空**

1. `info` 确认已初始化；
2. 提示“从服务器恢复”，确认后备份；
3. `GET /api/sync/snapshot` 流式应用：project → label → issue → comment →
   activity；
4. 设置 cursor、ack、预留号码段，清空启用时生成的初始脏标记，启用触发器。

本机并非真正空库：迁移会种下本地租户、状态和默认项目。快照应用时：

- 默认项目 id 是确定性的 `default-<tenant>`，通常与服务器一致，按字段合并；
- 服务器没有的本地默认项目保留并标脏，下一轮推送；
- 状态/租户由迁移保证一致，协议版本不匹配则拒绝启用。

**服务器已有数据，本机也有数据（合并，后续阶段）**

v1 先支持“种子 + 空设备加入”；两台都已有大量数据的合并放在第三阶段，
因为它需要一次性的 id 重映射：

1. 预检并备份；
2. 项目按 id、再按 trim 后名称匹配；标签同理；
3. 本机项目/标签映射到服务器 id，重写卡片的 `project_id` / `label_ids`；
   无法匹配的作为新实体上传；
4. 本地卡片全部作为普通 upsert 推送，服务器重排冲突号码并返回映射；
5. 推送完成后拉快照，应用服务器已有实体；
6. 进入正常同步。

匹配规则必须确定性：按 id 优先，再按名称大小写不敏感匹配，多个同名时取 id
字典序最小；仍然冲突的走 §5.4 的重命名规则。

### 8.6 设置页

Settings 页新增“数据同步”卡片（v1 默认显示，不需要开发开关）：

- 服务器地址、设备名称、密钥（password 输入，保存后只显示 12 字符掩码）；
- “测试连接”显示工作区名、设备名、协议版本；失败时展示可读错误；
- “启用同步”开关、“立即同步”；
- 状态徽标：`已同步 / 同步中 / 离线 / 待处理 N 条 / 需要重新下载 / 密钥被吊销`
  等全部状态；同时展示待推送、待捕获、最近同步、最近捕获、冲突数、号码段
  剩余、SSE 连接与租约状态；
- 首次接入引导：`needs_bootstrap` 显示“上传本机数据”，`needs_restore` /
  `reset_required` 显示“从服务器恢复/重新下载”，都需要二次确认；
- `auth_failed` 提示用 `sync-server key rotate <设备名>` 轮换后粘贴新密钥；
- 危险操作：“断开并清除配置”与切换服务器/设备时的二次确认；outbox 非空时
  后端返回 409，前端明确提示会丢弃多少条未推送变更；
- 冲突列表：实体、字段、本地值、远端值、时间、来源设备，可复制本地值/忽略，
  空状态有文案；不阻塞卡片编辑。
- 同步设置卡片每 3 秒刷新本机状态；看板内容仍由既有 `board_revision` 轮询刷新。

不在卡片时间线里自动插入同步冲突评论，避免噪音。

## 9. 安全模型

| 面 | 措施 |
| --- | --- |
| 传输 | 默认要求 HTTPS；服务器绑定回环 + 反向代理终止 TLS；非回环明文需显式开关 |
| 鉴权 | 每设备 256-bit 密钥；服务端只存 SHA-256；常量时间比较；无账号/会话 |
| 密钥生命周期 | 创建只显示一次；可轮换、吊销；日志只出现前缀；文件 0600 |
| 枚举/暴力 | 密钥高熵；失败按 IP 限速；设备不存在也做假比较 |
| 请求体 | 全局 4 MiB；单文档 256 KiB；Axum body limit + 协议校验 |
| 重放/幂等 | `op_id` 唯一；HLC 节点绑定设备；TLS 防窃听 |
| 日志 | 不记录 Authorization、密钥、payload；记录设备 id、条数、耗时 |
| 数据可见性 | 服务器运营者可读明文；v1 不做 E2EE；磁盘/备份需加密或受控 |
| 撤销 | `revoked_at` 立即生效；已同步数据保留，不自动删除 |
| 备份 | 迁移前自动备份；备份含明文数据，按敏感数据保护 |
| 多进程 | 本地库租约，只有一个同步所有者；避免重复上报与触发器竞争 |
| 归档保护 | 同步不提供卡片删除；保留现有“只能人工归档”的约束 |

不做 E2EE 的原因：服务器需要按字段合并、生成快照和处理引用；如果客户端
加密整个文档，服务器只能做不透明 LWW，字段级合并和冲突提示都会失效。若未来
需要，可只加密 `title/description/body` 等敏感字段，字段名和 HLC 仍明文，
但这会显著增加复杂度，作为后续选项。

## 10. 边界情况

| 场景 | 结果 |
| --- | --- |
| A、B 离线改不同字段 | 字段级合并，两边都保留 |
| A、B 离线改同一字段 | HLC 较新者胜；败者设备写冲突记录，内容可查 |
| 删除与编辑并发 | 删除是终态；晚到的 upsert 返回 `deleted`；编辑方记录冲突 |
| 号码段耗尽且离线 | 创建失败并提示联网；不生成可能撞号的卡片 |
| 首次合并号码冲突 | 服务器分配新号码，push 响应返回映射，客户端先应用映射再拉取 |
| 项目/标签重名 | 远端实体确定性重命名（id 前 8 位），标脏同步；记录冲突 |
| 远端项目被删但本机卡片引用 | 卡片改到默认项目并标脏，再删项目 |
| 评论父级缺失 | 置空为根评论，保留内容 |
| 父任务成环 | 撤销本次 `parent_id`，记录冲突 |
| 时钟偏差 | 客户端用服务器偏移修正；服务器拒绝超过 10 分钟的 HLC |
| 游标早于清理点 | `409 reset_required`；快照重建 |
| 重复 push（响应丢失） | `op_id` 幂等，不重复追加 change |
| 协议版本不一致 | 426，提示升级；不做半兼容合并 |
| 两个进程共享本地库 | 租约保证只有一个捕获/推送；另一个进程只写业务表 |
| 快照重建时本地有运行历史 | 不物理删除卡片；服务器没有的卡片改为归档，保留 run 外键；缺失的评论/活动可删除，项目/标签走删除兜底 |
| 本地有未推送变更时要求 reset | 先把 outbox 导出到 `sync-recovery-<ts>.json`，快照恢复后重新入队重放；HLC 决定胜负，不静默丢弃 |
| 旧客户端不认识新字段 | 忽略新字段；再次推送时不带该字段，服务器保留 |
| 旧客户端不认识新实体类型 | 协议版本不匹配则拒绝同步；要求升级 |

## 11. 容量与性能

- **本地**：每实体一行 `sync_entity_state`；`sync_dirty` 通常只有几行；
  outbox 只在离线时增长。10k 卡片、50k 评论的看板仍在 SQLite 舒适区。
  outbox 建议设软上限（例如 50k 行 / 100 MiB），超过后暂停捕获新变更并在
  状态里提示，但绝不丢弃已有变更。
- **服务器**：单写者，push 一批 500 条在一个事务内；`change` 按 seq 索引；
  快照流式读取。个人/小团队（几台到几十台设备、每分钟几十次写）足够。
- **日志增长**：每次编辑一条 change，包含完整文档；描述/评论最大 20k 字符。
  按每天 10k 次变更、平均 2 KiB 估算约 20 MiB/天；30 天保留约 600 MiB。
  后续可把 change 的 payload 改为“仅胜出字段的补丁”以降低体积，协议不变。
- **快照**：NDJSON + gzip；服务端流式，不在内存拼整库；客户端分批应用，
  避免长事务。
- **延迟**：正常联网 2–5 秒内看到对方修改；SSE 可降到 1 秒内。离线时无额外
  延迟，只有 outbox 写入。
- **扩展路径**：若单机 SQLite 成为瓶颈，保持协议不变，把 `sync-server` 的
  store 换成 PostgreSQL；文档模型可以直接映射到 `jsonb`。多工作区则需要给
  `device/change/entity` 加 `workspace_id`。

## 12. 实施计划

### 阶段 0：协议与合并核心

- 已完成（2026-12-10）：HLC、协议 DTO、实体字段表、文档校验、合并函数在
  `crates/sync-core`；`protocol = 1` 冻结，见 §7.9。
- 单元测试 + 属性测试：HLC 单调、字段合并可交换、删除终态、幂等。
- 在 workspace `members` 加入新 crate（`sync-server` 可与阶段 1 一起加）。

### 阶段 1：服务器核心（已完成）

- `crates/sync-server`：SQLite schema、迁移备份、密钥 CLI、鉴权中间件。
- `info` / `push` / `pull` / `snapshot` / `ack` / `numbers/reserve`。
- 服务器集成测试：鉴权、幂等、stale/deleted、号码重排、游标、快照。
- 部署文件：Dockerfile、compose、Caddyfile、systemd。

### 阶段 2：客户端核心（已完成）

- 迁移 `0011_sync.sql`：sync 表；触发器由代码安装。
- `modules/sync`：documents、capture、apply、client、service、api。
- `/api/sync/settings|status|test|run` 本地接口；Settings 页同步卡片。
- 种子设备 bootstrap、空设备 snapshot 加入。
- 卡片创建接入号码段（`ensure_number_block` + `repo::next_number` 分支）。
- 生命周期：启动 prepare、关闭停止、租约。

### 阶段 3：完整体验（已完成，M6-09 延后到 v1.1）

- SSE 通知、自动重试/退避、网络恢复触发。
- 冲突列表 UI、状态徽标、托盘/标题提示（可选）。
- 已有数据设备的合并流程（项目/标签按名称映射、号码重排）。
- 清理任务、墓碑保留、`VACUUM`、备份脚本。
- 快照重建和 outbox 导出恢复。

### 阶段 4：可选演进

- 系统钥匙串存储密钥。
- 只读 Web 视图（从 `entity` 文档生成，不暴露写接口）。
- 运行摘要同步（不同步日志）。
- 敏感字段 E2EE。
- 多工作区/账号（`workspace_id` + 用户表 + 权限）。

### 验收清单（v1）

- 两台设备 A/B + 一个服务器：A 建卡，B 在一个同步周期内看到。
- A 离线改描述、B 在线改状态；联网后两边都有两个修改。
- A/B 同时改标题；后编辑者胜，败者本地有冲突记录，两边最终一致。
- A 离线建 3 张卡、B 离线建 2 张卡；号码不冲突。
- A 删除标签，B 同时给卡片加该标签；同步后标签消失，卡片不引用它。
- 重复 push（模拟响应丢失）不产生重复 change。
- 服务器重启、客户端断线重连后游标继续。
- 历史被清理后客户端收到 `reset_required` 并能用快照恢复。
- 吊销密钥后设备立即 401，UI 提示。
- 服务器时钟与设备时钟偏差 10 分钟时仍能收敛（客户端修正偏移）。
- 10k 卡片快照流式导入不 OOM，单次事务时间可接受。
- 服务器日志中没有完整密钥、Authorization 或文档内容。

## 13. 测试策略

- **sync-core**：纯函数单测；用 `proptest` 生成随机变更集，验证不同应用顺序
  得到相同文档（字段级 LWW 的交换律/结合律）、删除终态、幂等。
- **sync-server**：临时 SQLite + `tower::ServiceExt::oneshot`；覆盖鉴权、
  吊销、协议版本、幂等、stale、tombstone、号码段/重排、快照一致性、清理、
  限速。
- **backend 同步客户端**：两个临时本地库 + 进程内服务器（或一个真实的
  `sync-server` 监听临时端口）；覆盖捕获、推送、拉取、冲突、快照、bootstrap、
  租约、触发器安装/卸载、运行回写状态同步。
- **前端**：`src/api/sync.spec.ts`、Settings 同步卡片渲染与状态映射；沿用
  Vitest。
- **手工联调**：两个桌面实例（不同 `--data-dir`）+ 一台服务器；测试断网、
  改系统时间、吊销密钥、重启服务器、清理历史。
- **命令**：`cargo test`、`cargo clippy --all-targets --all-features -- -D
  warnings`、`cargo fmt --check`、`npm test`、`npm run build`。

## 14. 待确认的决策

1. **同步范围**：是否确认只同步看板数据，不同步智能体配置和运行日志？
   如果希望跨设备看到运行历史，需要单独设计“运行摘要”实体。
2. **已有数据合并**：是否接受“项目/标签按名称匹配、号码由服务器重排”的
   一次性合并规则？还是 v1 只允许种子设备上传、其它设备从快照开始？
3. **部署环境**：公网 VPS + Caddy，还是局域网/ Tailscale？这决定 TLS、绑定
   地址和密钥分发方式。
4. **密钥存储**：v1 用 0600 文件（与现有 `api-token` 一致），还是直接上
   系统钥匙串？

## 15. v1 实现状态与代码地图

> 状态：M0–M6 已完成（2026-12-11），机器可读协议冻结在 `protocol = 1`。
> M6-09“两台已有数据设备的自动合并”按计划推迟到 v1.1，不阻塞 v1。

| 层 | 代码 |
| --- | --- |
| 协议、HLC、DTO、合并 | `crates/sync-core/src/{hlc,protocol,entity,merge}.rs` |
| 同步服务器 | `crates/sync-server/src/{db,auth,rate_limit,sse,maintenance}.rs`、`api/*`、`store/*` |
| 客户端捕获与 outbox | `crates/backend/src/modules/sync/{triggers,capture,documents}.rs` |
| 推送、拉取、应用、冲突 | `crates/backend/src/modules/sync/{push,apply}.rs` |
| 首次接入 | `crates/backend/src/modules/sync/{bootstrap,restore,numbers}.rs` |
| 生命周期、worker、SSE 客户端 | `crates/backend/src/modules/sync/{service,lease,client}.rs` |
| 本地 API | `crates/backend/src/modules/sync/{api,dto,config}.rs` |
| 设置与冲突 UI | `src/features/sync/{SyncSettings,ConflictList}.vue`、`useSync.ts` |
| 迁移 | `crates/backend/migrations/0011_sync.sql` |
| 端到端测试 | `crates/sync-e2e/tests/sync_convergence.rs`（A1–A12 + SSE 唤醒） |
| 冒烟脚本 | `scripts/sync-smoke.ps1` |
| 部署 | `deploy/sync-server/{Dockerfile,compose.yaml,Caddyfile,sync-server.service,README.md}` |

v1 已知限制：

- 只同步看板数据；不同步智能体配置、运行日志、本地文件。
- 服务器数据为明文，不做 E2EE；备份与磁盘需自行保护。
- 两台已有大量数据的设备不能自动合并（M6-09/v1.1）；v1 使用种子设备
  bootstrap + 空设备 restore。
- outbox 没有硬性软上限；极端长期离线时由 SQLite 容量决定。
- `retention_days`、`SYNC_MIN_FREE_BYTES` 等运维参数通过服务器数据库/环境变量
  配置，没有设置 UI。
