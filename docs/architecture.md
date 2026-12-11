# 架构设计

本文说明 Lighthouse Task Board 的整体架构、进程模型、关键数据流与设计取舍。
文档导航见 [README.md](README.md)；模块细节见 [backend.md](backend.md)、
[frontend.md](frontend.md)、[desktop-cli.md](desktop-cli.md)，数据与接口分别见
[data-model.md](data-model.md)、[http-api.md](http-api.md)。

## 1. 定位与设计目标

Lighthouse Task Board 是面向本地 AI agent 的任务看板：agent 通过技能与 `tb`
CLI 把需求拆成可独立验收的卡片，推进状态并记录证据；人通过桌面看板查看进度、
处理阻塞并完成最终验收。

由此导出四条设计目标：

1. **agent 可驱动**：所有能力都通过稳定的 CLI/HTTP 契约暴露，不依赖 GUI、MCP
   或 Python/Node 运行时。
2. **本地优先**：数据、执行、日志全部在本机；不依赖账号、网络或第三方服务。
3. **单一事实来源**：桌面看板、独立服务器、CLI 共用一套 Router、一套 SQLite
   schema、一套业务规则。
4. **可恢复**：崩溃、退出、迁移失败都不能丢卡片或静默覆盖人工操作。

### 1.1 术语

| 术语 | 含义 |
| --- | --- |
| 任务 / 卡片 / issue | 同一条看板记录；`issue` 是代码与 API 名称，卡片是界面叫法 |
| 运行 / run | 一次 agent 执行（含排队、执行与终态），不是单个进程 |
| worktree | 每次运行创建的 git 工作树，位于数据目录下 |
| 租户 / tenant | 数据隔离单位；单机版固定一个本地租户 |
| revision | 任务级乐观并发版本号，每次任务写入递增 |
| board_revision | 跨进程看板版本号，API 写事务提交后递增 |

## 2. 系统全景

```mermaid
flowchart LR
    subgraph Agent["AI agent（Claude Code / Codex / 其他 CLI）"]
        Skill["lighthouse-task-board skill"]
        TB["tb CLI（Rust）"]
        Skill --> TB
    end

    subgraph Desktop["桌面进程（Tauri 2）"]
        WebView["Vue 3 WebView"]
        Host["Rust 外壳<br/>窗口 / 托盘 / 自启 / sidecar"]
        Httpd["tauri-plugin-httpd"]
        Backend["Axum Router + AppState"]
        Runner["RunService<br/>队列 / 调度 / 工作线程"]
        Host --> Httpd --> Backend
        Backend --- Runner
        WebView -->|"api_config IPC"| Host
        WebView -->|"HTTP + SSE<br/>Bearer + Tenant"| Httpd
    end

    subgraph Server["独立服务器（可选）"]
        SBackend["同一 Router + AppState"]
        SRunner["独立 RunService"]
        SBackend --- SRunner
    end

    subgraph Disk["本机磁盘"]
        DB[("SQLite\nWAL")]
        Data["数据目录<br/>backups / logs / tenants"]
        Repos["用户 git 仓库"]
        Worktrees["每次运行的 worktree"]
    end

    TB -->|127.0.0.1 HTTP| Httpd
    TB -->|127.0.0.1 HTTP| SBackend
    Backend --> DB
    SBackend --> DB
    Backend --> Data
    Runner --> Worktrees
    Runner -->|git worktree add| Repos
    Runner -->|spawn claude CLI| Agent
```

要点：

- 桌面应用不是「前端 + 本地服务」两套业务实现：Vue 只发 HTTP，Rust 外壳只负责
  生命周期与宿主能力，业务全部在 `crates/backend`。
- 独立服务器与桌面应用可以同时打开同一个数据库文件；两者的事件总线互相独立，
  通过 `board_revision` 轮询同步看板变化（2 秒内）。
