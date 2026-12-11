# 多设备同步实施方案（v1）

> 状态：执行方案（2026-12-10）。设计基线是 [sync.md](sync.md)；本文只讲
> “按什么顺序、改哪些文件、怎么验收”。每个任务有 ID、文件、步骤和验收命令，
> 可以直接作为实施清单或拆成看板卡片。
>
> 默认节奏：M0 → M1 → M2 → M3 → M4 → M5 → M6。单人全职粗估 25–35 人日
> （含测试、部署与手工验收），不含评审等待；可按实际节奏拉伸。M1 结束前
> 必须冻结协议，之后改协议要 bump `protocol`。

## 0. 锁定的默认决策

开始 M0 前确认以下默认值。要改其中任何一项，先改 [sync.md](sync.md) 和本文，
再动代码；不要在实现中途悄悄改协议。

| 决策 | v1 默认值 | 影响 |
| --- | --- | --- |
| 同步范围 | 项目、标签、卡片、评论、活动 | 不同步 agent / run / run_event |
| 拓扑 | 每台设备完整本地副本 + 独立 `sync-server` | 不是瘦客户端，不改现有本地 API |
| 合并 | 卡片字段级 HLC/LWW；其它实体记录级 LWW；删除终态 | 合并逻辑在 `sync-core` |
| 编号 | 服务器按设备发号码段，默认 100/段 | 离线可建卡，允许号码空洞 |
| 鉴权 | 每设备一把 256-bit 密钥，服务端存 SHA-256 | 无账号、无登录页 |
| 服务器存储 | SQLite 文档存储 + 追加 change log | 一个服务器一个工作区 |
| 客户端密钥存储 | 数据目录 `sync-key`，0600 | 与现有 `api-token` 一致；钥匙串留到 v1.1 |
| 部署 | 服务器绑定回环，Caddy/Nginx 终止 TLS | 内置 TLS 可选，不作为 v1 必做 |
| 已有数据合并 | v1 先支持“种子设备上传 + 空设备快照加入” | 两台都有数据的自动合并放 M6-09 |
| 功能开关 | 没有 `sync.json` 就是关闭 | 默认不影响任何现有行为 |

## 1. 执行规则

1. **同步默认关闭**：没有配置文件时，后端不安装触发器、不启动 worker、
   不产生 outbox。任何阶段出问题，删掉 `sync.json` 或关闭开关即可回到旧行为。
2. **迁移只加不减**：客户端 `0011_sync.sql`、服务器 `0001_init.sql` 都是
   追加式；迁移前自动备份（复用现有 `VACUUM INTO` 模式）。
3. **协议先冻结**：M1 结束时冻结 HLC 格式、实体字段、DTO、错误码、限额；
   后续变更必须更新 [sync.md](sync.md) 并 bump `protocol`。
4. **不破坏现有链路**：本地 HTTP API、`tb`、agent 运行、SSE、拖拽、归档
   规则都不变；同步是旁路。
5. **一个里程碑一个可合并状态**：每个 PR 自己带测试和文档；M6 之前同步
   设置入口用开发开关隐藏（或只在开发构建显示），避免普通用户提前打开
   未完成的链路。
6. **测试命令**：每个任务写自己的最小验收；每个里程碑结束跑完整门禁
   （§5.1）。
7. **代码约定**：遵循 [AGENTS.md](../AGENTS.md) 与 [framework.md](framework.md)；
   `mod.rs` 只放声明；Rust 用 `cargo fmt` + clippy；Vue 用
   `<script setup lang="ts">`、zod schema、`apiFetch`。
8. **数据安全**：任何会重写大量本地数据的操作（bootstrap、restore、merge）
   前先 `VACUUM INTO` 备份；outbox 永不静默丢弃。

### 1.1 第一天怎么开始

```text
1. 建分支 feat/sync-core（或按 PR 计划建 feat/sync-server）。
2. 执行 M0-01，记录基线命令结果。
3. 执行 M0-02，加两个 crate 骨架，cargo check 通过。
4. 执行 M1-01（HLC），按验收命令跑通。
5. 按 M1 剩余任务推进，M1 结束前完成协议冻结。
```

不要先写 UI，也不要先接服务器；先把 `sync-core` 的 HLC/合并测试跑通，
后面服务器和客户端都复用它。

## 2. 里程碑总览

| 里程碑 | 目标 | 主要产出 | 出口条件 | 规模 |
| --- | --- | --- | --- | --- |
| M0 准备 | 工作区、基线、文档挂接 | 两个新 crate 骨架 | `cargo check` 与现有测试全绿 | S |
| M1 协议核心 | HLC、DTO、文档校验、合并 | `sync-core` + 测试 | 属性测试通过，协议冻结 | M |
| M2 服务器基础 | 配置、SQLite、密钥、鉴权、info | 可启动的 `sync-server` | `info` 可用，鉴权/吊销正确 | M |
| M3 服务器同步 | push/pull/snapshot/bootstrap/号码/清理 | 完整中继 API | 服务器集成测试 + curl 验收 | L |
| M4 客户端基础 | 迁移、触发器、捕获、租约、本地 API | 本地 outbox 可工作 | 开关关闭时零回归；开启后能捕获 | L |
| M5 客户端同步 | 传输、推送、拉取、应用、快照、号码 | 两台设备可收敛 | e2e 收敛测试通过 | L |
| M6 体验与上线 | UI、冲突、SSE、运维、部署 | 可部署 v1 | 手工双设备验收 + 部署清单 | M |

### 2.1 看板卡片

本计划已按里程碑拆成 Lighthouse Task Board 卡片（项目
`lighthouse-task-board`）：

| 里程碑 | 卡片 | 初始状态 |
| --- | --- | --- |
| M0 准备 | #2 多设备同步 M0：准备与基线 | todo |
| M1 协议核心 | #3 多设备同步 M1：协议与合并核心 | backlog |
| M2 服务器基础 | #4 多设备同步 M2：同步服务器基础 | backlog |
| M3 服务器同步 | #5 多设备同步 M3：服务器同步 API | backlog |
| M4 客户端基础 | #6 多设备同步 M4：客户端捕获与本地基础 | backlog |
| M5 客户端闭环 | #7 多设备同步 M5：客户端同步闭环 | backlog |
| M6 体验与上线 | #8 多设备同步 M6：体验、运维与 v1 上线 | done |

