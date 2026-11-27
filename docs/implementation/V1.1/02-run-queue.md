# V1.1-02 · 运行队列

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-01 |
| 预计 | 2–3 天 |
| 对应需求 | FR-AG-02、FR-AG-06 |
| 对应设计 | [§8.5](../../task-board-design.md#85-触发队列与并发)、[§8.10](../../task-board-design.md#810-取消超时与恢复) |
| 状态 | [ ] 未开始 |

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

- [ ] 连续点击运行 3 次只产生 1 个 run，其余 409。
- [ ] 排队中的 run 不改变 issue 状态；开始执行后才进入 `in_progress`。
- [ ] 排队期间用户改状态，run 以 `issue_changed` 失败，不启动子进程。
- [ ] 两个 issue 可并行到并发上限，超出排队。
- [ ] 取消后 5 秒内状态为 `cancelled`，issue 恢复（仍为 `in_progress` 且未归档时）。
- [ ] 运行期间用户改状态后，取消/finalize 不覆盖用户操作。
- [ ] 强杀应用后重启，run 为 `failed(interrupted)`。
- [ ] 跨租户无法触发/查看/取消。

## 测试

- 并发触发、取消、超时、退出恢复。
- 唯一活跃索引在并发插入下的行为。
- 队列顺序 FIFO。

## 风险

- 内存队列丢失不影响正确性：`run` 表是真相，启动时重建。
- 不要在 HTTP handler 里等待运行完成；触发只入队。
