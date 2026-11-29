# V1.1-05 · 运行面板

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-04 |
| 预计 | 2–3 天 |
| 对应需求 | FR-AG-03、FR-AG-04 |
| 对应设计 | [§8.13](../../task-board-design.md#813-前端) |
| 状态 | [x] 已完成 |

## 目标

- 卡片提供“运行”入口与状态徽标；排队徽标不改变任务状态。
- 详情面板展示运行历史、当前运行、流式日志、耗时与费用。
- 支持取消（二次确认）与重跑。
- 关闭再打开后能恢复正在运行的状态与日志。

## 组件

```
api/
├── runs.ts            # 触发、历史、取消、事件回放
└── events.ts          # fetch 读取 SSE、帧解析

features/runs/
├── RunButton.vue      # 触发 + 智能体选择 + 首次确认
├── RunBadge.vue       # queued/running/succeeded/failed/cancelled
├── RunPanel.vue       # 当前运行 + 历史 + 取消/重跑
├── RunTimeline.vue    # 虚拟化事件时间线
├── useRuns.ts         # 查询、SSE 重连、动作
└── runStore.ts        # 打开的 run 的事件缓冲
```

## 步骤

1. `RunButton`：首次点击弹确认；无可用 agent 时引导去设置页；排队只显示 `queued` 徽标。
2. `RunBadge`：卡片角落显示状态；`running` 显示脉冲点。
3. `RunTimeline`：
   - 虚拟滚动；
   - 文本/工具调用分组；
   - 自动滚动到底部，用户上滑后暂停；
   - 内存只保留最近 2000 条。
4. `useRunStream`：
   - fetch 流解析 SSE；
   - 指数退避重连；
   - 重连后 `snapshot` + `after_seq` 补齐。
5. 取消：二次确认 → `POST /cancel` → 等待状态变 `cancelled`；排队中取消不改变任务状态。
6. 查询 key 带 `tenantId`；事件增量写入 Query 缓存；展示 `cost_usd` 与超时/预算上限。

## 验收

- [x] 点击运行后 3 秒内看到首条日志（dev 浏览器 + fake CLI 实测，约 1 秒出现 init/assistant）。
- [x] 卡片状态实时变化（徽标 queued/running/终态；issue 状态同步落到 `in_review`/`blocked`）。
- [x] 日志量大时不阻塞看板操作（固定行高虚拟窗口 + 每 run 2000 条上限）。
- [x] 取消有确认，5 秒内变为已取消（浏览器实测确认后约 1 秒内显示已取消；后端 finalize 为毫秒级）。
- [x] 关闭再打开，正在运行的任务状态与日志恢复（刷新后徽标仍为运行中，面板通过 snapshot + `after_seq` 回放日志）。
- [x] 失败运行能看到错误与 stderr 尾部（`RunPanel` 显示 error_code/error_message，时间线显示 stderr 行）。
- [x] 卡片显示 `succeeded`/`failed`/`cancelled` 终态徽标。
- [x] `in_review` 详情面板提供「通过」按钮，点击后进入 `done`。

## 测试

- `events.spec.ts`：SSE 帧解析、命名事件、跨 chunk 拼接、非 2xx。
- `useRuns.spec.ts`：指数退避重连、终端事件不被过期 cancel 响应复活、未打开 run 不缓存事件、首屏回放从 seq 0 开始。
- `runStore.spec.ts`：2000 条截断、按 seq 去重、最多跟踪 20 个 run。
- `RunTimeline.spec.ts`：文本/工具调用分组、虚拟窗口、2000 条提示、空状态。
- `RunButton.spec.ts` / `RunPanel.spec.ts`：首次确认、无智能体引导设置、取消二次确认、重跑、失败详情。
- `BoardPage.spec.ts`：卡片运行徽标、从卡片选择智能体后触发。

## 实现补充

- 已完成：`RunButton`（首次确认、智能体选择、无智能体时跳转设置）、`RunBadge`、`RunPanel`（当前运行、历史、取消二次确认、重跑、费用/耗时/分支/错误）、`RunTimeline`（固定行高虚拟窗口、2000 条截断、跟随滚动、用户上滑后暂停）、`useRuns`（fetch 读取 SSE、指数退避重连、`snapshot` + `after_seq` 回放、重连后刷新打开任务的运行历史）。
- 事件 Store 只为用户打开过的 run 保留事件，最多跟踪 20 个 run；未打开 run 的实时事件直接丢弃，避免长会话内存增长，也避免首屏回放从错误游标开始。
- 取消响应与 SSE 终态可能乱序：缓存更新按 `updated_at` 拒绝更旧的 run，避免“取消中”徽标被过期响应复活。
- 后端回放返回 `after_seq` 之后最近的 2000 条；时间线底部提示“仅显示最近 2000 条”。
- 未实现：向上滚动加载更早日志。后端只有 `after_seq`，没有 `before_seq`；超过 2000 条时无法在面板内继续向上翻页。
- dev 浏览器已用 fake CLI 验证：触发、首条日志、运行中徽标、面板历史/时间线/费用/分支、刷新恢复运行态与日志、取消确认与终态。真实 Claude CLI 的交互尚未人工验证。
- 队列位置：`RunBadge` 在 `queued` 时显示“排队中 · 第 N 位”，数据来自 `Run.queue_position`。
- 卡片徽标：`useRuns` 维护每个 issue 的最新运行（含 `succeeded`/`failed`/`cancelled`），通过 SSE `run.updated` 与面板历史更新；卡片显示终态徽标，运行按钮仍只在没有活动运行时出现。
- 验收：详情面板在 issue 处于 `in_review` 时显示「通过」按钮，点击后复用 move 逻辑进入 `done`；不会自动进入 `done`。

## 风险

- 不要一次性渲染全部事件；虚拟列表 + 截断。
- 自动滚动要尊重用户手动上滑。