执行时按卡片状态推进：完成一张后把下一张从 `backlog` 移到 `todo`，开工移到
`in_progress`，验收证据写评论后再移到 `done`。

截至 2026-12-10：M0 #2 已完成（done）；M1 #3 仍在 backlog，确认开工后移入
`in_progress`。后续状态以看板为准。

### 2.2 依赖关系

```text
M0 ──► M1 ──► M2 ──► M3 ──┐
             └────────────┴──► M4 ──► M5 ──► M6
```

M4 可以在 M3 后半段并行开始（客户端只依赖 `sync-core` 和协议），但 M5 的
端到端测试需要 M3 完成。

## 3. 详细任务

### M0：准备与基线

- [ ] **M0-01 记录基线**
  - 目标：确认改动前仓库是绿的，后续失败能判断是否由同步引入。
  - 步骤：在干净分支运行 `cargo test`、`npm test`、`npm run build`、
    `cargo clippy --all-targets --all-features -- -D warnings`、
    `cargo fmt --check`；把结果记在 PR 描述里。
  - 验收：命令全部通过；若有既有失败，单独记录并在后续对比。
  - 规模：S。

- [ ] **M0-02 建立 crate 骨架**
  - 文件：根 `Cargo.toml`、`crates/sync-core/Cargo.toml`、
    `crates/sync-server/Cargo.toml`、两个 `src/lib.rs`/`src/main.rs`。
  - 步骤：workspace `members` 加入
    `crates/sync-core`、`crates/sync-server`；`sync-core` 依赖
    serde/serde_json/thiserror/uuid（dev-dep `proptest`）；`sync-server` 依赖
    `lighthouse-task-board-sync-core`、axum、tokio、sqlx-sqlite、clap、
    sha2、subtle、getrandom、hex、tracing、tower-http、time、
    tokio-stream、futures-util、http-body-util。
  - 验收：`cargo check`、`cargo test -p lighthouse-task-board-sync-core`
    （空测试也算通过）。
  - 规模：S。

- [ ] **M0-03 文档挂接**
  - 文件：`docs/README.md`、`docs/sync.md`、根 `README.md`。
  - 步骤：文档索引加入本文；`sync.md` 顶部链接到本文；根 README 文档列表
    加入“实施方案”。
  - 验收：链接可打开；文档地图的“单一事实来源”不重复描述协议细节。
  - 规模：S。

### M1：协议与合并核心

- [ ] **M1-01 HLC**
  - 文件：`crates/sync-core/src/hlc.rs`。
  - 步骤：
    - `Hlc { physical_ms: u64, counter: u32, node: Uuid }`；
    - `Display`/`FromStr` 使用固定宽度
      `%016x-%04x-<uuid>`；serde 按字符串序列化；
    - `Ord` 按 `(physical_ms, counter, node)`；
    - `next(last: Option<&Hlc>, now_ms: u64, node: Uuid) -> Hlc`：时钟回退
      保持 physical 并递增 counter；counter 溢出时 physical + 1、counter = 0；
    - `observe(last, remote, now_ms)`：把本机时钟推进到所见最大值，供快照/
      拉取后更新 `last_hlc`。
  - 验收：格式往返、排序、节点决胜、回退、溢出测试通过。
  - 规模：S。

- [ ] **M1-02 协议 DTO**
  - 文件：`crates/sync-core/src/protocol.rs`。
  - 步骤：定义 `EntityType`（`project/label/issue/comment/activity`）、
    `ChangeOp`（`upsert/delete`）、`Change`、`PushRequest/Response`、
    `RejectedChange`、`NumberReassignment`、`PullResponse`、`SnapshotLine`、
    `InfoResponse`、`EntityResponse`、`ReserveRequest/Response`、
    `AckRequest/Response`、`ApiErrorBody`。字段名与 [sync.md](sync.md) §7.4
    完全一致。
  - 验收：JSON 往返测试；未知字段被忽略；`field_hlcs` 用 `BTreeMap<String,Hlc>`。
  - 规模：S。

- [ ] **M1-03 实体文档与校验**
  - 文件：`crates/sync-core/src/entity.rs`。
  - 步骤：
    - 每类实体一个字段白名单和必填字段表（见 [sync.md](sync.md) §4）；
    - `validate_document(kind, &Value)`：检查必填、类型、长度（issue title
      1–200、description ≤20000、comment body 1–20000、project name ≤60、
      label name ≤40、颜色 `#RRGGBB`、状态/优先级枚举）；
    - 允许非 UUID 的实体 id（默认项目 `default-<tenant>`），长度 ≤128；
    - `validate_field_hlcs`：字段必须在白名单内，HLC 可解析；
    - 未知字段保留，不拒绝。
  - 验收：每类实体的合法/非法样例测试；超长/缺字段/坏枚举全部覆盖。
  - 规模：M。

- [ ] **M1-04 合并算法**
  - 文件：`crates/sync-core/src/merge.rs`。
  - 步骤：
    - `EntityState { payload, field_hlcs, updated_hlc, deleted }`；
    - `merge_upsert(current, change) -> UpsertOutcome`：`issue` 逐字段比较；
      其它实体整条比较 `updated_hlc`；相等视为幂等；`created_at` 后续忽略；
    - `merge_delete(current, hlc) -> DeleteOutcome`：未删除且删除 HLC 更新才
      生效；已删除则幂等；较旧返回 stale；
    - 不在 core 里特殊处理 `number`：由服务器在调用前剥离/改写；
    - 返回 `winning_fields`、`stale`、合并后的 state。
  - 验收：新实体、部分胜出、全 stale、相等、删除/编辑竞争、未知字段保留。
  - 规模：M。

- [ ] **M1-05 属性测试与协议冻结**
  - 文件：`crates/sync-core/tests/` 或模块内 `#[cfg(test)]`；设计文档。
  - 步骤：
    - 用 `proptest` 生成随机 HLC/变更集，验证：
      同一实体不同应用顺序结果一致、重复应用幂等、删除终态；
    - 把 HLC 格式、DTO 字段、错误码、限额写进 [sync.md](sync.md)，标记
      `protocol = 1` 冻结；
    - 运行 `cargo test -p lighthouse-task-board-sync-core`。
  - 验收：属性测试通过；协议文档与 DTO 字段逐项对照无差异。
  - 规模：M。