- agent 不直接访问 HTTP：技能文档约束它只调用 `tb`，CLI 负责发现地址、注入
  凭据、限制超时与输出大小、拒绝归档。

### 2.1 代码地图

| 关注点 | 入口 |
| --- | --- |
| HTTP 路由、中间件、`AppState` | `crates/backend/src/lib.rs`、`crates/backend/src/modules/*/api.rs` |
| 业务规则与事务 | `crates/backend/src/modules/*/service.rs` |
| SQL 与行映射 | `crates/backend/src/modules/*/repo.rs` |
| 数据库、迁移、位置算法 | `crates/backend/src/platform/{db,position}.rs`、`crates/backend/migrations/` |
| 运行队列、执行器、worktree | `crates/backend/src/modules/runs/{service,claude,worktree,event_store}.rs` |
| SSE、跨进程同步 | `crates/backend/src/modules/runs/stream.rs` |
| 多设备同步捕获、推送、应用、租约、SSE 客户端 | `crates/backend/src/modules/sync/` |
| 同步服务器与运维 | `crates/sync-server/src/`、`deploy/sync-server/` |
| 同步设置与冲突 UI | `src/features/sync/` |
| 前端 API、缓存、SSE | `src/api/`、`src/features/board/useBoard.ts`、`src/features/runs/useRuns.ts` |
| 桌面宿主 | `src-tauri/src/{lib,httpd,tray,state,cli_install}.rs` |
| CLI 与技能 | `crates/tb/src/main.rs`、`skills/lighthouse-task-board/` |

## 3. 运行形态与进程模型

| 形态 | 进程 | API 宿主 | 数据库 | 典型用途 |
| --- | --- | --- | --- | --- |
| 桌面应用 | 单个 Tauri 进程 | `tauri-plugin-httpd` 内嵌 Axum | 应用数据目录 | 日常使用、agent 常驻 |
| 独立服务器 | `server` 二进制 | `axum::serve` | `--db` 指定 | 无界面/守护进程/CI |
| 同步中继 | `sync-server` 二进制/容器 | `axum-server`（可选内置 TLS） | 独立 `sync-server.db` | 多设备同步，通常由 Caddy/Nginx 终止 TLS |
| 浏览器调试 | Vite + `server` | 独立服务器 | 独立服务器 | 前端开发 |
| CLI 客户端 | 短命 `tb` 进程 | 无 | 无 | agent 读写看板 |

桌面进程：

- 单实例：`tauri-plugin-single-instance`；重复启动只聚焦已有窗口，带
  `--background` 的重复启动不抢焦点。
- 启动时从应用数据目录加载 `api-token`（缺失时生成），初始化数据库与
  `AppState`，在
  `17820–17839` 内取第一个可用端口启动 HTTP 服务，然后通过 `api_config` 命令
  把 `{base_url, token, tenant_id}` 交给 WebView。
- 窗口默认隐藏，`setup` 完成后显示；托盘可用时关闭窗口只隐藏到托盘，进程、API、运行队列
  继续工作；`ExitRequested` 先停止运行队列再停止 HTTP 服务。
- 「登录时启动」按平台写入 LaunchAgent / autostart `.desktop` / `HKCU\...\Run`，
  以 `--background` 启动：不显示窗口，macOS 使用 Accessory 激活策略。
- 托盘菜单显示运行中/排队中数量（每 3 秒读取进程内 `RunService`），提供打开
  看板、登录自启开关与退出。
- 桌面启动时把随包的 `tb` sidecar 安装到用户目录并加入 PATH（详见
  [desktop-cli.md](desktop-cli.md)）。

启动顺序、窗口/托盘细节与平台差异见 [desktop-cli.md](desktop-cli.md) §2–§5、
§11；这里只保留与进程模型相关的约束。

独立服务器：

- 与桌面应用共用 `router(AppState)`；`--token`/`API_TOKEN` 未提供时，在数据库
  同目录创建/复用权限 `0600` 的 `api-token`。
