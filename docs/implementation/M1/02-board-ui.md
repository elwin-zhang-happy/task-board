# M1-02 · 看板 UI 与拖拽

| 项 | 内容 |
|---|---|
| 所属阶段 | M1 |
| 依赖 | M1-01、M0-05 |
| 预计 | 1.5 天 |
| 对应需求 | FR-01、FR-02、FR-03；FR-12 延后到 M3-02 |
| 对应设计 | [§6.4](../../task-board-design.md#64-拖拽与乐观更新)、[§6.7](../../task-board-design.md#67-tauri-调用白名单) |
| 状态 | [ ] 未开始 |

## 目标

- 7 个状态列、列头计数、横向滚动。
- 卡片展示标题、优先级、截止日期、标签（Should）。
- 跨列拖拽改状态，同列拖拽排序。
- 乐观更新 + 失败回滚。
- 键盘可聚焦卡片、打开详情；拖拽不是唯一操作方式。

## 涉及文件

```
src/features/board/{BoardPage.vue,BoardColumn.vue,IssueCard.vue,useBoard.ts}
src/features/issue/IssuePanel.vue   # 只接入打开动作，内容在 M2
```

## 步骤

1. `BoardPage` 从 `meta` 拿状态顺序，从 `issues` 按状态分组。
2. `BoardColumn`：固定列宽、列内滚动、空列拖放区、列头“+”。
3. `IssueCard`：两行标题省略、优先级文本+颜色、逾期日期红色。
4. 拖拽使用 `vue-draggable-plus`：
   - `onEnd` 计算目标状态与前后邻居；
   - 带上当前 `revision` 或 `expected_status`；
   - 乐观更新缓存；
   - 调 `move`；
   - 失败回滚 + 提示 + 刷新该列。
5. 同一 issue 的 move 请求串行化。
6. 卡片 `tabindex`、Enter 打开详情、清晰焦点环。
7. 列隐藏：M1 只预留 `hiddenColumns` 状态，不交付 FR-12；完整 UI 与 localStorage 持久化由 M3-02 实现。

## 验收

- [ ] 7 列顺序与后端 `meta` 一致，计数正确。
- [ ] 跨列拖拽后状态立即变化，重启保持。
- [ ] 模拟失败时卡片回到原位并提示。
- [ ] 连续快速拖拽 10 次不重复、不错位。
- [ ] 仅键盘可聚焦卡片并打开详情。

## 测试

- Vitest：分组、计数、空列、回滚。
- 手动：拖拽 + 断网 + 恢复。
- E2E：新建 → 拖两列 → 刷新 → 顺序一致。

## 风险

- 拖拽期间不要触发卡片点击。
- 不要整板重渲染；按列更新缓存。