**M1 出口**：`sync-core` 可被服务器和客户端共用；协议冻结。此后任何字段/
格式变更都需要 bump 协议版本，并在 PR 里说明兼容性。

### M2：服务器基础

- [x] **M2-01 服务器配置与 CLI**
  - 文件：`crates/sync-server/src/{main,config}.rs`。
  - 步骤：clap 子命令 `init`、`serve`、`key create|list|rotate|revoke`；
    参数 `--data-dir`、`--bind`（默认 `127.0.0.1:17830`）、
    `--tls-cert/--tls-key`、`--allow-insecure-http`、`--trust-proxy`；
    环境变量 `SYNC_DATA_DIR/SYNC_BIND/SYNC_LOG`。
  - 验收：`--help` 完整；无 TLS 绑定非回环地址时拒绝启动（除非显式开关）。
  - 规模：S。

- [x] **M2-02 数据库与迁移**
  - 文件：`crates/sync-server/src/db.rs`、`migrations/0001_init.sql`。
  - 步骤：
    - SQLite 连接：WAL、`synchronous=NORMAL`、外键、5s busy timeout；
    - 迁移前若有待执行迁移，`VACUUM INTO` 备份 + `integrity_check`，失败恢复；
    - 迁移建表：`workspace/device/entity/change/number_counter/number_block/
      issue_number/meta`，索引与 `json_valid` CHECK；
    - `ensure_workspace(name)`、`ensure_number_counter()` 由代码在 `init/serve`
      调用；不要用迁移生成随机 UUID。
  - 验收：临时目录重复启动幂等；备份/恢复测试；`PRAGMA journal_mode=wal`。
  - 规模：M。

- [x] **M2-03 设备与密钥存储**
  - 文件：`crates/sync-server/src/store/devices.rs`、`auth.rs`。
  - 步骤：
    - 密钥格式 `lstb_<device_uuid>_<64 hex>`；生成 32 字节随机数；
    - 存 `SHA-256(key)` hex 和 `key_prefix`；比较用 `subtle::ConstantTimeEq`；
    - `create/list/rotate/revoke/find/update_last_seen/update_ack/update_name`；
    - 日志只允许设备 id + 前缀。
  - 验收：创建/轮换/吊销测试；哈希不存明文；错误密钥不泄露设备是否存在。
  - 规模：M。

- [x] **M2-04 实体、变更与元数据存储**
  - 文件：`crates/sync-server/src/store/{entities,changes,meta,numbers}.rs`。
  - 步骤：
    - `entity` 读取/写入/软删除/快照分页；
    - `change` 追加、按游标分页、最大 seq、清理；
    - `meta` 读写 `pruned_through/initialized_at/retention_days`；
    - `numbers` 预留/计数器/号码占用查询。
  - 验收：SQL 单测 + 并发写（单写者）测试；游标分页无重复/遗漏。
  - 规模：M。

- [x] **M2-05 鉴权中间件与错误模型**
  - 文件：`crates/sync-server/src/{auth,error}.rs`。
  - 步骤：Bearer 解析、设备查找、哈希比较、吊销检查、失败限速；
    统一 `{"error":{"code","message","request_id"}}`；请求 ID 中间件；
    `DefaultBodyLimit`。
  - 验收：401/401 revoked/429 测试；错误体不含内部细节。
  - 规模：M。

- [x] **M2-06 基础路由**
  - 文件：`crates/sync-server/src/{lib,api/mod,api/health,api/info,api/device}.rs`。
  - 步骤：`GET /api/health` 公开；`GET /api/sync/info`；
    `PATCH /api/sync/device`；`router(state)` 统一装配。
  - 验收：`curl` 健康检查/带密钥 info/无密钥 401/改名成功。
  - 规模：S。

- [x] **M2-07 管理 CLI**
  - 文件：`crates/sync-server/src/admin.rs`。
  - 步骤：直接打开同一 SQLite；`key create` 只打印一次完整密钥；
    `key list` 打印 id/名称/前缀/最后在线/ack/是否吊销；`key rotate` 保留
    设备 id 和号码段；`key revoke` 立即生效。
  - 验收：CLI 测试 + 手工验证服务器运行中创建/吊销密钥后请求立即变化。
  - 规模：S。

- [x] **M2-08 服务器测试基座**
  - 文件：`crates/sync-server/src/test_support.rs`（公开 feature
    `test-support` 或 `pub` 测试辅助）。
  - 步骤：临时 DB、创建设备/密钥、`oneshot` 请求、JSON 解析；
    提供 `TestHub`：在 `127.0.0.1:0` 真实监听一个临时端口，返回
    `{base_url, keys, shutdown}`，供 M3/M5 的客户端走真实 HTTP。
  - 验收：M2 路由测试全部使用该基座，不重复样板。
  - 规模：S。

**M2 出口**：`sync-server` 能启动、签发/吊销密钥、返回 info；数据库
迁移/备份可用；鉴权测试全绿。

> 2026-12-11 完成：`crates/sync-server` 已提供 CLI、SQLite 迁移/备份、
> 设备密钥、鉴权、`health/info/device` 与 `TestHub`；内置 TLS 可选。
> push/pull/snapshot 等数据面接口留到 M3。

### M3：服务器同步 API

- [x] **M3-01 push**
  - 文件：`crates/sync-server/src/api/push.rs`、`merge.rs`。
  - 步骤：
    - 校验 `base_cursor`、协议、批量/字节限额；
    - 幂等：`op_id` 已存在直接 accepted；
    - 逐条校验实体、HLC node = 设备 id、字段 HLC node；
    - 新实体/更新/删除按 [sync.md](sync.md) §7.5 合并；
    - 号码：新卡片校验号码段，冲突/越界则分配并返回 mapping；更新忽略 number；
    - 追加 change、更新 `last_seen`、提交、广播 SSE 游标；
    - 单条语义拒绝放 `rejected`，HTTP 200；数据库错误整批回滚。
  - 验收：新/改/stale/相等/deleted/幂等/号码重排/base_cursor reset/多条目。
  - 规模：L。