- 默认绑定 `127.0.0.1:17820`，数据库默认当前目录的
  `lighthouse-task-board.db`。
- 适合 launchd/systemd 管理、无界面运行或与桌面应用共享数据库。

## 4. 分层与依赖规则

```text
Vue 组件 / 组合式函数
        │  只读 apiFetch / Vue Query
        ▼
src/api（schema、资源函数、query key、SSE）
        │
        ▼
本地 HTTP API（JSON + SSE）
        │
        ▼
Axum router → middleware → handler(api.rs)
        │
        ▼
service.rs（业务规则、事务编排）
        │
        ▼
repo.rs（SQL、行映射）
        │
        ▼
SQLite
```

硬性规则：

- `crates/backend` 不依赖 Tauri，可独立编译为 `server`。
- Vue 不实现业务规则；编号、位置、状态机、权限与运行生命周期都在 Rust。
- `src/platform/tauri.ts` 是前端唯一允许 `invoke` 的文件；其他模块只通过
  `apiFetch` 访问业务。
- agent 只通过 `tb` CLI；CLI 是 HTTP 的受约束封装，不是第二套业务实现。
- `skills/` 是 agent 指令的单一来源；`.claude/skills`、`.agents/skills` 是
  指向它的符号链接。

## 5. 关键数据流

### 5.1 读

```mermaid
sequenceDiagram
    participant V as Vue 页面
    participant Q as Vue Query
    participant A as Axum
    participant S as Service/Repo
    participant D as SQLite
    V->>Q: useQuery(keys.issues(tenant, filters))
    Q->>A: GET /api/issues?...
    A->>A: auth + tenant 中间件
    A->>S: issues::service::list
    S->>D: 查询 + 批量 hydrate
    D-->>S: rows
    S-->>A: IssueList
    A-->>Q: JSON（schema 校验）
    Q-->>V: 缓存 + 渲染
```

前端对 meta/labels/projects 设置 5 分钟 `staleTime`，看板列表 60 秒兜底刷新；
SSE 事件到达时按 query key 前缀精准失效。

### 5.2 写

```mermaid
sequenceDiagram
    participant U as 用户/Agent
    participant A as Axum
    participant W as AppState.write_lock
    participant T as SQLite 事务
    participant B as EventBus
    U->>A: POST/PATCH/move
    A->>W: 获取写锁
    W->>T: BEGIN IMMEDIATE
    T->>T: 业务表 + 活动/标签 + CAS
    T-->>W: commit
    W->>T: 提交后 UPDATE board_revision
    A->>B: issue.updated / comment.updated
    B-->>U: SSE 推送
```

- 同一进程内所有业务写共享一把 `write_lock`，避免多个请求在 SQLite 单写者
  上排队等待；
- `revision` 用于任务级乐观并发：PATCH 可带 `expected_revision`，move 可带
  `expected_revision/expected_status`，冲突返回 409；
- 写成功后发布完整对象，前端可以直接更新缓存。

### 5.3 拖拽移动

1. 前端拖拽得到源列、目标列与目标 index；
2. `boardDrops` 换算出落点上方 `before_id` 与下方 `after_id`（筛选隐藏邻居时用
   完整列数据）；
3. 本地先按中点算法乐观更新；
4. `POST /api/issues/{id}/move`：服务端校验锚点相邻、计算位置（必要时整列
   重排），返回任务与 `sibling_updates`；
5. 前端用服务端结果校正；失败则回滚并提示。

### 5.4 运行生命周期

```mermaid
stateDiagram-v2
    [*] --> queued: 触发 / 续聊
    queued --> running: 调度器取得许可、任务 CAS 到 in_progress
    queued --> failed: 排队期间任务变化 / CLI 不可用
    queued --> cancelled: 排队中取消
    running --> succeeded: 进程成功 + 改动已持久化
    running --> failed: 非零退出 / 超时
    running --> cancelled: 取消
    succeeded --> [*]: 任务 → in_review（仅当仍为 in_progress）
    failed --> [*]: 任务 → blocked（仅当仍为 in_progress）
    cancelled --> [*]: 任务恢复 previous_status（仅当仍为 in_progress）
```

