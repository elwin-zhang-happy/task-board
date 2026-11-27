# M1-01 · Move API 与 position

| 项 | 内容 |
|---|---|
| 所属阶段 | M1 |
| 依赖 | M0-04 |
| 预计 | 1 天 |
| 对应需求 | FR-03 |
| 对应设计 | [§5.7](../../task-board-design.md#57-位置算法按租户--状态)、[§7.2](../../task-board-design.md#72-接口清单) |
| 状态 | [ ] 未开始 |

## 目标

- `POST /api/issues/{id}/move`：改状态 + 调整列内顺序。
- 位置计算使用 `before_id` / `after_id`，步长 1024。
- 间隙耗尽时整列重排，返回 `sibling_updates`。
- 所有读写带 `tenant_id`；冲突返回 409。

## 接口

```http
POST /api/issues/{id}/move
X-Tenant-ID: <uuid>

{ "status": "in_progress", "before_id": null, "after_id": "uuid" }
```

```json
{ "issue": { "...": "..." }, "sibling_updates": [{ "id": "uuid", "position": 2048 }] }
```

契约补充：

- 空列初始 position 为 1024；`before_id` 与 `after_id` 同时为 `null` 表示空列。
- `before_id`/`after_id` 不能是同一个任务，也不能是被移动任务自身；否则 422。
- 可选 `expected_status` 或 `expected_revision`；不匹配返回 409，客户端刷新后重试。
- 跨租户或不存在的锚点统一 404；不要用 422 泄露资源是否存在。
- 同一 issue 的重复请求必须幂等；成功写入后递增 `issue.revision`。

## 实现步骤

1. `platform/position.rs` 实现纯函数：

```rust
pub fn position_between(before: Option<f64>, after: Option<f64>) -> Option<f64>;
```

2. `service.rs`：
   - 校验 `before_id` / `after_id` 属于目标租户、目标状态；拒绝自身锚点。
   - 校验 `expected_status` / `expected_revision`（如果客户端提供）。
   - `BEGIN IMMEDIATE`。
   - 读邻居 position，计算新值；空列用 1024。
   - 差值 `< 1e-3` 时重排该租户该状态列（1, 1025, 2049…），收集 `sibling_updates`。
   - `UPDATE issue SET status, position, revision = revision + 1, updated_at`。
3. 目标邻居已被删除/移动 → `409 position_conflict`。
4. 返回完整 issue + sibling updates。

## 验收

- [ ] 拖到列首、列尾、两卡片之间位置正确。
- [ ] 空列首次插入 position 为 1024。
- [ ] 连续 20 次插入同一点，触发重排后顺序仍正确。
- [ ] 跨租户的 `before_id` / `after_id` 返回 404；自身锚点返回 422。
- [ ] 冲突返回 409，前端可刷新重试。
- [ ] 重复 move 幂等；成功后 `revision` 递增。
- [ ] 重启后顺序保持。

## 测试

- 纯函数单测：空列、顶部、底部、中间、差值耗尽。
- 服务测试：并发移动同一列、删除邻居、跨租户。
- 集成测试：move 后 GET 列表顺序正确。

## 风险

- 不要在前端计算 position；前端只上报邻居。
- 重排只影响同一租户同一列，不要全表更新。
