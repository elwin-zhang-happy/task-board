// Run state for the board: active badges, history, live SSE updates, actions.

import { computed, onBeforeUnmount, reactive, ref, watch, type Ref } from "vue";
import { useQuery, useQueryClient } from "@tanstack/vue-query";

import { listAgents } from "../../api/agents";
import { errorMessage, isApiError } from "../../api/errors";
import { streamEvents, type StreamEvent } from "../../api/events";
import { keys } from "../../api/keys";
import {
  ACTIVE_RUN_STATUSES,
  cancelRun as cancelRunApi,
  followUpRun as followUpRunApi,
  listRunEvents,
  listRuns,
  triggerRun as triggerRunApi,
} from "../../api/runs";
import type { Agent, Issue, Run, RunEvent, RunList } from "../../api/schemas";
import { useRunStore } from "./runStore";

/** Whether a run still occupies its issue. */
export function isActiveRun(run: Pick<Run, "status">): boolean {
  return (ACTIVE_RUN_STATUSES as readonly string[]).includes(run.status);
}

/** Exponential reconnect delay, capped at 30 seconds. */
export function reconnectDelay(attempt: number): number {
  return Math.min(30_000, 500 * 2 ** Math.min(Math.max(attempt, 0), 6));
}

/** User-facing text for the trigger's documented conflict codes. */
function triggerErrorMessage(value: unknown): string {
  if (isApiError(value)) {
    switch (value.code) {
      case "run_already_active":
        return "该任务正在运行，请等待当前运行结束";
      case "agent_cli_unavailable":
        return "智能体 CLI 不可用，请先在设置中探测并重试";
      case "agent_disabled":
        return "智能体已停用";
      case "issue_archived":
        return "已归档的任务不能运行";
      default:
        break;
    }
  }
  return errorMessage(value);
}

/** User-facing text for the follow-up endpoint's documented failures. */
export function followUpErrorMessage(value: unknown): string {
  if (isApiError(value)) {
    switch (value.code) {
      case "run_already_active":
        return "这张卡正在运行，结束后再继续";
      case "parent_run_not_terminal":
        return "上一次运行还没结束，等它结束后再继续";
      case "parent_run_missing_session":
        return "这次运行没有可续接的会话，请改「重跑」开新会话";
      case "resume_unavailable":
        return "工作目录无法恢复，无法接续这次会话";
      case "resume_mismatch":
        return "会话接续失败：CLI 换了一条会话";
      case "agent_cli_unavailable":
        return "智能体 CLI 不可用，请先在设置中探测并重试";
      case "agent_disabled":
        return "智能体已停用";
      case "issue_archived":
        return "已归档的任务不能运行";
      case "validation_failed":
        return "跟进消息不能为空，且不能超过 20000 字符";
      default:
        break;
    }
  }
  return errorMessage(value);
}

/**
 * Wires run queries, SSE, and actions for the board.
 *
 * One SSE connection is shared by every card and the detail panel. It feeds the
 * active-run query, issue history caches, and the event store; a lost
 * connection reconnects with backoff and reloads the snapshot plus any events
 * the timeline already held.
 */