运行系统是「持久队列 + 内存调度」：`run` 表是事实来源，内存只保存 claim、
取消通道与每智能体信号量；进程重启后扫描 `queued` 行继续执行，`running` 行
统一标记为中断。

### 5.5 实时更新

- 进程内：业务写发布 `issue.updated` / `comment.updated` / `run.updated`；
  运行事件经批处理后发布 `run.log`。
- 跨进程：每个 API 写事务提交后自增 `board_revision`；独立连接每 2 秒轮询，
  变化时广播 `board.changed`，客户端重新拉取。运行队列写入刻意不自增，避免
  agent 高频输出触发整板刷新。
- 慢消费者：广播容量 1024，落后时服务端发送 `resync`，客户端重取状态后按
  `lastSeq` 继续读取运行日志。
- 桌面窗口在托盘中可能被 WebView 挂起，恢复焦点时前端全量失效一次。

### 5.6 多设备同步

每个设备保留完整本地副本；`sync-server` 只中继一个工作区，不合并业务规则。
同步默认关闭，启用后：

1. 触发器把业务写入记入 `sync_dirty`；worker 在应用写锁内把 dirty 行捕获成
   `sync_outbox`，提交后不 bump `board_revision`；
2. 推送按 `op_id` 幂等，服务器按字段 HLC 合并并返回 rejected/号码重排；
3. 拉取按游标分页应用，应用事务内抑制业务触发器、每页只 bump 一次
   `board_revision`，因此前端仍通过既有 2 秒轮询刷新；
4. `/api/sync/events` 的 `sync.available` 通知唤醒 worker；SSE 断开时回退 3 秒
   轮询，推送不受影响；
5. 同一数据库只有一个进程持有租约（20 秒续期、60 秒过期），负责捕获、推送、
   拉取与应用；非持有者只写业务表；
6. 离线时 outbox 只增不减；崩溃恢复后继续消费。历史被清理返回
   `reset_required`，先用快照恢复并重放导出的 outbox。

协议、合并语义与错误码见 [sync.md](sync.md) §7–§10；部署见
[deploy/sync-server/README.md](../deploy/sync-server/README.md)。

## 6. 一致性与并发模型

| 场景 | 机制 |
| --- | --- |
| 多请求并发写 | 进程内 `write_lock` + `BEGIN IMMEDIATE` |
| 同一任务并发修改 | `revision` 乐观锁；`update ... where revision = ? returning` |
| 同一任务并发移动 | 锚点相邻校验；完全重放为 no-op；`sibling_updates` 校正 |
| 同一任务并发触发运行 | 事务内检查 + `ux_run_active_issue` 部分唯一索引 |
| 排队期间任务被改 | 启动前状态 CAS，失败即 `issue_changed` 并写评论 |
| 运行结果与人工操作冲突 | 只在任务仍为 `in_progress` 且未归档时回写，否则保留人工状态 |
| 桌面与服务器共享数据库 | WAL + `board_revision` 轮询（2 秒） |
| 批量部分失败 | 每项一个 SAVEPOINT，逐项返回 updated/unchanged/skipped |

位置算法使用 f64：插入取中点、顶部/底部 ±1024、间距小于 `1e-3` 时整列重排。
它避免了「每次移动都重写整列」，同时用重排保证不会耗尽精度。

关键阈值（完整规则见各实现文档）：

| 项 | 值 |
| --- | --- |
| API 请求体 | 1 MiB |
| 任务列表 `limit` | 默认 2000，上限 2000 |
| 批量操作 | 最多 200 项 |
| SQLite `busy_timeout` | 5 秒 |
| SSE 广播缓冲 | 1024 条 |
| 单次运行事件保留 | 50,000 条 |
| 事件回放窗口 | 最新 2,000 条 |
| 跨进程看板轮询 | 2 秒 |
| 看板列表兜底刷新 | 60 秒 |

