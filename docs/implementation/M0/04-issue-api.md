# M0-04 · Issue API

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | M0-02 |
| 预计 | 1.5 天 |
| 对应需求 | FR-01、FR-04、FR-05、FR-06 |
| 对应设计 | [§5](../../task-board-design.md#5-后端设计)、[§7](../../task-board-design.md#7-api-设计mvp) |
| 状态 | [x] 已完成 |

## 目标

- 实现 Issue 的列表、创建、详情、更新、归档。
- 租户内编号分配；字段校验；统一错误。
- `GET /api/meta` 返回租户、状态、优先级；本文件是 `/api/meta` 的唯一实现方，M0-02 只负责种子。

## 接口

| 方法 | 路径 |
|---|---|
| GET | `/api/meta` |
| GET | `/api/issues` |
| POST | `/api/issues` |
| GET | `/api/issues/{id}` |
| PATCH | `/api/issues/{id}`（不接收 `status`） |
| DELETE | `/api/issues/{id}` |

所有接口要求 `Authorization` 与 `X-Tenant-ID`。

## 实现步骤

1. `dto.rs`：`CreateIssue`、`UpdateIssue`、`Issue`、`ListIssuesQuery`。
2. `repo.rs`：
   - `list(tenant, filters)`：`WHERE tenant_id = ?` + `archived_at IS NULL`。
   - `get(tenant, id)`：跨租户返回 `None`。
   - `insert(tenant, ...)`：事务内分配编号；新任务插入目标列顶部（空列 `1024`，否则 `MIN(position) - 1024`）。
   - `update(tenant, id, patch)`、`archive(tenant, id)`：成功时递增 `revision`。
3. `service.rs`：
   - 标题 trim 后 1–200；描述 ≤ 20,000；`due_date` 校验真实日期；请求体上限 1 MiB。
   - status 必须在 `status_def`；priority 枚举校验。
   - `PATCH` 只处理非 `status` 字段；收到 `status` 返回 422，状态变更留给 M1-01 的 move。
   - `PATCH` 可带 `expected_revision`；不匹配返回 409。
   - 编号：`UPDATE issue_number_counter SET next_number = next_number + 1 WHERE tenant_id = ? RETURNING next_number - 1`。
4. `api.rs` 注册路由；错误映射 422/404/409。

## 验收

- [x] 创建返回完整 issue，编号在租户内连续。
- [x] 列表只返回当前租户未归档任务。
- [x] PATCH 只更新传入字段，`null` 清空可空字段。
- [x] 归档后列表不出现，重启仍不出现。
- [x] 跨租户 get/patch/archive 均返回 404。
- [x] 缺少租户头返回 400。
- [x] `PATCH` 携带 `status` 返回 422；状态变更只走 M1-01 的 move。

## 测试

- [x] `oneshot` 覆盖 200/201/400/404/422（并覆盖 409 revision 冲突）。
- [x] 两个租户各建 3 条，编号互不影响。
- [x] 归档后计数与列表一致。

## 验证记录

- `cargo test -p task-board-backend --offline`：82 个测试通过，其中 M0-04 覆盖 Issue 创建/列表/详情/更新/归档、两租户编号、归档重启、筛选、1 MiB 请求体限制与统一错误体。
- `cargo test -p task-board --offline`：5 个测试通过（沙箱外运行）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`、`npm run build`：通过。
- 真实 server 冒烟：`/api/meta` 返回租户、7 个状态、5 个优先级；创建 201 且编号连续；PATCH 仅更新传入字段，值未变化时不递增 `revision`；`status` 返回 422；`expected_revision` 不匹配返回 409 `revision_conflict`；DELETE 归档且重复归档幂等；无鉴权 401、无租户 400、坏 JSON 与超过 1 MiB 的请求体均返回 400 并带 `request_id`。
- 说明：`labels` 在 M0-04 固定返回 `[]`，标签 CRUD 属 M3-01；409 的稳定机器码为 `revision_conflict`。

## 风险

- 编号分配必须与插入同事务；否则并发会出现重复编号。
- 列表一次返回全部；`limit` 默认 2000，防止误用。
