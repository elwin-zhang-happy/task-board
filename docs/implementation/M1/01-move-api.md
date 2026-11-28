# M1-01 · Move API 与 position

| 项 | 内容 |
|---|---|
| 所属阶段 | M1 |
| 依赖 | M0-04 |
| 预计 | 1 天 |
| 对应需求 | FR-03 |
| 对应设计 | [§5.7](../../task-board-design.md#57-位置算法按租户--状态)、[§7.2](../../task-board-design.md#72-接口清单) |
| 状态 | [x] 已完成 |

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
- `before_id` 指槽位上方的卡片，`after_id` 指槽位下方的卡片（与 §5.7 的 `after - 1024` / `before + 1024` 一致）；两者必须相邻，否则 `409 position_conflict`。
- `before_id`/`after_id` 不能是同一个任务，也不能是被移动任务自身；否则 422。
- 可选 `expected_status` 或 `expected_revision`；不匹配返回 409（`revision_conflict`），客户端刷新后重试。
- 跨租户或不存在的锚点统一 404；不要用 422 泄露资源是否存在。同租户但已归档或已换列的锚点返回 409 `position_conflict`。
- 同一 issue 的重复请求必须幂等；成功写入后递增 `issue.revision`。重放时若卡片已位于目标槽位，直接返回原 issue，不递增 `revision`，`sibling_updates` 为空。

## 涉及文件

```
crates/backend/src/platform/position.rs          # 新增：纯函数 + 单测
crates/backend/src/platform/mod.rs               # 注册 position 模块
crates/backend/src/platform/error.rs             # 新增 409 position_conflict
crates/backend/src/modules/issues/dto.rs         # MoveIssue / MoveResult / SiblingUpdate
crates/backend/src/modules/issues/repo.rs        # 列查询、move 更新、重排写回
crates/backend/src/modules/issues/service.rs     # move_issue 业务逻辑
crates/backend/src/modules/issues/api.rs         # 路由 + 集成测试
```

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

实现说明：

- 邻居查询排除被移动卡片，因此「相邻」按排除后的列判断；单锚点列只有唯一槽位，顶部与底部请求都落到该槽位。
- 重排只改 `position`，不动 `revision` / `updated_at`：重排不是用户编辑，不应让其他卡片的 `expected_revision` 失效。`sibling_updates` 只列出真正发生位移的卡片。
- 比较采用浮点严格相等：重排后位置恰为中点，重放同一请求会算得相同位置并走幂等分支。

## 验收

- [x] 拖到列首、列尾、两卡片之间位置正确。
- [x] 空列首次插入 position 为 1024。
- [x] 连续 20 次插入同一点，触发重排后顺序仍正确。
- [x] 跨租户的 `before_id` / `after_id` 返回 404；自身锚点返回 422。
- [x] 冲突返回 409，前端可刷新重试。
- [x] 重复 move 幂等；成功后 `revision` 递增。
- [x] 重启后顺序保持。

## 测试

- 纯函数单测：空列、顶部、底部、中间、差值耗尽。
- 服务测试：并发移动同一列、删除邻居、跨租户。
- 集成测试：move 后 GET 列表顺序正确。

## 验证记录

- `cargo test -p task-board-backend --offline`：107 个测试通过（补丁后 108 个）；move 相关覆盖空列、列首/列尾/中间、25 次同槽位插入触发重排、跨租户 issue 与锚点、自身/重复锚点、缺失/非法 status、幂等、`position_conflict` 各分支、删除邻居、`expected_revision` / `expected_status`、归档 issue、租户隔离、重启后顺序、重排不改 sibling revision、两组并发移动。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`：通过。
- 真实 server 冒烟（临时库 + `--token`）：空列 move 2024→1024、同列插入列首得 0、列表顺序正确；自身锚点 422、未知锚点 404、`expected_revision` 不匹配 409 `revision_conflict`、重放同一请求返回同一 issue；`sibling_updates` 在未触发重排时为空。

## 说明

- `labels` 仍固定返回 `[]`（M3-01 实现）。
- 409 的稳定机器码：乐观并发为 `revision_conflict`（沿用 M0-04），位置失效为 `position_conflict`。

## 补充修正（M1-02 期间发现）

同列内**从下方拖到上方**时，卡片曾原地不动却被当作「已在目标槽位」的重放：

- `service.rs` 的 `insertion_index` 用 `position()` 取「第一张排在目标卡之前的卡」
  的下标，正确语义应是「排在目标卡之前的卡片数量」。列首的卡片总会让下标算成 0，
  于是任何位于列首下方的卡片都被误判为已在列首槽位。
- 改为 `filter(...).count()`，返回卡片在「含自身」的列表中的真实下标。
- 新增集成测试 `move_reorders_within_the_same_column`（同列上移、下移、重放幂等）。
  既有测试只覆盖「从其他列移入」，因此未发现该缺陷。
- 对外契约不变：`before_id` / `after_id` 的语义、409 机器码、重放幂等、
  `sibling_updates` 行为都与上文一致。

## 风险

- 不要在前端计算 position；前端只上报邻居。
- 重排只影响同一租户同一列，不要全表更新。
- 同列移动的重放判定依赖「含自身下标」，修改该函数时要用同列上移/下移用例回归。