- [x] **M3-02 pull**
  - 文件：`crates/sync-server/src/api/pull.rs`。
  - 步骤：`since` 校验、`pruned_through` 409、按 seq 分页、字节截断、
    `has_more/latest_cursor`。
  - 验收：游标连续拉取、边界、删除载荷为 null。
  - 规模：M。

- [x] **M3-03 ack 与单实体读取**
  - 文件：`crates/sync-server/src/api/{ack,entity}.rs`。
  - 步骤：ack 单调更新；entity 返回当前文档/墓碑/404。
  - 验收：ack 不回退；entity 已删除返回 `deleted=true`。
  - 规模：S。

- [x] **M3-04 号码段**
  - 文件：`crates/sync-server/src/api/numbers.rs`、`store/numbers.rs`。
  - 步骤：`reserve` 幂等、事务内推进 counter、写 block；`count` 1–1000。
  - 验收：重复 reservation_id 返回同一段；并发预留不重叠。
  - 规模：S。

- [x] **M3-05 快照**
  - 文件：`crates/sync-server/src/api/snapshot.rs`。
  - 步骤：只读事务取 cursor，按 project→label→issue→comment→activity
    流式 NDJSON；最后 `end {cursor,next_number}`；客户端断开中止；
    分页批量读，不整库进内存。
  - 验收：大快照流式测试；快照期间写入不被包含但随后可 pull。
  - 规模：L。

- [x] **M3-06 bootstrap**
  - 文件：`crates/sync-server/src/api/bootstrap.rs`。
  - 步骤：仅空工作区；NDJSON 流式解析；单事务写 entity/change；导入
    issue_number、counter=max+1、`meta.initialized_at`；服务器生成 op_id；
    路由级放宽 body limit（默认 256 MiB）。
  - 验收：空工作区成功；非空 409；中途断开回滚；大数据流式。
  - 规模：L。

- [x] **M3-07 SSE**
  - 文件：`crates/sync-server/src/{sse,api/events}.rs`。
  - 步骤：`broadcast::Sender<u64>`；push 提交后 200ms 去抖广播；
    事件 `sync.available {cursor}`；15s 心跳；慢消费者只丢通知。
  - 验收：两个连接都能收到；断开不阻塞 push。
  - 规模：S。

- [x] **M3-08 清理与保留**
  - 文件：`crates/sync-server/src/store/changes.rs` + 后台任务。
  - 步骤：活跃设备 ack 最小值、7 天保护、`pruned_through` 更新；
    墓碑保留 180 天；定期 VACUUM（手动/每周）。
  - 验收：清理后旧游标 pull/push 返回 409；活跃设备不受影响。
  - 规模：M。

- [x] **M3-09 限额、限速与日志**
  - 文件：`crates/sync-server/src/{auth,api/*}.rs`。
  - 步骤：push 500 条/4 MiB、文档 256 KiB、pull 500 条/4 MiB；
    失败认证 20 次/分钟/IP（`--trust-proxy` 才读 XFF）；日志带
    request_id/device_id/条数/耗时，不含 payload/密钥。
  - 验收：超限 413/429；日志抽查无敏感内容。
  - 规模：S。

- [x] **M3-10 服务器集成测试与 curl 验收**
  - 文件：`crates/sync-server/tests/` 或模块测试。
  - 步骤：覆盖 M3-01~09；提供一组 curl 命令：
    health → info → reserve → push → pull → ack → snapshot → bootstrap。
  - 验收：`cargo test -p lighthouse-task-board-sync-server` 全绿；
    curl 流程可复现。
  - 规模：M。

**M3 出口**：服务器可以独立完成一整套同步；不依赖客户端代码；测试覆盖
幂等、stale、删除、号码、快照、清理。

> 2026-12-11 完成：`crates/sync-server` 已提供 push（幂等/合并/号码重排/
> base_cursor）、pull（分页/字节上限）、ack、entity、numbers/reserve、
> snapshot（NDJSON 流式）、bootstrap（单事务导入）、SSE（200ms 去抖 +
> 15s 心跳）、保留清理与 VACUUM；整批写入使用 `BEGIN IMMEDIATE`。
> `tests/sync_api.rs` 覆盖上述路径；M2 的 63 项测试扩到 84 项。

### M4：客户端基础（同步仍默认关闭）

- [x] **M4-01 本地迁移 0011**
  - 文件：`crates/backend/migrations/0011_sync.sql`。
  - 步骤：建 `sync_meta/sync_dirty/sync_outbox/sync_entity_state/
    sync_conflict/sync_number_block/sync_lease/sync_guard`；索引；
    `sync_guard` 插一行 `applying=0`；**不建触发器**。
  - 验收：迁移测试；旧库升级后现有测试全绿；重复启动无备份。
  - 规模：M。

- [x] **M4-02 配置与密钥文件**
  - 文件：`crates/backend/src/modules/sync/{config,dto}.rs`。
  - 步骤：`sync.json`（enabled/server_url/device_name）、`sync-key`
    （单行完整密钥）；0600；读取失败降级为 disabled；Debug 掩码；
    解析密钥得到 device_id；URL 只允许 http/https 且去尾斜杠。
  - 验收：权限、掩码、损坏文件、无配置不启动同步。
  - 规模：S。

- [x] **M4-03 文档构建与应用**
  - 文件：`crates/backend/src/modules/sync/documents.rs`。
  - 步骤：
    - 行 → JSON：project/label/issue(+label_ids)/comment/activity；
      只包含同步字段；`metadata`/`payload` 保持字符串；
    - JSON → 行：新实体插入、字段合并后的整条写回、label_ids 替换；
      `revision + 1`、`updated_at = now`；
    - 删除：标签删除走级联，项目删除先把卡片改到默认项目，评论删除先删
      直接回复；
    - 引用兜底：project → 默认项目、parent → null、label 缺失丢弃；
    - 所有写入假定已在 `sync_guard` 事务内。
  - 验收：每类实体 roundtrip；字段不被多写/漏写；本地元数据不丢。
  - 规模：L。

