# M3-02 · 筛选、列隐藏与本地视图

| 项 | 内容 |
|---|---|
| 所属阶段 | M3 |
| 依赖 | M3-01 |
| 预计 | 1.5 天 |
| 对应需求 | FR-11、FR-12 |
| 对应设计 | [§6.1](../../task-board-design.md#61-状态归属)、[§7.2](../../task-board-design.md#72-接口清单) |
| 状态 | [ ] 未开始 |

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
2. 关键词：MVP 用 `LIKE '%q%'`（M5 再切 FTS5）。
3. 前端筛选栏：chip + 下拉；变更写入 URL query。
4. 视图与列隐藏存 localStorage：`task-board.views`、`task-board.hiddenColumns`；启动时读取，至少保留 3 列可见。
5. 保存/另存为/删除视图；启动加载内置视图（全部、未完成、已完成）。
6. 应用视图时把 filter/display 合并到当前状态；不写后端。
7. 项目筛选、项目分组延后到 v0.3；本文件不实现。

## 验收

- [ ] “高优先级 + 标签 A”只显示同时满足的任务。
- [ ] 清除筛选恢复全部。
- [ ] 刷新页面后筛选条件从 URL 恢复。
- [ ] 保存视图后重启可一键还原；视图数据只存在本地。
- [ ] 隐藏列后刷新保持，且无法隐藏到少于 3 列。
- [ ] 不产生 `saved_view` 表或 `/api/views` 接口。

## 测试

- 查询参数矩阵：单条件、多条件、空结果。
- 视图 JSON 序列化/反序列化与默认值合并。
- 列隐藏持久化与最少 3 列约束。

## 风险

- 不要把筛选状态只放在 Pinia；URL 才是可分享/可恢复的来源。
- 视图存在 localStorage，跨设备不同步；这是本轮明确取舍。
- 项目筛选延后，避免与 v0.3 的 `project_id` 迁移交叉。
