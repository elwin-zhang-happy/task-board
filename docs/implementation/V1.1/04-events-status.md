# V1.1-04 · 事件流与状态回写

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-03 + M4-02（评论表） |
| 预计 | 2–3 天 |
| 对应需求 | FR-AG-03、FR-AG-04 |
| 对应设计 | [§8.7](../../task-board-design.md#87-事件流与回放)、[§8.8](../../task-board-design.md#88-状态机与自动评论) |
| 状态 | [ ] 未开始 |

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

- [ ] 运行中能看到流式文本与工具调用。
- [ ] 关闭再打开应用，日志从断点补齐。
- [ ] 成功运行后 issue 在 `in_review`，评论可见。
- [ ] 失败运行后 issue 在 `blocked`，评论含错误。
- [ ] 运行期间用户改状态或归档后，finalize 不覆盖用户操作，只追加评论。
- [ ] 任何情况都不会自动进入 `done`。
- [ ] 跨租户无法订阅他人 run 的事件。

## 测试

- 事件批量写入与 `after_seq` 回放。
- SSE 断线重连、心跳。
- 成功/失败/取消三种结束路径的状态与评论。

## 风险

- 日志量过大：批量写 + 前端只保留最近 2000 条。
- SSE 需要 `fetch` 读流，不能用原生 `EventSource`（无法带头）。