- [x] **M4-04 触发器安装/卸载**
  - 文件：`crates/backend/src/modules/sync/triggers.rs`。
  - 步骤：
    - 按设计 §5.1 安装触发器：`issue` INSERT/UPDATE；`issue_label`
      INSERT/DELETE；`label` / `project` / `issue_comment`
      INSERT/UPDATE/DELETE；`issue_activity` INSERT；
    - 统一 `sync_guard.applying = 0` 条件；
    - 安装后做一次全库初始脏标记；卸载时 `DROP TRIGGER IF EXISTS`；
    - 只在持有租约时操作。
  - 验收：写卡片/移动/标签/评论/活动都产生正确字段脏记录；
    `applying=1` 时远端应用不产生脏记录；关闭后触发器不存在。
  - 规模：L。

- [x] **M4-05 捕获与 outbox**
  - 文件：`crates/backend/src/modules/sync/capture.rs`。
  - 步骤：
    - 提供 `capture_in_tx(tx)`（可嵌在 apply 事务里）和
      `capture_dirty(state)`（独立 internal tx）两个入口；
    - 在 `with_internal_write_tx` 里读 `sync_dirty`；
    - 按依赖顺序排序（upsert project→label→issue→comment→activity，
      delete 逆序在后）；
    - 生成文档、HLC（同批单调）、`op_id`（UUID v7）；
    - 写 outbox、更新 state、删 dirty；删除哨兵按行是否存在决定 op；
    - 不 bump `board_revision`。
  - 验收：捕获测试覆盖新建/修改/移动/删除/批量；崩溃后 dirty 可重捕；
    outbox 不重复；`capture_in_tx` 在 apply 事务内不额外提交。
  - 规模：L。

- [x] **M4-06 租约**
  - 文件：`crates/backend/src/modules/sync/lease.rs`。
  - 步骤：进程实例 UUID；`acquire/renew/release`；20s 续期，60s 过期；
    非持有者不捕获/推送/拉取/装触发器。
  - 验收：两个 `AppState` 共库时只有一个 owner；owner 崩溃/超时后可接管。
  - 规模：M。

- [x] **M4-07 AppState 与生命周期**
  - 文件：`crates/backend/src/lib.rs`、`modules/sync/{mod,service}.rs`。
  - 步骤：
    - `AppState` 加 `pub sync: Arc<SyncService>`；
    - `with_internal_write_tx`（不 bump revision）；
    - `initialize_with_token` 里 `sync.prepare()`（只做本地配置/租约/
      触发器，不做网络）、`sync.start()`；
    - 关闭时停止 worker、释放租约；
    - M4 阶段 worker 只跑 capture，不启用网络循环；M5 接入传输后再启动
      完整 push/pull 循环；
    - 服务器不可达不能让应用启动失败；状态置 offline 重试。
  - 验收：现有后端测试全绿；开关关闭时无触发器/线程/网络；关闭时无泄漏。
  - 规模：M。

- [x] **M4-08 本地同步 API**
  - 文件：`crates/backend/src/modules/sync/{api,dto}.rs`，注册到 `router`。
  - 步骤：`GET/PUT /api/sync/settings`、`POST /test`、`POST /bootstrap`、
    `POST /restore`、`POST /run`、`GET /status`、`GET /conflicts`、
    `POST /conflicts/{id}/dismiss`；密钥永不回传；改 URL 必须重输 key；
    状态枚举见设计 §8.2。
  - 验收：API 测试；无密钥返回掩码；URL 变更缺 key 返回 422。
  - 规模：M。

- [x] **M4-09 前端 API 与组合式函数**
  - 文件：`src/api/sync.ts`、`src/api/schemas.ts`、`src/api/keys.ts`、
    `src/features/sync/useSync.ts`。
  - 步骤：zod schema、`apiFetch` 调用、query key、mutation、
    失败降级；不直接用 fetch。
  - 验收：Vitest 覆盖 schema/请求/错误映射。
  - 规模：M。

- [x] **M4-10 设置页骨架**
  - 文件：`src/features/settings/SettingsPage.vue` 或
    `src/features/sync/SyncSettings.vue`。
  - 步骤：服务器地址、密钥（password）、设备名、测试连接、启用开关、
    状态占位；保存后刷新状态；未启用时不影响其它设置。
  - 验收：组件测试；手工打开设置页不报错；关闭时无同步请求。
  - 规模：M。

- [x] **M4-11 M4 回归测试**
  - 步骤：跑后端全量测试、前端测试/构建；手工确认开关关闭时看板/运行/
    CLI 全部正常；开启后本地写产生 outbox（不联网）。
  - 验收：零回归；无网络请求；outbox 行数随编辑增长。
  - 规模：S。

**M4 出口**：同步仍默认关闭；开启后本地捕获链路完整，但还没有真正的
推送/拉取。此阶段可以合并，不影响用户。

> 完成（2026-12-11）：迁移 0011、配置/密钥、文档构建与应用、14 个触发器、
> dirty → outbox 捕获、租约、AppState 生命周期、本地 API 与前端开发预览卡片
> 全部落地；后端 263 测试、前端 253 测试与两端构建通过。网络传输、
> bootstrap/snapshot、号码段接入卡片创建仍属于 M5。

### M5：客户端同步闭环

- [x] **M5-01 HTTP 传输**
  - 文件：`crates/backend/src/modules/sync/client.rs`、
    `crates/backend/Cargo.toml`。
  - 步骤：加入 reqwest（`rustls-tls`、`gzip`、`json`、`stream`，关闭默认
    特性）；实现 `info/push/pull/ack/snapshot/entity/reserve/device`；
    超时（connect 5s、普通 30s、快照 5min）；不跟随重定向；User-Agent；
    错误映射。
  - 验收：用 `sync-server` 测试基座做真实 HTTP 往返；401/409/429 映射正确。
  - 规模：M。

- [x] **M5-02 推送**
  - 文件：`crates/backend/src/modules/sync/{service,push}.rs`。
  - 步骤：按 seq/字节取 outbox；push；accepted/rejected 清理 outbox；
    rejected 当前实体走应用逻辑；number mapping 先落地；网络/5xx 退避；
    401/426 停止并置状态。
  - 验收：重复 push 幂等；断网重试；rejected 后本地收敛。
  - 规模：L。

