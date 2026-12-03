# 06 · 运行面板「继续会话」输入框

## 背景

05 已经能发请求、更新缓存。卡片详情里的 `RunPanel` 仍然只有「运行/重跑」、取消、历史列表，没有地方输入续聊消息，也看不出哪次 run 是跟进。

## 目标

在运行面板里加入一个安全的续聊入口：

- 仅当选中 run 已结束、有 `session_id`、卡片没有活动 run 时显示；
- 发送后自动选中新的 queued run，流式日志照常显示；
- 让用户看清本次输入和「重跑会开新会话」的区别。

## 实现步骤

1. `src/features/runs/RunPanel.vue`
   - 新 prop：

     ```ts
     followUp: (runId: string, message: string) => Promise<void>;
     ```

   - 本地状态：`message`、`sending`、`composerError`。
   - `canFollowUp` 计算：
     - 选中 run 存在且不是 `queued` / `running`；
     - `selectedRun.session_id` 非空；
     - 没有 `activeRun`；
     - 非 `readOnly`。
   - UI：
     - 在 `RunTimeline` 下方放 composer（textarea + 「继续会话」按钮）；两个组件都是 `<style scoped>`，**同名 class 不会继承样式**：把 `CommentTimeline.vue` 里 `.timeline-composer` / `.composer-actions` 那几条规则复制进 `RunPanel.vue` 的 scoped 块，或抽一个共享 `Composer.vue`，不要直接写同名 class 指望生效；
     - `Cmd/Ctrl+Enter` 发送，空消息/发送中禁用；
     - 提交调用 `props.followUp(selectedRun.id, message)`，成功清空，失败显示 `composerError`。
   - 提示文案：
     - 有活动 run：`运行中，结束后可继续会话`；
     - 选中 run 无 session：`这次运行没有产生可续接的会话`；
     - 有历史 run 时提示：`「重跑」会开新会话；「继续会话」沿用当前会话`。
   - 选中 run 有 `parent_run_id` 时，在时间线顶部渲染用户消息气泡（内容为 `run.prompt`），让上下文可见。
   - 历史列表给 `parent_run_id` 非空的 run 加一个「跟进」小标记。

2. `src/features/issue/IssuePanel.vue`
   - props 增加 `followUpRun: (runId: string, message: string) => Promise<void>`。
   - 透传给 `RunPanel` 的 `:follow-up="followUpRun"`。

3. `src/features/board/BoardPage.vue`
   - 从 `useRuns` 取 `followUp`。
   - 包一层：

     ```ts
     function followUpRun(runId: string, message: string): Promise<void> {
       return followUp(runId, message).then(() => undefined);
     }
     ```

     rejection 必须留给 `RunPanel` 的 `catch`：它据此保留输入并显示 `composerError`；composable 同时把错误写进 `error` 横幅。不要在这里吞掉 rejection，否则发送失败也会清空输入且看不到面板内提示。
   - 传给 `IssuePanel`。

## 基线

- `RunPanel` 只有运行、取消、重跑与历史选择。
- `selectedRun` 默认取 `currentRun` 或最新一条；`currentRun` 变化时会自动选中。
- `RunTimeline` 已经能渲染 assistant/delta/tool/result/init/stderr 等事件，无需改动。

## 验收标准

- [x] 终态 + 有 session + 无活动 run：显示 composer；输入并发送后调用 `followUp(selectedRun.id, text)`，成功后清空。
- [x] 活动 run 存在、`readOnly`、选中 run 无 session 时：composer 不出现或禁用，并显示对应提示。
- [x] 空消息、纯空白不能发送；发送中按钮禁用，防重复提交。
- [x] 续聊 run 选中后，`run.prompt` 以用户消息气泡显示在时间线顶部。
- [x] 历史列表能区分「跟进」run，点击后仍能查看其日志。
- [x] 「重跑」行为不变：仍创建全新会话。
- [x] 键盘 `Cmd/Ctrl+Enter` 可发送，普通 Enter 只换行。

## 验证方式

```sh
npm test -- RunPanel
npm test
npm run build
```

手工冒烟：

1. 运行一张卡到成功。
2. 在面板输入「把测试补上」，点「继续会话」。
3. 确认新 run 出现、日志流式输出、分支/worktree 与父 run 相同。
4. 运行中确认 composer 禁用；结束后再次出现。
5. 点「重跑」，确认 session id 变化。

## 备注

- 依赖 05 的 `useRuns.followUp`。
- 本任务不合并多个 run 的日志为单一时间线；Phase 1 以「选中 run + 用户消息气泡」呈现。统一会话视图可后续再做。
- 样式沿用 `CommentTimeline.vue` 的 composer 规则，但必须**复制 CSS 或抽组件**（scoped 样式不跨组件）；不要引入新的全局按钮样式，也不要把两个组件的 class 名硬凑成一份。
