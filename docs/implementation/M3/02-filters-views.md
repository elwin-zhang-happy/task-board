# M3-02 · 筛选、列隐藏与本地视图

| 项 | 内容 |
|---|---|
| 所属阶段 | M3 |
| 依赖 | M3-01 |
| 预计 | 1.5 天 |
| 对应需求 | FR-11、FR-12 |
| 对应设计 | [§6.1](../../task-board-design.md#61-状态归属)、[§7.2](../../task-board-design.md#72-接口清单) |
| 状态 | [x] 已完成 |

## 目标

- 列表查询参数：状态、优先级、标签、关键词；多条件 AND。
- 筛选条件写入 URL；默认只在会话内保留，重启后重置。
- 命名视图保存在 localStorage，不建服务端 `saved_view` 表。
- 列显示/隐藏写入 localStorage，至少保留 3 列。
- 项目筛选延后到 v0.3；本文件不引入 `project_id`。

## 接口

```http
GET /api/issues?status=in_progress&priority=high&label_id=<uuid>&q=登录&limit=200&offset=0
X-Tenant-ID: <uuid>
```

不新增 `/api/views`；保存视图是纯前端偏好。

`view` 的本地结构：

```json
{
  "name": "我的进行中",
  "layout": "board",
  "filter": { "status": ["in_progress"], "priority": ["high"] },
  "display": { "grouping": "status", "showEmpty": true, "hiddenColumns": ["backlog"] }
}
```

## 实现步骤

1. `ListIssuesQuery` 支持多值参数；SQL 用 `IN` 绑定，禁止拼接。
2. 关键词：MVP 用大小写不敏感的子串匹配（`instr(lower(title), lower(?))`，
   等价于转义后的 `LIKE '%q%'`，无通配符风险，上限 200 字符）；M5 再切 FTS5。
3. 前端筛选栏：chip + 下拉；变更写入 URL query。
4. 视图与列隐藏存 localStorage：`task-board.views`、`task-board.hiddenColumns`；启动时读取，至少保留 3 列可见。
5. 保存/另存为/删除视图；启动加载内置视图（全部、未完成、已完成）。
6. 应用视图时把 filter/display 合并到当前状态；不写后端。
7. 项目筛选、项目分组延后到 v0.3；本文件不实现。

## 涉及文件

```
crates/backend/src/modules/issues/{dto,repo,service,api}.rs
src/api/issues.ts
src/features/board/{boardFilters,boardViews}.ts              # 新增
src/features/board/FilterBar.vue                             # 新增
src/features/board/{useBoard,BoardPage}.ts/vue
src/stores/ui.ts
src/features/board/{BoardPage,boardFilters,boardViews}.spec.ts
```

## 实现说明

### 后端

- `ListIssuesQuery` 的 `status`、`priority`、`label_id` 改为列表参数，格式为逗号分隔
  （`status=backlog,todo`）；`serde_urlencoded` 每个键只提供单个字符串，因此用自定义
  `deserialize_list` 拆分、trim 并丢弃空段。
- 服务层逐值校验：状态必须存在于 `status_def`（一次批量查询）、优先级必须在白名单内、
  标签必须是 UUID；重复值先去重，非法值仍返回 `422 validation_failed` 与原字段名
  （`status` / `priority` / `label_id`）。
- SQL 由 `QueryBuilder` 构造：同类多值用 `IN (...)` 绑定，标签用
  `EXISTS (... label_id IN (...))`；没有任何字符串拼接。同类多值为 OR，
  不同条件之间为 AND。
- 关键词对标题和描述做 `lower()` 子串匹配，trim 后上限 200 字符，超长返回
  `422 q=too_long`；前端输入框和 URL 恢复也会截断到同一上限。
- 未新增迁移：没有 `saved_view` 表，也没有 `/api/views` 接口。

### 前端

- `src/features/board/boardFilters.ts`：`BoardFilter` 类型、URL 解析/序列化、
  转为 API 参数、条件比较与切换；空值不写入 URL/请求。
- `src/stores/ui.ts`：`filter` 启动时从 `window.location.search` 恢复；`hiddenColumns`
  从 `task-board.hiddenColumns` 恢复；`savedViews` 从 `task-board.views` 恢复。
- `useBoard` 在 `filter` 变化时用 `history.replaceState` 写回 URL（保留无关键），
  查询键随筛选变化；筛选结果为空时显示“无匹配任务”，与空看板引导区分。
- `FilterBar.vue`：状态/优先级/标签下拉 + 关键词 + 已选 chip + 清除；视图下拉
  （自定义 / 全部 / 未完成 / 已完成 / 本地视图），保存、删除视图；列显隐菜单。
  四个下拉同时只展开一个。
- 内置视图由 meta 的状态 `category` 派生：未完成 = `unstarted`/`started`，
  已完成 = `done`；`cancelled` 等 `closed` 状态只出现在“全部”。
- 用户视图按 `{ name, layout, filter, display }` 存入 `task-board.views`；
  应用时把 `filter` 与 `display` 合并进当前状态（含列显隐），不写后端。
- 列隐藏：`sanitizeHiddenColumns` 丢弃未知列，并在可见列少于 3 时按看板顺序恢复；
  只剩 3 列时，列菜单中剩余的可见列复选框禁用。
- `showEmpty` 属于视图 `display`，默认开启；关闭后空列不渲染。
- 拖拽与筛选：服务端要求移动锚点在完整列中相邻。筛选生效时按需拉取未筛选列表
  （`BOARD_FILTERS`），把可见槽位换算成完整列的相邻锚点再提交；乐观更新仍按
  可见邻居定位。详情面板的状态移动同样处理。

## 验收

- [x] “高优先级 + 标签 A”只显示同时满足的任务。
- [x] 清除筛选恢复全部。
- [x] 刷新页面后筛选条件从 URL 恢复。
- [x] 保存视图后重启可一键还原；视图数据只存在本地。
- [x] 隐藏列后刷新保持，且无法隐藏到少于 3 列。
- [x] 不产生 `saved_view` 表或 `/api/views` 接口。

## 测试

后端（`modules/issues/api.rs` 新增 4 例）：

- `status`/`priority` 多值组合、空结果、空白与重复值；
- 多标签 OR、标签与状态 AND；
- 状态 + 优先级 + 标签 + 关键词全条件 AND；
- 非法的状态/优先级/标签多值返回 422 字段错误。

前端：

- `boardFilters.spec.ts`（9 例）：URL 逗号/重复参数解析、默认值、序列化省略空值、
  保留无关键、API 参数转换、切换、比较与规范化、关键词 200 字符上限。
- `boardViews.spec.ts`（13 例）：视图 JSON 往返、损坏数据丢弃与默认值合并、
  同名覆盖、仅持久化用户视图、内置视图按 category 派生、视图匹配；
  列隐藏的未知列清理、3 列下限、持久化与恢复、meta 未加载时保留隐藏列。
- `BoardPage.spec.ts`（新增 10 例）：状态+优先级 AND、URL 恢复、URL 写回与清除、
  无匹配提示、标签筛选、保存/重启后应用视图、应用视图的列显示、
  删除用户视图与保留内置名称、列隐藏持久化与 3 列下限、筛选下拖拽使用完整列锚点。
- `boardDrops.spec.ts`（新增 5 例）：筛选隐藏中间/前后卡片时的锚点扩展，以及缺少
  完整快照时退回可见锚点。

## 验证记录

- `cargo test`：后端 126 例、Tauri 5 例通过。
- `cargo clippy --all-targets --all-features -- -D warnings`：通过。
- `cargo fmt --check`：通过。
- `npm test`：8 个文件、125 个用例通过。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。
- 浏览器手动验证（Vite + standalone backend）：筛选 AND、清除、URL 刷新恢复、
  视图保存/应用/删除、列隐藏刷新保持与 3 列下限。
- 复查补充：关键词 200 字符上限、meta 未加载时保留视图隐藏列、筛选下拖拽的完整列
  锚点；vitest 8 文件 137 例、`vue-tsc --noEmit` 通过。

## 风险

- 不要把筛选状态只放在 Pinia；URL 才是可分享/可恢复的来源。
- 视图存在 localStorage，跨设备不同步；这是本轮明确取舍。
- 项目筛选延后，避免与 v0.3 的 `project_id` 迁移交叉。
- 筛选下每次拖拽会先按需读取一次未筛选列表，多一个本地请求；读取失败时退回可见
  锚点，由服务端 `409 position_conflict` 兜底，不会写错位置。