## 7. 执行与隔离模型

- **工作目录**：每次运行在数据目录下创建
  `tenants/<tenant>/worktrees/<run_id>`，分支
  `agent/TASK-<编号>-<运行短id>`，基于仓库 `HEAD`。
- **持久化**：运行结束后自动 `git add -A` 并以机器人身份 commit；commit 失败
  则导出二进制安全补丁到运行目录，确认文件非空才允许清理。分支永不自动删除。
- **续聊**：沿用父运行的 Claude session、worktree 与分支；worktree 被清理时按
  记录的分支在原路径重建；路径、仓库或分支不匹配则 `resume_unavailable`。
- **信任边界**：worktree 只隔离 git 工作树，不是文件系统/网络沙箱。该功能按
  「受信任的本机执行」设计；权限模式不提供 `bypassPermissions`。
- **清理**：默认保留 7 天，启动时只回收干净且过期的 worktree；脏目录、补丁
  文件与分支保留。

运行子系统的实现细节见 [backend.md](backend.md) §6，产品侧行为见
[features.md](features.md) §7。

## 8. 安全模型

| 面 | 措施 |
| --- | --- |
| 网络暴露 | 只绑定 `127.0.0.1`；CLI 只接受回环地址（远程需显式 `LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE=1`） |
| 鉴权 | 除健康检查外全部要求 Bearer token；常量时间比较；桌面与使用同一数据目录的独立服务器共用持久化 token 文件 |
| token 存储 | 桌面数据目录 / 服务器数据库同目录，Unix `0600`；CLI 只在 `config`/`doctor` 显示前 4 位 |
| 租户 | `X-Tenant-ID` 必须是 UUID 且存在；所有查询带租户条件；跨租户表现为 404 |
| CORS | 仅 Tauri 与 Vite 开发源；只允许必要头 |
| 请求体 | 1 MiB 上限，统一 400 |
| 运行输出 | 落盘与广播前脱敏 token、密钥、认证头；原始未脱敏内容不落地 |
| 子进程 | 不经过 shell；任务文本作为独立参数或 stdin；环境变量白名单 |
| 同步中继 | 每设备 256-bit 密钥，服务端只存 SHA-256；失败按 IP 限速；默认要求 TLS，回环明文需显式开关；日志不含密钥/Authorization/payload；服务器数据为明文，磁盘与备份需加密或受控 |
| 归档 | CLI/技能拒绝归档；服务端归档是软删除，设计上由人在桌面执行 |

## 9. 可靠性与恢复

- **迁移**：启动时若存在待执行迁移且数据库已存在，先 `VACUUM INTO` 备份并做
  `integrity_check`；迁移失败自动恢复备份；保留 10 份。迁移只进不退。
- **崩溃**：启动时把遗留 `running` 运行标记为 `failed(interrupted)`，任务若仍在
  `in_progress` 且未归档则 `blocked`；`queued` 继续排队。
- **退出**：桌面 `ExitRequested` 与服务器优雅关闭都会先 reconcile 再取消子进程，
  避免应用退出后 agent 继续运行并产生费用。
- **日志**：stderr + `<data_dir>/logs` 按 UTC 日滚动，保留 7 天；请求日志带
  `request_id`、`tenant_id`、耗时。
- **看板刷新**：桌面窗口从托盘恢复时全量失效查询，弥补 WebView 挂起期间可能
  丢失的 SSE。

## 10. 关键设计决策

**为什么是 CLI + 技能，而不是 MCP？**
MCP 会把工具定义注入每个 agent 的上下文，且需要额外进程与 Python/Node 运行时。
`tb` 是单一 Rust 二进制，命令即文档，超时、退出码、归档保护都在本地实现；
技能文档只描述工作流。仓库已移除 MCP server 与 `.mcp.json`。