- [x] **M5-03 拉取与应用**
  - 文件：`crates/backend/src/modules/sync/apply.rs`。
  - 步骤：
    - 取页后预扫描引用，缺依赖用 `GET entity` 在锁外补取；
    - 拿到写锁后开**同一个 `BEGIN IMMEDIATE` 事务**：先再 capture 一次，
      再设置 `sync_guard.applying=1`，按类型顺序 upsert、逆序 delete，
      逐字段合并，写冲突，更新 state/cursor；置 0、提交、bump 一次
      `board_revision`、发 `board.changed`；capture 与应用之间不能有第二个
      事务，否则别的进程可能在缝里写入；
    - 在锁内不发 HTTP；缺依赖回滚重试。
  - 验收：不同字段并发保留、同字段冲突记录、删除终态、引用兜底、
    UI 收到一次刷新；应用期间本地写被正确串行化。
  - 规模：L。

- [x] **M5-04 依赖补取**
  - 文件：`crates/backend/src/modules/sync/apply.rs`。
  - 步骤：扫描 page 的 project_id/label_ids/parent_id/comment parent；
    查本地缺失；批量 `GET entity`；把补取到的实体和 page 一起在同一个
    `sync_guard.applying=1` 事务里先应用依赖、再应用 page；仍缺失走兜底。
  - 验收：跨页边界的项目/标签/父评论不误改；补取失败可重试。
  - 规模：M。

- [x] **M5-05 快照恢复**
  - 文件：`crates/backend/src/modules/sync/{apply,service}.rs`。
  - 步骤：
    - `POST /api/sync/restore`：先备份；流式读 NDJSON；
    - 每批在 `sync_guard.applying=1` 的事务里应用；服务器没有的卡片改为
      保留（不自动归档/删除，记录日志），快照期间本地编辑进入 dirty 后续推送；
    - 清初始 dirty/outbox 前，若 outbox 非空，先导出到数据目录
      `sync-recovery-<ts>.json`（0600），提示用户可重放；设置 state/cursor/
      last_hlc；预留号码段；ack。
  - 验收：新设备恢复后看板一致；有运行历史时不删 run；中断可重试。
  - 规模：L。

- [x] **M5-06 bootstrap**
  - 文件：`crates/backend/src/modules/sync/service.rs`。
  - 步骤：
    - `POST /api/sync/bootstrap`：确认服务器 `initialized=false`；备份；
    - 直接读本地表生成全量实体，按依赖顺序流式 NDJSON 上传；
    - 服务器返回 cursor/next_number；写 state、清 dirty/outbox、设 cursor、
      ack、预留号码段、安装触发器。
  - 验收：种子设备上传成功；其它设备能快照拉取；重复 bootstrap 被拒。
  - 规模：L。

- [x] **M5-07 号码段接入**
  - 文件：`crates/backend/src/modules/sync/numbers.rs`、
    `modules/issues/service.rs`、`modules/issues/repo.rs`。
  - 步骤：
    - `ensure_number_block()`：无剩余/低于 20% 时预留；只有租约持有者
      发起网络预留，非持有者只消费共享的 `sync_number_block`；
    - `create` 在写事务前确保有段；事务内从 `sync_number_block` 取号；
    - 未启用同步时保持 `issue_number_counter`；
    - 停用同步时把本地 counter 设为 max(number)+1；
    - 号码耗尽返回明确错误，不静默降级。
  - 验收：离线连续建卡不撞号；恢复联网后服务器接受；停用再启用不重号。
  - 规模：M。

- [x] **M5-08 worker 与循环**
  - 文件：`crates/backend/src/modules/sync/service.rs`。
  - 步骤：按 [sync.md](sync.md) §5.3 顺序执行
    capture→push→pull→lock(capture→apply)→ack→publish；3s 轮询 +
    手动/SSE 唤醒；指数退避；提供 `run_once()` 供测试；状态机
    `disabled/connecting/idle/syncing/offline/auth_failed/reset_required/
    needs_bootstrap/needs_restore/config_error`。
  - 验收：单测每个状态转移；断网不忙等；手动 `POST /run` 可立即执行。
  - 规模：L。

- [x] **M5-09 冲突记录**
  - 文件：`crates/backend/src/modules/sync/apply.rs` + 本地 API。
  - 步骤：本地 dirty/outbox 值 vs 远端胜出值；截断 4 KiB；写
    `sync_conflict`；不写评论；提供列表/忽略。
  - 验收：同字段并发只记录败方一次；不同字段不记录。
  - 规模：M。

- [x] **M5-10 端到端测试**
  - 文件：`crates/sync-e2e/Cargo.toml`、`crates/sync-e2e/tests/*.rs`；
    根 `Cargo.toml` 加入该成员。
  - 步骤：dev-dep `lighthouse-task-board-backend`、
    `lighthouse-task-board-sync-server`（`test-support` 特性）、
    `lighthouse-task-board-sync-core`、tokio、tempfile、tower、serde_json；
    启动测试 hub；两个临时 `AppState`；通过本地同步 API 配置/触发，或把
    `SyncService::run_once` 暴露为 `pub` 测试入口；覆盖 §4 的 A1–A10；
    断言两边 `GET /api/issues` 一致。
  - 验收：`cargo test -p lighthouse-task-board-sync-e2e` 全绿；测试可并行。
  - 规模：L。

- [x] **M5-11 冒烟脚本**
  - 文件：`scripts/sync-smoke.ps1`（Windows）或 `.sh`。
  - 步骤：起 hub、两个本地 server、读 token、配置同步、bootstrap/restore、
    建卡/改卡/同步/对比；失败时打印两份 DB 路径。
  - 验收：一条命令跑完，输出 PASS/差异。
  - 规模：M。

**M5 出口**：两台设备能通过真实 HTTP 收敛；离线编辑、号码、删除、冲突
都有自动化覆盖。此阶段可以开始内部试用，但仍建议 UI 默认关闭。

### M6：体验、运维与 v1 上线