export function useRuns(
  tenantId: Ref<string>,
  enabled: Ref<boolean>,
  openIssueId: Ref<string | null>,
) {
  const queryClient = useQueryClient();
  const runStore = useRunStore();
  const error = ref("");

  const agentsQuery = useQuery({
    queryKey: computed(() => keys.agents(tenantId.value)),
    queryFn: ({ signal }) => listAgents({ signal }),
    enabled,
    retry: 1,
    retryDelay: 500,
    // The startup probe fills `cli_available` shortly after launch; polling
    // lets the card's run button recover without reopening the settings page.
    staleTime: 15_000,
    refetchInterval: 15_000,
  });

  const activeRunsQuery = useQuery({
    queryKey: computed(() => keys.activeRuns(tenantId.value)),
    queryFn: ({ signal }) =>
      listRuns({ status: [...ACTIVE_RUN_STATUSES] }, { signal }),
    enabled,
    retry: 1,
    retryDelay: 500,
    // SSE is the primary path; polling keeps badges honest if the stream is
    // unavailable for a while.
    refetchInterval: 15_000,
  });

  const issueRunsQuery = useQuery({
    queryKey: computed(() =>
      keys.issueRuns(tenantId.value, openIssueId.value ?? ""),
    ),
    queryFn: ({ signal }) =>
      listRuns({ issue_id: openIssueId.value ?? "" }, { signal }),
    enabled: computed(() => enabled.value && openIssueId.value !== null),
    retry: 1,
    retryDelay: 500,
  });

  const agents = computed<Agent[]>(() =>
    (agentsQuery.data.value?.items ?? []).filter((agent) => agent.enabled),
  );
  const activeRuns = computed(() => activeRunsQuery.data.value?.items ?? []);
  const activeRunByIssue = computed(() => {
    const map = new Map<string, Run>();
    for (const run of activeRuns.value) {
      map.set(run.issue_id, run);
    }
    return map;
  });
  const issueRuns = computed(() => issueRunsQuery.data.value?.items ?? []);

  /**
   * The newest run seen for each issue, including terminal states.
   *
   * `activeRuns` only contains queued/running rows, but FR-AG-03 asks the card
   * to show `succeeded`/`failed`/`cancelled` as well. SSE `run.updated` events
   * and the panel's history query feed this map.
   */
  const latestRunByIssue = reactive(new Map<string, Run>());

  function rememberRun(run: Run): void {
    const latest = latestRunByIssue.get(run.issue_id);
    if (!latest || latest.updated_at <= run.updated_at) {
      latestRunByIssue.set(run.issue_id, run);
    }
  }

  watch(
    issueRuns,
    (runs) => {
      for (const run of runs) {
        rememberRun(run);
      }
    },
    { immediate: true },
  );

  const badgeRunByIssue = computed(() => {
    const map = new Map(latestRunByIssue);
    for (const [issueId, run] of activeRunByIssue.value) {
      map.set(issueId, run);
    }
    return map;
  });

  const currentRun = computed<Run | undefined>(() => {
    const issueId = openIssueId.value;
    if (!issueId) {
      return undefined;
    }
    return activeRunByIssue.value.get(issueId) ?? issueRuns.value[0];
  });

  function eventsFor(runId: string): readonly RunEvent[] {
    return runStore.eventsByRun[runId] ?? [];
  }

  async function loadEvents(runId: string): Promise<void> {
    // Track first: live events that race the replay must be kept, and only a
    // tracked run may contribute to `after`. Otherwise events delivered while
    // the panel was closed would hide the beginning of the log.
    runStore.track(runId);
    const after = runStore.lastSeq(runId);
    try {
      const page = await listRunEvents(runId, after);
      runStore.merge(runId, page.items);
    } catch (cause) {
      error.value = `日志加载失败：${errorMessage(cause)}`;
    }
  }

  let controller: AbortController | null = null;
  let stopped = true;
  let attempt = 0;
  let generation = 0;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let retryResolve: (() => void) | null = null;

  /**
   * Stops the current connection loop.
   *
   * Bumping the generation makes an older loop exit even if it already passed
   * its `stopped` check; resolving the pending retry wakes it up so it can see
   * that it is stale instead of hanging on a cleared timer.
   */
  function stopStream(): void {
    stopped = true;
    generation += 1;
    controller?.abort();
    controller = null;
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
    retryResolve?.();
    retryResolve = null;
  }

  function scheduleReconnect(): Promise<void> {
    return new Promise((resolve) => {
      retryResolve = resolve;
      retryTimer = setTimeout(() => {
        retryTimer = null;
        retryResolve = null;
        resolve();
      }, reconnectDelay(attempt));
    });
  }

  async function connect(): Promise<void> {
    const myGeneration = generation;
    stopped = false;
    while (!stopped && myGeneration === generation && enabled.value) {
      controller = new AbortController();
      const signal = controller.signal;
      try {
        await streamEvents((event) => handleEvent(event), signal);
        if (myGeneration !== generation) {
          return;
        }
        attempt = 0;
      } catch (cause) {
        if (stopped || signal.aborted || myGeneration !== generation) {
          return;
        }
        attempt += 1;
        error.value = `事件流断开，正在重连：${errorMessage(cause)}`;
      }
      if (stopped || myGeneration !== generation || !enabled.value) {
        return;
      }
      await scheduleReconnect();
    }
  }

  function handleEvent(event: StreamEvent): void {
    try {
      switch (event.event) {
        case "snapshot": {
          attempt = 0;
          error.value = "";
          const data = asRecord(event.data);
          const runs = Array.isArray(data?.runs) ? (data.runs as Run[]) : [];
          setActiveRuns(runs);
          refreshOpenIssueRuns();
          refreshOpenIssueViews();
          void queryClient.invalidateQueries({
            queryKey: ["issues", tenantId.value],
          });
          break;
        }
        case "run.updated": {
          attempt = 0;
          const run = asRecord(event.data)?.run as Run | undefined;
          if (run) {
            updateActiveRun(run);
            updateIssueRunCache(run);
          }
          break;
        }
        case "issue.updated": {
          const issue = asRecord(event.data)?.issue as Issue | undefined;
          if (issue) {
            queryClient.setQueryData(keys.issue(tenantId.value, issue.id), issue);
            void queryClient.invalidateQueries({
              queryKey: ["issues", tenantId.value],
            });
            void queryClient.invalidateQueries({
              queryKey: keys.issueComments(tenantId.value, issue.id),
            });
            void queryClient.invalidateQueries({
              queryKey: keys.issueActivity(tenantId.value, issue.id),
            });
          }
          break;
        }
        case "comment.updated": {
          const issueId = asRecord(event.data)?.issue_id;
          if (typeof issueId === "string") {
            void queryClient.invalidateQueries({
              queryKey: keys.issueComments(tenantId.value, issueId),
            });
            void queryClient.invalidateQueries({
              queryKey: keys.issueActivity(tenantId.value, issueId),
            });
          }
          break;
        }
        case "board.changed": {
          // Another process committed to the shared database; refresh
          // everything the board shows instead of trusting the missed events.
          attempt = 0;
          void queryClient.invalidateQueries({
            queryKey: ["issues", tenantId.value],
          });
          void queryClient.invalidateQueries({
            queryKey: keys.labels(tenantId.value),
          });
          void activeRunsQuery.refetch();
          refreshOpenIssueRuns();
          refreshOpenIssueViews();
          break;
        }
        case "run.log": {
          const record = event.data as RunEvent;
          if (
            record &&
            typeof record.run_id === "string" &&
            typeof record.seq === "number" &&
            typeof record.kind === "string"
          ) {
            runStore.append(record);
          }
          break;
        }
        case "resync": {
          void activeRunsQuery.refetch();
          refreshOpenIssueRuns();
          for (const runId of runStore.loadedRunIds) {
            void loadEvents(runId);
          }
          break;
        }
      }
    } catch (cause) {
      console.warn("[runs] 处理事件流消息失败", cause);
    }
  }

  /**
   * Refreshes the open issue's history.
   *
   * `run.updated` is the only signal that a run reached a terminal state, so a
   * disconnect can leave the panel showing an old run list. The snapshot tells
   * us the stream is back, which is the right moment to reconcile.
   */
  function refreshOpenIssueRuns(): void {
    const issueId = openIssueId.value;
    if (!issueId) {
      return;
    }
    void queryClient.invalidateQueries({
      queryKey: keys.issueRuns(tenantId.value, issueId),
    });
  }

  /**
   * Refreshes the open issue's detail views after a missed-event signal.
   *
   * Runs have their own helper; comments, activity, subtasks, and the issue
   * row itself are reloaded only while the panel is open.
   */
  function refreshOpenIssueViews(): void {
    const issueId = openIssueId.value;
    if (!issueId) {
      return;
    }
    for (const key of [
      keys.issue(tenantId.value, issueId),
      keys.issueComments(tenantId.value, issueId),
      keys.issueActivity(tenantId.value, issueId),
      keys.issueChildren(tenantId.value, issueId),
    ]) {
      void queryClient.invalidateQueries({ queryKey: key });
    }
  }

  function setActiveRuns(runs: readonly Run[]): void {
    const items = runs.filter((run) => isActiveRun(run) && acceptRun(run));
    for (const run of items) {
      rememberRun(run);
    }
    queryClient.setQueryData<RunList>(keys.activeRuns(tenantId.value), {
      items,
      total: items.length,
    });
  }

  /**
   * Latest run state seen, used to reject stale action responses.
   *
   * A cancel request can return `running` plus `cancel_requested_at` after the
   * terminal `run.updated` event already arrived; folding that response back
   * into the cache would resurrect the badge forever.
   */
  const latestRuns = new Map<string, Run>();

  function acceptRun(run: Run): boolean {
    const latest = latestRuns.get(run.id);
    if (latest && latest.updated_at > run.updated_at) {
      return false;
    }
    latestRuns.set(run.id, run);
    if (latestRuns.size > 200) {
      const oldest = latestRuns.keys().next().value;
      if (oldest) {
        latestRuns.delete(oldest);
      }
    }
    return true;
  }

  function updateActiveRun(run: Run): void {
    if (!acceptRun(run)) {
      return;
    }
    rememberRun(run);
    queryClient.setQueryData<RunList>(
      keys.activeRuns(tenantId.value),
      (previous) => {
        const items = (previous?.items ?? []).filter(
          (item) => item.id !== run.id && item.issue_id !== run.issue_id,
        );
        if (isActiveRun(run)) {
          items.push(run);
        }
        return { items, total: items.length };
      },
    );
  }

  function updateIssueRunCache(run: Run): void {
    if (!acceptRun(run)) {
      return;
    }
    rememberRun(run);
    const key = keys.issueRuns(tenantId.value, run.issue_id);
    const previous = queryClient.getQueryData<RunList>(key);
    if (!previous) {
      return;
    }
    const items = [run, ...previous.items.filter((item) => item.id !== run.id)].sort(
      (left, right) => right.created_at.localeCompare(left.created_at),
    );
    queryClient.setQueryData<RunList>(key, { items, total: items.length });
  }

  async function start(issue: Issue | string, agentId: string): Promise<Run> {
    const issueId = typeof issue === "string" ? issue : issue.id;
    error.value = "";
    try {
      const run = await triggerRunApi(issueId, agentId);
      updateActiveRun(run);
      updateIssueRunCache(run);
      void queryClient.invalidateQueries({
        queryKey: keys.activeRuns(tenantId.value),
      });
      return run;
    } catch (cause) {
      error.value = `运行失败：${triggerErrorMessage(cause)}`;
      throw cause;
    }
  }

  async function cancel(runId: string): Promise<Run> {
    error.value = "";
    try {
      const run = await cancelRunApi(runId);
      updateActiveRun(run);
      updateIssueRunCache(run);
      return run;
    } catch (cause) {
      error.value = `取消失败：${errorMessage(cause)}`;
      throw cause;
    }
  }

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

  watch(
    [enabled, tenantId],
    ([isEnabled]) => {
      stopStream();
      if (isEnabled) {
        attempt = 0;
        void connect();
      }
    },
    { immediate: true },
  );

  onBeforeUnmount(stopStream);

  return {
    agents,
    activeRuns,
    activeRunByIssue,
    badgeRunByIssue,
    issueRuns,
    currentRun,
    issueRunsPending: computed(() => issueRunsQuery.isPending.value),
    issueRunsError: computed(() =>
      issueRunsQuery.error.value ? errorMessage(issueRunsQuery.error.value) : "",
    ),
    error,
    clearError: () => {
      error.value = "";
    },
    eventsFor,
    loadEvents,
    start,
    cancel,
    followUp,
  };
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object"
    ? (value as Record<string, unknown>)
    : null;
}