**为什么桌面与服务器共用 Router？**
业务规则只写一遍；桌面只是「带窗口和托盘的 API 宿主」。测试可以脱离 Tauri
直接对 Router 做请求级测试。

**为什么用 SQLite？**
单机、单用户、低并发；单文件便于备份与迁移；WAL 允许桌面与服务器同时打开。
写入通过单写锁串行化，换取简单可靠的事务语义。

**为什么位置用 f64 而不是整数序号？**
拖拽是高频小操作，取中点可以 O(1) 更新单张卡片；只有精度耗尽时才整列重排。
整数序号会导致每次插入都重写后续所有卡片。

**为什么 SSE 用 fetch 而不是 EventSource？**
浏览器 `EventSource` 不能附加 `Authorization` 头；`fetch` + 手写帧解析可以复用
同一套 Bearer/tenant 鉴权，并支持 AbortController。

**为什么桌面关闭不退出？**
agent 运行可能持续数十分钟；关窗即隐藏让 API 与运行队列常驻。需要无界面/
自愈时改用独立服务器 + 系统守护进程。

**为什么单实例？**
避免两个桌面进程同时写同一个数据库与运行队列；独立服务器与桌面共享数据库是
显式支持的场景，通过 WAL + revision 轮询同步。

## 11. 部署与数据布局

```text
应用数据目录（identifier com.lighthouse.taskboard）
  lighthouse-task-board.db
  api-token
  backups/
  logs/
  bin/tb[.exe]
  sync.json                        # 同步开关、服务器地址、设备名（0600）
  sync-key                         # 完整设备密钥（0600，不写库、不进日志）
  sync-recovery-<ts>.json          # reset/restore 前导出的未推送变更
  tenants/<tenant_id>/
    worktrees/<run_id>/
    runs/<run_id>/{stdout.ndjson,stderr.log,run.json,changes.patch}
```

同步服务器数据目录（`deploy/sync-server/README.md`）：

```text
/var/lib/lighthouse-sync/
  sync-server.db
  sync-server.db-wal
  backups/                         # VACUUM INTO，保留 10 份
  logs/                            # 由 journald/容器日志收集
```

平台路径：

| 平台 | 应用数据目录 |
| --- | --- |
| Windows | `%APPDATA%\com.lighthouse.taskboard` |
| macOS | `~/Library/Application Support/com.lighthouse.taskboard` |
| Linux | `${XDG_DATA_HOME:-~/.local/share}/com.lighthouse.taskboard` |

独立服务器的 `data_dir` 是数据库文件的父目录。桌面与服务器共用数据库时，应让
两者指向同一文件，并确保只有一个桌面实例。

## 12. 已知限制与演进方向

- 单租户：schema 与请求链路已按租户隔离，但没有账号、权限与租户切换 UI。
- 单机执行：运行在本机完成，没有远程执行机或云 agent；worktree 不是安全沙箱。
- 运行中不可插话：没有审批、追加消息或双向交互，只能取消后重跑/续聊。
- 归档不可恢复：没有恢复入口，需要人工处理数据库。
- 迁移只进不退：升级后旧版本会拒绝启动，回退依赖迁移前备份。
- 跨进程运行状态：运行队列写入不自增 `board_revision`，另一进程主要感知
  API 写入；同一数据库上的运行建议只由一个进程负责。
- 多设备同步已实现 v1：本地保留完整副本，独立的 `sync-server` 作为变更中继，
  按字段级 HLC 合并，设备使用可吊销的密钥接入。M6-09“两台已有数据设备自动
  合并”推迟到 v1.1；v1 支持种子设备 bootstrap + 空设备 restore。设计、协议与
  部署见 [sync.md](sync.md) 和 [deploy/sync-server/README.md](../deploy/sync-server/README.md)。