- [x] **M6-01 SSE 与唤醒**
  - 文件：client/worker；本地 API 状态。
  - 步骤：连接 `/api/sync/events`；收到通知触发 pull；断线重连；
    失败回退 3s/30s 轮询；SSE 断线不影响推送。
  - 验收：另一设备写入后 1–2s 内本地刷新；SSE 断线不影响同步。
  - 规模：M。

- [x] **M6-02 设置页完整版**
  - 文件：`SyncSettings.vue`、`useSync.ts`。
  - 步骤：状态徽标、待推送、最近同步、冲突数、号码余额；测试连接；
    bootstrap/restore 引导；断开/清除配置；密钥轮换提示。清除配置或
    切换服务器时若 outbox 非空，必须二次确认并提示先同步/导出。
  - 验收：所有状态有文案；危险操作二次确认；手工走完首次接入。
  - 规模：M。

- [x] **M6-03 冲突 UI**
  - 文件：`ConflictList.vue` / 设置页。
  - 步骤：列表、复制本地值、忽略；空状态；不阻塞看板。
  - 验收：组件测试；冲突不影响卡片正常编辑。
  - 规模：S。

- [x] **M6-04 生命周期与租约**
  - 步骤：桌面 `ExitRequested`、独立 server 优雅关闭都停止 worker；
    租约续期任务；共享 DB 双进程测试；崩溃恢复。
  - 验收：退出后无残留 worker；另一个进程能接管；outbox 不丢。
  - 规模：M。

- [x] **M6-05 服务器运维**
  - 步骤：清理任务定时化；墓碑保留；VACUUM；备份脚本；日志脱敏抽查；
    健康检查；限速；磁盘水位。
  - 验收：模拟 30 天清理；旧设备 reset；备份可恢复。
  - 规模：M。

- [x] **M6-06 部署产物**
  - 文件：`deploy/sync-server/{Dockerfile,compose.yaml,Caddyfile,
    sync-server.service,README.md}`。
  - 步骤：多阶段构建、非 root、数据卷、healthcheck；Caddy TLS +
    SSE 不缓冲；systemd；防火墙说明；密钥创建步骤。
  - 验收：按 README 从零部署成功；HTTPS 访问 info；重启数据不丢。
  - 规模：M。

- [x] **M6-07 文档同步**
  - 文件：`docs/sync.md`、`docs/data-model.md`、`docs/architecture.md`、
    `docs/http-api.md`、`docs/README.md`、`AGENTS.md`。
  - 步骤：记录 0011 表/触发器、同步本地 API、服务器协议、部署；
    把本文的“实施中”状态改为已完成；更新代码地图。同步服务器协议细节
    保留在 `sync.md`（或后续独立 `sync-api.md`），`http-api.md` 只补本地
    同步设置接口，避免两处分叉。
  - 验收：文档与代码一致；链接无死链。
  - 规模：S。

- [x] **M6-08 双设备手工验收**
  - 按 §4 的 A1–A12 执行；记录结果、截图/日志、已知限制。
  - 验收：全部通过或明确记录例外。
  - 规模：M。

- [ ] **M6-09 已有数据合并（v1.1，可选）**
  - 步骤：项目/标签按 id → 名称匹配；重写卡片引用；推送本地数据；
    号码重排；快照补齐；冲突记录。
  - 验收：两台都有数据的设备合并后无重复项目/标签；号码唯一。
  - 规模：L；不阻塞 v1。

**M6 出口**：v1 可部署、可撤销、可恢复；双设备验收通过；文档齐全。

## 4. 验收剧本

### 4.1 自动化验收（e2e）

| ID | 场景 | 断言 |
| --- | --- | --- |
| A1 | 种子设备 bootstrap，第二设备快照 | 两边项目/标签/卡片/评论/活动一致 |
| A2 | A 建卡，同步，B 拉取 | B 看到同一 id、编号、字段 |
| A3 | A 改描述，B 改状态，离线后同步 | 两边描述和状态都保留 |
| A4 | A/B 同时改标题 | 后 HLC 胜；败方有冲突记录；两边一致 |
| A5 | A 离线建 3 卡，B 离线建 2 卡 | 5 个号码唯一；联网后收敛 |
| A6 | A 删标签，B 同时给卡片加该标签 | 标签消失；卡片不引用；有冲突 |
| A7 | A 删评论，B 同时回复 | 删除终态；回复按兜底处理；不阻塞 |
| A8 | 重复 push（模拟响应丢失） | change 数不增加；outbox 清空 |
| A9 | 清理历史后旧游标 | 409 reset_required；快照恢复 |
| A10 | 吊销密钥 | 该设备 401；其它设备不受影响 |
| A11 | 时钟偏差 10 分钟 | 客户端修正偏移后收敛 |
| A12 | 10k 卡片快照 | 流式导入不 OOM；事务时间可接受 |

### 4.2 手工验收（两台设备 + 一台服务器）

1. 构建服务器并初始化：
   ```powershell
   cargo run -p lighthouse-task-board-sync-server -- init --data-dir .sync-data --name "验收"
   cargo run -p lighthouse-task-board-sync-server -- key create --data-dir .sync-data --name "设备 A"
   cargo run -p lighthouse-task-board-sync-server -- key create --data-dir .sync-data --name "设备 B"
   ```
2. 启动服务器：`cargo run -p lighthouse-task-board-sync-server -- serve
   --data-dir .sync-data --bind 127.0.0.1:17830`。
3. 启动两个本地后端（不同数据库/端口），或两个桌面实例。配置同步：
   服务器地址 `http://127.0.0.1:17830` + 各自密钥。
4. A 执行 bootstrap，B 执行 restore；确认两边看板一致。
5. 在 A 建卡、拖列、加标签、写评论；`POST /api/sync/run`；在 B 同步并
   核对。
6. 停掉服务器，在 A/B 各建卡、改同一张卡的不同字段；重启服务器；两边
   同步；核对。
7. 在 A/B 同时改同一标题；同步；核对冲突列表和最终值。
8. 在 A 删除标签/评论；B 同步；核对。
9. 在服务器 CLI 吊销 B 的密钥；B 同步应 401 并提示。
10. 检查服务器日志：无完整密钥、Authorization、payload。

## 5. 测试与门禁

