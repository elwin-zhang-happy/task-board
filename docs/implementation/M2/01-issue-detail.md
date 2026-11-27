# M2-01 · 任务详情侧栏

| 项 | 内容 |
|---|---|
| 所属阶段 | M2 |
| 依赖 | M1-02 |
| 预计 | 1.5 天 |
| 对应需求 | FR-05、FR-06、FR-13 |
| 对应设计 | [§6.5](../../task-board-design.md#65-详情侧栏) |
| 状态 | [ ] 未开始 |

## 目标

- 点击卡片从右侧打开面板，不离开看板。
- 编辑标题、描述、优先级、截止日期、标签；状态通过下拉调用 move。
- 自动保存（500ms 防抖），失败回滚。
- 归档确认；编号展示。
- `C` 打开新建，`Esc` 关闭；输入框聚焦时快捷键不生效。
- 关闭前 flush 未提交修改。

## 涉及文件

```
src/features/issue/{IssuePanel.vue,IssueFields.vue,useIssueDraft.ts}
src/stores/ui.ts          # openIssueId
src/api/issues.ts         # patch / archive
```

## 步骤

1. `openIssueId` 存 Pinia；点击卡片设置，`Esc`/遮罩清除。
2. `IssuePanel` 初始化本地 draft，字段变更立即反映在 UI。
3. 500ms 防抖调 `PATCH /api/issues/{id}`，只传变更的非 `status` 字段，并带 `expected_revision`；409 时刷新后重试。
4. 状态下拉调用 `POST /api/issues/{id}/move`，不能走 PATCH；成功后用返回的 issue + sibling_updates 覆盖缓存。
5. 保存成功：更新 Query 缓存中的 issue 与列表项。
6. 保存失败：回滚 draft 到上次已保存值；422 保留输入并显示字段错误。
7. 关闭面板前 `flush()` 最后一次修改。
8. 归档：二次确认 → `DELETE` → 移除缓存 → 关闭面板。

## 验收

- [ ] 修改任一字段后关闭重开，值保持。
- [ ] 卡片标题/优先级/日期同步更新。
- [ ] 状态下拉调用 move，目标列位置正确；PATCH 不接收 status。
- [ ] 后端不可用时修改回滚并提示。
- [ ] 422 时不丢用户输入。
- [ ] 归档后卡片消失，重启仍不出现。
- [ ] 纯键盘可完成打开、修改状态、关闭。

## 测试

- Vitest：防抖、回滚、422、flush on close。
- E2E：编辑 → 刷新 → 值保持；归档 → 刷新 → 消失。

## 风险

- 不要在每次输入立即发请求；防抖 + 单飞。
- 关闭面板时若有未完成请求，要等待或标记，避免丢失最后一次输入。
