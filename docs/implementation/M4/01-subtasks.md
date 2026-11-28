# M4-01 · 子任务与完成度

| 项 | 内容 |
|---|---|
| 所属阶段 | M4 |
| 依赖 | M2-01 |
| 预计 | 1 天 |
| 对应需求 | 后续 Could（子任务） |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)；`parent_id` 属于本文档，§9 只含 MVP 表 |
| 状态 | [x] 已完成 |

## 目标

- 任务可挂在父任务下，形成邻接表层级。
- 父任务显示直接子任务与完成度。
- 写入时检查环，禁止自己挂自己。
- 所有查询带租户。

## 数据

`issue` 增加：

```sql
ALTER TABLE issue ADD COLUMN parent_id TEXT;
CREATE INDEX ix_issue_parent ON issue (tenant_id, parent_id, position);
-- SQLite 的 ALTER TABLE 不能追加复合外键，用触发器补上
-- FOREIGN KEY (tenant_id, parent_id) REFERENCES issue(tenant_id, id) 的等价校验
```

迁移文件：`crates/backend/migrations/0002_issue_parent.sql`。

`BEFORE INSERT` / `BEFORE UPDATE OF parent_id` 触发器要求父任务在同一租户存在，且 `id <> NEW.id`
（禁止自引用）。环检测放在服务层，返回可读的字段错误。

## 接口

| 方法 | 路径 |
|---|---|
| GET | `/api/issues/{id}/children` |
| POST | `/api/issues`（带 `parent_id`） |
| PATCH | `/api/issues/{id}`（改 `parent_id`；`null` 摘除父级） |

`GET /api/issues/{id}/children` 返回 `{ items, total }`：只含**直接**、未归档的子级，顺序与看板一致；
父任务已归档仍可查询（子任务保留），父任务不存在或跨租户返回 `404`。

`Issue` 增加：

```json
{
  "parent_id": "01930f3e-...",
  "parent": { "id": "01930f3e-...", "number": 3, "title": "父任务", "archived_at": null },
  "subtask_progress": { "total": 2, "completed": 1 }
}
```

## 实现步骤

1. 创建子任务：若项目已启用则继承父任务的 `project_id`；v0.3 前项目不存在，跳过该字段。
2. 环检测：沿 `parent_id` 向上遍历，遇到自身则 422。
3. 完成度：只统计**直接子级**中 `done` / `cancelled` 的比例。
4. 删除/归档父任务：子任务保留，`parent_id` 指向归档父任务；UI 显示“父任务已归档”。
5. 前端：详情页子任务区块、进度条、快速新增。

## 涉及文件

```
crates/backend/migrations/0002_issue_parent.sql              # 新增
crates/backend/src/modules/issues/{dto,repo,service,api}.rs
crates/backend/src/platform/db.rs                            # 触发器测试
src/api/{schemas,issues,keys}.ts
src/features/board/{useBoard,BoardPage}.ts/vue
src/features/board/BoardPage.spec.ts
src/features/issue/{IssuePanel,SubtaskSection}.vue           # SubtaskSection 新增
src/features/issue/{useIssueDraft.ts,useIssueDraft.spec.ts}
```

## 实现说明

### 后端

- **存储**：`issue.parent_id` 可空；复合外键由触发器承担（SQLite 无法 `ALTER TABLE` 补复合外键）。
  触发器同时挡住自引用（`id <> NEW.id`），即便绕过服务层直接写库也成立。
- **读取**：`IssueRow`、`NewIssue`、`IssueChanges` 与所有 `SELECT` / `RETURNING` 列表加入
  `parent_id`。`hydrate_issues` 在同一连接上批量加载标签、父任务摘要与直接子级完成度：
  列表接口固定多两条聚合查询，与分页大小无关。
- **父任务摘要**：`ParentRef { id, number, title, archived_at }` 用 `IN (...)` 一次取回；
  子任务据此显示父任务，父任务归档后 `archived_at` 非空。
- **完成度**：`subtask_progress.total` 统计未归档直接子级，`completed` 统计其中
  `status_def.category IN ('done','closed')` 的数量（当前对应 `done` / `cancelled`）。
  孙级不计入，也不做无限汇总。
