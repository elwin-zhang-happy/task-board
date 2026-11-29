# V1.1-04 · 事件流与状态回写

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-03 + M4-02（评论表） |
| 预计 | 2–3 天 |
| 对应需求 | FR-AG-03、FR-AG-04 |
| 对应设计 | [§8.7](../../task-board-design.md#87-事件流与回放)、[§8.8](../../task-board-design.md#88-状态机与自动评论) |
| 状态 | [x] 已完成 |

## 目标

- 运行事件持久化，支持回放与断线补齐。
- SSE 推送 `run.log` / `run.updated` / `issue.updated`。
- 结束后自动评论并推进 issue 状态。
- 永不自动进入 `done`。

## 数据

```sql
CREATE TABLE run_event (
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  run_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (tenant_id, run_id, seq),
  FOREIGN KEY (tenant_id, run_id) REFERENCES run(tenant_id, id) ON DELETE CASCADE
);
```

`issue_comment` 由 M4-02 唯一定义；V1.1 只写入 `author_type='agent'/'system'` 的评论，不重复建表。

## 接口

| 方法 | 路径 |
|---|---|
| GET | `/api/runs/{id}/events?after_seq=` |
| GET | `/api/events/stream` |

SSE 事件：

```
event: snapshot
data: {"issues":[...],"runs":[...]}

event: run.log
data: {"run_id":"...","seq":42,"kind":"assistant","payload":{...}}

event: run.updated
data: {"run":{...}}

event: issue.updated
data: {"issue":{...}}
```

## 实现步骤

1. CLI 类型映射：`system/assistant/user/stream_event/result/stderr`。
2. 每 20 条或 50ms 批量写 `run_event`；未知类型原样保存，但写入前做敏感信息过滤；单 run 事件总量设上限。
3. 广播：tokio broadcast → SSE；连接先发 `snapshot`。
4. 断线：前端重连后拉 `snapshot`，再按 `after_seq` 补齐活跃 run。
5. 结束事务：
   - 校验 issue 仍为 `in_progress` 且 `archived_at IS NULL`；否则跳过状态回写，只追加评论说明。
   - 成功：issue → `in_review`；评论（摘要 + 分支 + 改动持久化位置：commit 或 patch + 变更文件）。
   - 失败：issue → `blocked`；评论（error_code + 脱敏后的 stderr 尾部）。
   - 取消：issue → `previous_status`（仅仍为 `in_progress` 且未归档）。
6. 原始 stdout/stderr 存 `tenants/<tenant>/runs/<run_id>/`，权限 `0600`，按保留期限清理并脱敏。

## 验收

- [x] 运行中能看到流式文本与工具调用（事件持久化、SSE 推送已由接口测试验证；可视化面板见 V1.1-05）。
- [x] 关闭再打开应用，日志从断点补齐（`snapshot` + `after_seq` 回放已由接口测试验证；客户端接入见 V1.1-05）。
- [x] 成功运行后 issue 在 `in_review`，评论可见。
- [x] 失败运行后 issue 在 `blocked`，评论含错误。
- [x] 运行期间用户改状态或归档后，finalize 不覆盖用户操作，只追加评论。
- [x] 任何情况都不会自动进入 `done`。
- [x] 跨租户无法订阅他人 run 的事件。

## 测试

- 事件批量写入与 `after_seq` 回放。
- SSE 断线重连、心跳。
- 成功/失败/取消三种结束路径的状态与评论。

## 实现补充

- 迁移 `0007_run_event.sql`：`(tenant_id, run_id, seq)` 主键，`seq` 从 1 开始；回放查询天然按租户隔离。
- 写入：`RunEventStore` 是新的 `RunEventSink`。运行器只做 `try_send`（容量 2048），单个 writer 任务按每 20 条或 50ms 落库；批量使用 `INSERT OR IGNORE`，重复批次保持幂等。落库成功后按原顺序广播 `run.log`。
- 事件上限：单 run 50,000 条；超出后丢弃 `assistant`/`delta`/`tool_result`/`stderr` 等低价值事件，写入一条 `warning`，`result` 始终保留。
- SSE `GET /api/events/stream`：沿用 Bearer + `X-Tenant-ID` 中间件；先订阅再查询快照（避免快照与订阅之间的空窗），随后推送过滤后的租户事件。快照包含最多 2000 个 issue 与 `queued`/`running` run；15 秒 keep-alive；订阅者落后时发送 `resync`。
- 回放 `GET /api/runs/{id}/events?after_seq=`：先校验 run 属于租户（跨租户 404），负游标返回 422，按 `seq` 升序返回记录。
- 回放最多返回 `after_seq` 之后的最新 2000 条事件（`REPLAY_LIMIT`），与前端保留上限一致；单 run 最多 50,000 条事件，全量返回会生成过大的响应体。
- 广播点：触发（queued）、promote（running + issue in_progress）、取消请求、finalize（终态）都会发布 `run.updated`；issue 状态变化发布 `issue.updated`。触发/取消事件在唤醒 worker/执行器之前发布，避免 queued 快照晚于 running 到达。
- 结束事务：成功 → `in_review`，失败 → `blocked`，取消 → 恢复 `previous_status`；仍使用 `issue.status='in_progress' AND archived_at IS NULL` 的 CAS，未命中时追加系统评论。成功后写入 `author_type='agent'` 评论，包含分支、commit 或 patch、变更文件与费用；失败评论包含 error_code、错误信息和 stderr 尾部（环形缓冲最多 200 行，随 `RunOutcome.stderr_tail` 传入评论）；取消写“运行已取消”。评论 `metadata` 记录 run id、状态、分支、worktree、commit/patch 与变更文件。任何路径都不会进入 `done`。
- 原始 `stdout.ndjson` / `stderr.log` / `run.json` 随启动 GC 按保留期限清理；有未提交改动的 worktree 仍跳过。
- 前端 SSE 客户端（fetch 流、退避重连、2000 条截断、时间线）属于 V1.1-05；本阶段未改前端。

## 风险

- 日志量过大：批量写 + 前端只保留最近 2000 条。
- SSE 需要 `fetch` 读流，不能用原生 `EventSource`（无法带头）。