### 5.1 每个里程碑的命令

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
npm test
npm run build
```

按 crate 细化：

```sh
cargo test -p lighthouse-task-board-sync-core
cargo test -p lighthouse-task-board-sync-server
cargo test -p lighthouse-task-board-backend
cargo test -p lighthouse-task-board-sync-e2e
```

### 5.2 测试层次

| 层 | 位置 | 覆盖 |
| --- | --- | --- |
| HLC/合并 | `sync-core` | 格式、排序、幂等、交换律、删除终态、属性测试 |
| 服务器 | `sync-server` | 鉴权、push/pull、号码、快照、bootstrap、清理、限速 |
| 客户端捕获 | `backend` | 触发器、dirty、outbox、删除、依赖排序 |
| 客户端应用 | `backend` | 字段合并、冲突、引用兜底、cursor、revision |
| 端到端 | `sync-e2e` | 两客户端 + hub、离线、并发、reset、吊销 |
| 前端 | Vitest | schema、useSync、设置页、冲突列表 |
| 手工 | 桌面/独立 server | 托盘、退出、共享 DB、部署 |

## 6. 部署检查清单（v1）

服务器：

- [ ] `sync-server init` 创建数据目录与工作区。
- [ ] `key create` 为每台设备签发密钥，密钥离线保存。
- [ ] 绑定 `127.0.0.1:17830`，Caddy/Nginx 终止 TLS。
- [ ] 防火墙只开放 443；服务器端口不直接暴露公网。
- [ ] `--trust-proxy` 仅在代理场景开启。
- [ ] systemd/Docker 重启策略、数据卷、非 root。
- [ ] `GET /api/health` 健康检查。
- [ ] 迁移前备份目录可写，备份保留 10 份。
- [ ] 日志级别、保留 7 天、无敏感内容。
- [ ] 清理任务/保留期确认（默认 30 天/墓碑 180 天）。
- [ ] 至少一次恢复演练。

客户端：

- [ ] 输入 URL + 密钥，测试连接显示工作区/设备/协议。
- [ ] 种子设备 bootstrap；其它设备 restore。
- [ ] 状态显示待推送/最近同步/冲突/号码余额。
- [ ] 关闭同步后触发器移除、看板照常。
- [ ] 吊销密钥有明确提示与重新输入入口。
- [ ] 备份/restore 前自动备份本地库。

## 7. 风险与回滚

| 风险 | 征兆 | 处理 |
| --- | --- | --- |
| 触发器漏记 | 某类编辑不同步 | 用 e2e/手工覆盖每条写路径；安装后初始全量脏标记；必要时手动全量重扫 |
| HLC 偏差 | 某设备修改总输 | 服务器 10 分钟上限；客户端偏移修正；文档记录时间同步 |
| 号码撞号 | 唯一约束失败 | 号码段方案；push 映射；冲突时延迟应用；测试离线并发 |
| 服务器暴露 | 未授权访问 | TLS + 每设备密钥 + 限速 + 只绑回环；不暴露任务 API |
| SQLite 锁等待 | 请求 5s 超时 | 批量短事务；apply 分页；快照流式；busy_timeout 监控 |
| 协议漂移 | 两端字段不一致 | M1 冻结；bump 协议；服务器 426；文档先行 |
| 双进程重复同步 | change 重复/冲突 | 本地租约；共享 DB 测试；非 owner 只写业务表 |
| 数据被覆盖 | 用户反馈丢改动 | 字段级合并；冲突记录；restore/bootstrap 前备份；outbox 导出 |
| 范围蔓延 | 想同步 run/agent | 记入 v1.1+；v1 只做看板数据 |

回滚：

- 客户端：关闭同步开关或删除 `sync.json`；触发器移除，outbox/state 保留；
  本地业务数据不受影响。
- 服务器：停止 `sync-server`，客户端转 offline；数据文件保留。
- 迁移：客户端 0011、服务器 0001 都是追加式；升级前自动备份。旧版本
  启动会因迁移校验拒绝，需回退到迁移前备份。

## 8. 提交与 PR 计划

建议按里程碑拆 PR，保持每个 PR 可独立评审：

| PR | 内容 | 合并条件 |
| --- | --- | --- |
| PR 1 | M0 + M1：crates 骨架、sync-core、协议测试 | core 测试/属性测试全绿 |
| PR 2 | M2 + M3：sync-server、鉴权、同步 API、集成测试 | 服务器测试 + curl 验收 |
| PR 3 | M4：迁移 0011、捕获、触发器、租约、本地 API、设置骨架 | 后端/前端回归全绿，同步默认关闭 |
| PR 4 | M5：传输、推送/拉取/应用、快照、号码、worker、e2e | e2e 收敛测试全绿 |
| PR 5 | M6：SSE、完整 UI、冲突、运维、部署、文档、手工验收 | 双设备验收 + 部署清单 |

提交信息用 Conventional Commits，例如：

```text
feat(sync-core): add hybrid logical clock and merge rules
feat(sync-server): add key auth and push/pull endpoints
feat(sync): capture local changes into the outbox
feat(settings): add multi-device sync configuration
docs(sync): publish v1 implementation and deployment guide
```

## 9. v1 Definition of Done

- [ ] M0–M6 的任务全部完成，或明确移入 v1.1。
- [ ] 两台真实设备完成 A1–A12 验收；已知限制记录在 [sync.md](sync.md)。
- [ ] 同步默认关闭；关闭时现有测试、构建、agent/CLI/运行全部正常。
- [ ] 服务器可部署、可备份、可吊销密钥、可限制访问。
- [ ] 客户端可 bootstrap/restore、查看状态/冲突、手动同步。
- [ ] 无静默数据丢失：冲突有记录，reset 前有备份/outbox 导出。
- [ ] 文档与代码一致：表、接口、错误码、部署步骤。
- [ ] `cargo fmt --check`、clippy、cargo test、npm test、npm run build
      全绿。

## 10. v1.1+ 候选项

- 两台已有数据设备的自动合并（M6-09）。
- 系统钥匙串存储 `sync-key`。
- 只读 Web 视图（从服务器 `entity` 文档生成）。
- 运行摘要同步（不同步日志）。
- 敏感字段 E2EE。
- 多工作区/账号（`workspace_id` + 用户/权限）。
- change log 只存胜出字段补丁，降低服务器体积。