- **校验**：`parent_id` 先规范化为 UUID（非法 → `422 parent_id: invalid`）；创建/改挂时按租户
  查父任务（不存在或跨租户 → `422 parent_id: unknown`）。PATCH 沿祖先链向上遍历（递归 CTE，
  `UNION` 防止脏数据死循环），遇到自身 → `422 parent_id: cycle`；显式 `null` 摘除父级。
  重复提交当前父级不递增 revision。
- **归档**：父任务只做软归档，子任务保留并继续指向它；`GET children` 与子任务详情仍可用，
  子任务的 `parent.archived_at` 供前端提示。
- **路由**：新增 `GET /api/issues/{id}/children`。
- `POST /api/issues` 与 `PATCH` 的响应同样经 `hydrate_issues`，所以创建子任务后立即带回
  `parent` 与 `subtask_progress`。

### 前端

- `SubtaskSection.vue`（详情页）：父任务行（#编号 + 标题，归档时显示“父任务已归档”徽标）、
  `completed/total` 进度条、直接子级列表（编号、标题、状态名）、单行快速新增。
  新增失败时保留输入并就地报错；只读时禁用。
- `useBoard` 新增 children 查询（键 `issue-children/{tenant}/{id}`，仅在详情面板打开时启用）、
  `addSubtask` 与三个派生值；新增子任务后失效 children 查询、写入 `keys.issue` 并 reconcile 看板，
  父任务完成度随列表刷新。
- 子任务移动（拖拽或详情面板状态下拉）完成后额外触发一次后台 reconcile，让父任务完成度立即
  反映新状态；顶层卡片的普通移动仍只走乐观更新与 move 回执，不额外拉取。
- 详情面板把 `subtask_progress`、`parent` 直接渲染；新增子任务沿用默认 `backlog` 状态。
  子任务仍是普通 issue，因此也会出现在看板对应列。
- `issueSchema` 对三个新字段提供默认值（`null` / `0/0`），旧后端响应仍能正常渲染。

## 验收

- [x] 可创建多级子任务；层级在详情页正确显示。
- [x] 父任务完成度只统计直接子级。
- [x] 自己挂自己、A→B→A 均被拒绝。
- [x] 跨租户父任务不可见（404）。
- [x] 归档父任务不级联删除子任务。

## 测试

后端（`modules/issues/api.rs` 新增 8 例，`platform/db.rs` 新增 1 例）：

- 创建子任务并列出直接子级；父任务摘要、`subtask_progress` 初始值；
- 多级层级：父级 children 只返回直接子级，孙级不影响父级完成度；
- 完成度 0 / 部分 / 全部三种情况（`done` 与 `cancelled` 都计为完成）；
- 归档子级后从列表隐藏且不计入完成度；
- 自引用与 A→B→A 环返回 `422 parent_id: cycle`；摘除后可合法改挂；
- 未知 / 跨租户父级返回 `422 parent_id: unknown`，children 端点返回 404；
- 归档父任务后子任务保留且 `parent.archived_at` 非空；
- 重复提交同一父级不递增 revision；
- 触发器拒绝跨租户与自引用父级（含 INSERT 与 UPDATE）。

前端（`BoardPage.spec.ts` 新增 5 例）：

- 详情页显示直接子级、状态名与 1/2 进度；
- 面板快速新增子任务（调用参数含 `parent_id`，输入清空）；
- 子任务移动后父任务完成度刷新为 1/1；
- 父任务引用与“父任务已归档”徽标；
- 新增失败保留输入并显示错误。

## 验证记录

- `cargo test`：后端 135 例通过。
- `cargo clippy --all-targets --all-features -- -D warnings`：通过。
- `cargo fmt --check`：通过。
- `npm test`：8 个文件、138 个用例通过。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。
- 浏览器手动验证（Vite + standalone backend）：创建父任务 → 详情页新增两个子任务 →
  把子任务改为已完成，父任务进度从 0/2 变为 2/2（无需刷新）；打开子任务显示父任务；
  在子任务下再建一层子任务；归档父任务后子任务仍在看板，子任务详情显示“父任务已归档”。

## 风险

- 不要做无限层级汇总；MVP 只算直接子级。
- 归档父任务时明确 UI 语义，避免用户以为子任务被删。
- 子任务完成后触发一次列表 reconcile 以刷新父任务完成度；顶层卡片移动不额外拉取，
  避免快速连续拖拽时的无谓请求。
