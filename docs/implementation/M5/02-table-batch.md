# M5-02 · 表格视图与批量操作

| 项 | 内容 |
|---|---|
| 所属阶段 | M5 |
| 依赖 | M3-02 |
| 预计 | 1.5 天 |
| 对应需求 | 后续 Could（表格、批量） |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)（基础 Issue API）；批量接口尚未进入设计 §7.2 |
| 状态 | [x] 已完成 |

## 目标

- 表格视图：可配置列、排序、分组。
- 批量选择与批量编辑：状态、优先级、标签、归档；项目批量延后到 v0.3。
- 批量在单事务内完成，逐项使用 savepoint，返回逐项结果。

## 接口

```http
POST /api/issues/batch
{
  "issue_ids": ["..."],
  "patch": { "status": "done", "priority": "low" }
}
```

```json
{
  "updated": 2,
  "results": [
    { "issue_id": "...", "outcome": "updated" },
    { "issue_id": "...", "outcome": "skipped", "code": "invalid_status" }
  ]
}
```

`patch.status` 如果存在，必须复用 M1-01 的 move 排序逻辑（插入目标列首），不能直接 `UPDATE issue SET status`。

## 实现步骤

1. `TableColumn` 配置存前端偏好；列 = 标题、状态、优先级、标签、日期；项目列延后到 v0.3。
2. 排序参数传给后端 `ORDER BY`（白名单列，禁止拼接）。
3. 批量接口：
   - 校验所有 id 属于当前租户；
   - 单事务内逐项 `SAVEPOINT` / `ROLLBACK TO`；成功项保留，失败项记录 code；
   - `status` 变更复用 move 的内部排序函数，不另开事务；目标列首用 `before_id=null`、`after_id=目标列第一项`（空列两者为 null），整个批量仍在单事务 + savepoint 内；
   - 不承诺“整批全成功”，也不静默跳过；返回逐项 outcome。
4. 前端多选：Shift 范围选择；工具栏显示“已选 N 项”。
5. 批量编辑后更新缓存并提示跳过原因。

## 验收

- [x] 表格列可显示/隐藏，排序正确。
- [x] 批量改状态/优先级/标签成功；状态变更走 move，目标列 position 不重复。
- [x] 项目批量延后到 v0.3。
- [x] 跨租户 id 被跳过并返回原因。
- [x] 部分失败时成功项已保存，失败项可单独重试；结果逐项可解释。
- [x] 批量归档后列表与计数同步。

## 测试

- 批量接口：全成功、全失败、混合三种。
- 排序列白名单防注入。
- 批量更新后单条 GET 一致。

## 实现说明

### 后端

- `GET /api/issues` 新增 `sort`、`order` 参数。`sort` 只接受
  `board`（默认）、`number`、`title`、`status`、`priority`、`due_date`、
  `created_at`、`updated_at`；未知值返回 `422 sort=invalid`，`order` 只接受
  `asc`/`desc`，否则 `422 order=invalid`。`ORDER BY` 片段全部是编译期常量，
  请求值只决定 `ASC`/`DESC`，不存在字符串拼接；`issue.id` 永远作为最后的稳定
  排序键。
- 排序语义：标题 `COLLATE NOCASE`；状态按 `status_def.position`；优先级按
  `urgent > high > medium > low > none` 的 `CASE` 排名；截止日期用
  `due_date IS NULL ASC, due_date`，两个方向都把无日期排在最后；创建/更新时间
  按 RFC 3339 文本排序。
- `POST /api/issues/batch`：`issue_ids` 去空白、去重，空列表 `422`、超过 200
  条 `422 too_many`；`patch` 至少包含一个字段，`archive=true` 不能与状态/优先级/
  标签同时出现。状态与标签在事务前一次性校验，跨租户 id 按 `not_found` 逐项返回。
- 整个批量在 `with_write_tx` 的单个 `BEGIN IMMEDIATE` 事务内完成；每一项执行
  `SAVEPOINT`，成功 `RELEASE`，失败 `ROLLBACK TO` 后记录原因并继续，因此成功项
  保留、失败项不影响其他项。
- 状态变更复用 move 的位置算法：目标列第一张卡片作为 `after_id`，移动到列首；
  不另开事务，也不直接 `UPDATE status`。同一批多个任务进入同一列时按顺序依次
  插到列首，position 不会重复；极端非有限 position 仍走列重排。
- 优先级/标签使用与单条 PATCH 相同的更新语句和 revision 递增，并写 `updated`
  活动；状态变化写 `moved`，归档写 `archived`。响应逐项返回
  `issue_id`/`outcome`/`code`（`updated` 项附带更新后的完整 issue），并给出
  `updated`、`unchanged`、`skipped` 计数。

### 前端

- 工具栏新增“看板 / 表格”切换；布局、表格列、排序、分组分别持久化在
  `task-board.layout`、`task-board.tableColumns`、`task-board.tableSort`、
  `task-board.tableGrouping`。
- 表格列：标题、状态、优先级、标签、截止日期、创建时间；列菜单可显示/隐藏，
  至少保留一列。项目列按计划延后到 v0.3。
- 点击表头切换升/降序；排序参数只在表格布局下发给后端，看板仍由
  `buildColumns` 按 position 排列，因此两种视图互不影响。分组为纯前端逻辑，
  可按状态（`status_def.position` 顺序）或优先级渲染分组行。
- 多选支持单击切换、Shift 按当前渲染顺序范围选择、表头全选；“已选 N 项”工具
  栏提供状态、优先级、标签（覆盖）、归档与清除选择。归档需要二次确认。
- 批量响应先折叠进列表缓存并后台 reconcile；成功项离开选择，`skipped` 项保留
  选中以便单独重试。顶部结果条按 code 汇总跳过原因（已归档、任务不可见、标签
  不存在等），不会只给一个总数。
- `J`/`K` 在表格布局下按表格行顺序移动，并按 `data-issue-id` 滚动到可见区域。

## 验证记录

- `cargo test`：后端 167 例、Tauri 5 例通过。
- `cargo clippy --all-targets --all-features -- -D warnings`：通过。
- `cargo fmt --check`：通过。
- `npm test`：10 个文件、172 个用例通过。
- `npm run build`（`vue-tsc --noEmit` + `vite build`）：通过。

## 风险

- 批量不要开长事务；单次上限 200 条。
- 批量结果必须逐项返回，不能只给总数。
- 批量 `label_ids` 与单条 PATCH 一致，是“替换”而不是“追加”；前端在菜单中
  明确提示。
- 表格排序由后端完成，但分组是前端行为；跨页时同一个分组可能被分页切断，
  当前列表默认上限 2000 条，暂不构成实际问题。
