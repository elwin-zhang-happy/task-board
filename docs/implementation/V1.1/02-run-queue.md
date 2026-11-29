# V1.1-02 · 运行队列

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-01 |
| 预计 | 2–3 天 |
| 对应需求 | FR-AG-02、FR-AG-06 |
| 对应设计 | [§8.5](../../task-board-design.md#85-触发队列与并发)、[§8.10](../../task-board-design.md#810-取消超时与恢复) |
| 状态 | [x] 已完成 |

## 目标

- `run` 表持久化队列；同一租户同一任务只允许一个活跃 run。
- 触发接口返回 202；重复触发返回 409。
- 每个 agent 一个并发上限（Semaphore）；FIFO。
- 取消、超时、应用退出、启动恢复。

## 数据

```sql
CREATE TABLE run (
  id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  issue_id TEXT NOT NULL,
  agent_id TEXT NOT NULL,
  status TEXT NOT NULL
    CHECK (status IN ('queued','running','succeeded','failed','cancelled')),
  prompt TEXT NOT NULL,
  previous_status TEXT,
  issue_revision INTEGER NOT NULL,
  session_id TEXT,
  worktree_path TEXT,
  branch TEXT,
  exit_code INTEGER,
  error_code TEXT,
  error_message TEXT,
  cost_usd REAL,
  cancel_requested_at TEXT,
  started_at TEXT,
  ended_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (tenant_id, id),
  FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY (tenant_id, agent_id) REFERENCES agent(tenant_id, id)
);
CREATE INDEX ix_run_issue ON run(tenant_id, issue_id, created_at DESC);
CREATE UNIQUE INDEX ux_run_active_issue ON run(tenant_id, issue_id)
  WHERE status IN ('queued','running');
CREATE INDEX ix_run_queue ON run(tenant_id, status, created_at);
```

## 接口

| 方法 | 路径 |
|---|---|
| POST | `/api/issues/{id}/run` |
| GET | `/api/runs?issue_id=&status=` |
| GET | `/api/runs/{id}` |
| POST | `/api/runs/{id}/cancel` |

## 实现步骤

1. 触发事务：校验 → 记录 `issue_revision` → 插入 `queued`；**不修改 issue 状态**，只显示排队徽标 → 入队。
2. `RunService` 内存队列 + `Semaphore`（按 agent 配置）；Runner 取得 permit 后重新读取 issue，记录 `previous_status`，用状态 CAS（仍为 `previous_status`）把 issue 置为 `in_progress`（递增 revision），再把更新后的 `issue.revision` 写回 `run.issue_revision`，最后把 run 置为 `running`。若 CAS 失败（排队期间用户已改状态），run → `failed`，`error_code=issue_changed`，不启动子进程，只写评论说明。
3. 状态机：`queued → running → succeeded/failed/cancelled`。
4. 取消：排队中的 run 直接 `cancelled`，不改 issue；运行中的 run 写 `cancel_requested_at`，通知 Runner，5 秒后强杀；只有 issue 仍为 `in_progress` 且未归档时才恢复 `previous_status`。
5. 超时：默认 1800 秒，等同取消，`error_code=timeout`。
6. 启动恢复：`running` → `failed(interrupted)`，issue → `blocked`（仅当仍为 `in_progress` 且未归档）；`queued` 重新入队；状态已变化时只写评论说明。
7. 退出：同启动恢复逻辑。

## 验收

- [x] 连续点击运行 3 次只产生 1 个 run，其余 409。
- [x] 排队中的 run 不改变 issue 状态；开始执行后才进入 `in_progress`。
- [x] 排队期间用户改状态，run 以 `issue_changed` 失败，不启动子进程。
- [x] 两个 issue 可并行到并发上限，超出排队。
- [x] 取消后 5 秒内状态为 `cancelled`，issue 恢复（仍为 `in_progress` 且未归档时）。
- [x] 运行期间用户改状态后，取消/finalize 不覆盖用户操作。
- [x] 强杀应用后重启，run 为 `failed(interrupted)`。
- [x] 跨租户无法触发/查看/取消。
- [x] `queued` run 返回 `queue_position`，卡片显示“排队中 · 第 N 位”。

## 测试

- 并发触发、取消、超时、退出恢复。
- 唯一活跃索引在并发插入下的行为。
- 队列顺序 FIFO。

## 实现位置

- 后端：`crates/backend/src/modules/runs/`（`api` / `dto` / `repo` / `service` / `executor`），迁移 `crates/backend/migrations/0006_run.sql`。
- 路由：`POST /api/issues/{id}/run` 返回 202；`GET /api/runs`、`GET /api/runs/{id}`、`POST /api/runs/{id}/cancel`。
- 调度：`RunService` 持有进程级 worker、按 `(tenant, agent)` 的 `Semaphore`，按 `created_at, id` 扫描 `run` 表的 `queued` 行。某个 agent 最早的排队 run 拿不到许可时，本轮跳过该 agent 的后续 run，避免许可释放瞬间让后一个 run 插队。
- 执行：`RunExecutor` 是 V1.1-03 的接入点；本阶段使用 `HoldExecutor`，run 在 `running` 停留到取消或超时，不启动子进程。测试注入 fake executor 覆盖成功、失败、超时与 `issue_changed`。
- 恢复：`AppState::initialize_with_token` 在开始服务前调用 `RunService::recover`；`serve_with_token` 和 Tauri `ExitRequested` 调用 `shutdown`。两者都将残留 `running` 记为 `failed(interrupted)`，仅在 issue 仍为 `in_progress` 且未归档时置 `blocked`。

### 实现补充

- `run.previous_status` 在触发时写入。启动时用它和当前 issue 状态比较；记录在触发时才能发现“排队期间用户改状态”，并在取消/超时时作为恢复目标。`issue_revision` 在触发时写当前值，run 进入 `running` 后改写为置 `in_progress` 后的 revision。
- 超时状态为 `failed`、`error_code=timeout`，issue 行为等同取消（仍为 `in_progress` 且未归档时恢复 `previous_status`）。
- 成功 → `in_review`，失败 → `blocked`，取消/超时 → `previous_status`；所有回写使用 `status='in_progress' AND archived_at IS NULL` 条件更新，未更新时只追加系统评论。
- `run.agent_id` 外键使有运行历史的 agent 无法删除；`DELETE /api/agents/{id}` 在存在历史 run 时返回 `409 agent_has_runs`，提示改用禁用。
- 触发前校验 agent 启停与 CLI 绝对路径可执行，未通过返回 `409 agent_cli_unavailable`，不产生 queued 记录。
- `Run` 响应增加 `queue_position`：仅 `queued` 状态有值，按同一 agent 的 `(created_at, id)` FIFO 顺序计算 1-based 位置；列表、详情与触发响应都会填充。

## 验证记录

- `cargo test -p task-board-backend`：199 例通过（新增 16 例覆盖重复触发、FIFO/并发、取消、超时、启动恢复、跨租户）。
- `cargo test -p task-board`：5 例通过（端口绑定测试需在允许本地绑定的环境运行）。
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`：通过。
- `cargo fmt --all --check`：通过。
- `npm test`：12 个文件、183 个用例通过。
- `npm run build`（`vue-tsc --noEmit` + `vite build`）：通过。

## 风险

- 内存队列丢失不影响正确性：`run` 表是真相，启动时重建。
- 不要在 HTTP handler 里等待运行完成；触发只入队。
