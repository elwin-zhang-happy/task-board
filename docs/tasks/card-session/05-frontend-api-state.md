# 05 · 前端 API 与运行状态

## 背景

后端 02 已经能创建续聊 run，04 能让它真正续接会话。前端还没有：
- `Run` 的 `parent_run_id` 字段（zod 会把它丢掉）；
- 调用 follow-up 端点的 helper；
- `useRuns` 的 action 与缓存更新。

## 目标

让前端能发起续聊，并把返回的 queued run 合入现有 `activeRuns` / `issueRuns` 缓存，后续由 SSE 接管流式更新。

## 实现步骤

1. `src/api/schemas.ts`
   - `runSchema` 增加 `parent_run_id: z.string().nullable()`。

2. `src/api/runs.ts`
   - 新增：

     ```ts
     export function followUpRun(runId: string, message: string): Promise<Run> {
       return apiFetch(`/api/runs/${encodeURIComponent(runId)}/follow-up`, {
         method: "POST",
         body: { message },
         schema: runSchema,
       });
     }
     ```

3. `src/features/runs/useRuns.ts`
   - 新增 action，模式照 `start()`：

     ```ts
     async function followUp(runId: string, message: string): Promise<Run> {
       error.value = "";
       try {
         const run = await followUpRunApi(runId, message);
         updateActiveRun(run);
         updateIssueRunCache(run);
         void queryClient.invalidateQueries({
           queryKey: keys.activeRuns(tenantId.value),
         });
         return run;
       } catch (cause) {
         error.value = `发送失败：${followUpErrorMessage(cause)}`;
         throw cause;
       }
     }
     ```

   - 错误文案至少覆盖：
     - `run_already_active`：这张卡正在运行，结束后再继续；
     - `parent_run_not_terminal`：上一次运行还没结束；
     - `parent_run_missing_session`：这次运行没有可续接的会话；
     - `resume_unavailable`：工作目录无法恢复；
     - `resume_mismatch`：会话接续失败（CLI 换了一条会话）——它出现在 run 的 `error_code` 里，是运行期失败而不是 409，文案要和排队类错误分开；
     - `issue_archived` / `agent_disabled` / `agent_cli_unavailable`。
   - 从 composable 的返回值里暴露 `followUp`。

4. 复用现有 `updateActiveRun` / `updateIssueRunCache` / `acceptRun`，不要新建缓存或 SSE 通道。

## 基线

- `runSchema` 没有 `parent_run_id`；后端多返回的字段会被 zod 丢弃。
- `useRuns` 只有 `start` / `cancel` 两个写 action。
- 运行缓存通过 `activeRuns(tenant)` 与 `issueRuns(tenant, issueId)` 两个 query key 维护。

## 验收标准

- [x] 续聊接口返回的 run 能通过 `runSchema` 校验，`parent_run_id` 不再被丢弃。
- [x] `followUp` 成功后 active 列表与 issue 列表都出现新 run，`currentRun` 切换到它。
- [x] 失败时 `error` 文案能区分 409 的几种原因，不会只说「请求失败」。
- [x] 现有 `start` / `cancel` 行为与测试不变。
- [x] SSE 到达的 `run.updated` / `run.log` 仍按 run id 合并，不需要新事件类型。

## 验证方式

```sh
npm test -- useRuns
npm run build
```

建议新增（`src/features/runs/useRuns.spec.ts`）：

- `follow_up_posts_the_message_and_updates_run_caches`
- `follow_up_reports_run_already_active`

## 备注

- 依赖 02 的端点已经存在；如果 02 还没合并，可以先用 mock 写前端测试。
- 不要在前端拼 session/worktree；这些字段由后端复制并返回。
