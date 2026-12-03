import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, ref } from "vue";
import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import { isActiveRun, reconnectDelay, useRuns } from "./useRuns";
import { ApiError } from "../../api/errors";
import type { StreamEvent } from "../../api/events";
import type { Run } from "../../api/schemas";

const apiMock = vi.hoisted(() => ({
  listRuns: vi.fn(),
  listRunEvents: vi.fn(),
  triggerRun: vi.fn(),
  cancelRun: vi.fn(),
  followUpRun: vi.fn(),
  listAgents: vi.fn(),
  streamEvents: vi.fn(),
}));

vi.mock("../../api/runs", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/runs")>();
  return {
    ...actual,
    listRuns: apiMock.listRuns,
    listRunEvents: apiMock.listRunEvents,
    triggerRun: apiMock.triggerRun,
    cancelRun: apiMock.cancelRun,
    followUpRun: apiMock.followUpRun,
  };
});

vi.mock("../../api/agents", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/agents")>();
  return { ...actual, listAgents: apiMock.listAgents };
});

vi.mock("../../api/events", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/events")>();
  return { ...actual, streamEvents: apiMock.streamEvents };
});

let api: ReturnType<typeof useRuns> | undefined;

function makeRun(overrides: Partial<Run> = {}): Run {
  return {
    id: "run-1",
    tenant_id: "tenant-1",
    issue_id: "issue-1",
    parent_run_id: null,
    agent_id: "agent-1",
    status: "running",
    queue_position: null,
    prompt: "prompt",
    previous_status: "todo",
    issue_revision: 1,
    session_id: null,
    worktree_path: null,
    branch: null,
    exit_code: null,
    error_code: null,
    error_message: null,
    cost_usd: null,
    cancel_requested_at: null,
    started_at: "2026-11-29T00:00:00Z",
    ended_at: null,
    created_at: "2026-11-29T00:00:00Z",
    updated_at: "2026-11-29T00:00:00Z",
    ...overrides,
  };
}

const Harness = defineComponent({
  props: {
    issue: { type: String, default: null },
  },
  setup(props) {
    const tenant = ref("tenant-1");
    const enabled = ref(true);
    const openIssue = ref<string | null>(props.issue);
    const runs = useRuns(tenant, enabled, openIssue);
    api = runs;
    return { runs };
  },
  render: () => h("div"),
});

let wrapper: VueWrapper | undefined;
let queryClientRef: QueryClient | undefined;

function mountHarness(issue: string | null = null): VueWrapper {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: Infinity, gcTime: Infinity } },
  });
  queryClientRef = queryClient;
  wrapper = mount(Harness, {
    props: issue === null ? {} : { issue },
    global: {
      plugins: [createPinia(), [VueQueryPlugin, { queryClient }]],
    },
  });
  return wrapper;
}

beforeEach(() => {
  apiMock.listRuns.mockResolvedValue({ items: [], total: 0 });
  apiMock.listRunEvents.mockResolvedValue({ items: [], total: 0 });
  apiMock.listAgents.mockResolvedValue({ items: [], total: 0 });
  apiMock.followUpRun.mockResolvedValue(makeRun());
  apiMock.streamEvents.mockImplementation(() => new Promise(() => undefined));
});

afterEach(() => {
  vi.useRealTimers();
  wrapper?.unmount();
  wrapper = undefined;
  api = undefined;
  queryClientRef = undefined;
  vi.resetAllMocks();
});

describe("run helpers", () => {
  it("uses capped exponential backoff", () => {
    expect(reconnectDelay(0)).toBe(500);
    expect(reconnectDelay(1)).toBe(1_000);
    expect(reconnectDelay(4)).toBe(8_000);
    expect(reconnectDelay(20)).toBe(30_000);
  });

  it("treats only queued and running as active", () => {
    expect(isActiveRun({ status: "queued" })).toBe(true);
    expect(isActiveRun({ status: "running" })).toBe(true);
    expect(isActiveRun({ status: "succeeded" })).toBe(false);
    expect(isActiveRun({ status: "failed" })).toBe(false);
  });
});

describe("run event history", () => {
  it("replays from the beginning when live events arrived before the panel opened", async () => {
    let deliver: ((event: unknown) => void) | undefined;
    apiMock.streamEvents.mockImplementation((onEvent: (event: unknown) => void) => {
      deliver = onEvent;
      return new Promise<void>(() => undefined);
    });

    mountHarness();
    await flushPromises();

    // The stream delivers a late event for a run nobody has opened yet.
    deliver?.({
      event: "run.log",
      data: {
        run_id: "run-1",
        seq: 40,
        kind: "assistant",
        payload: { text: "late" },
        created_at: "2026-11-29T00:00:00Z",
      },
    });
    expect(api?.eventsFor("run-1")).toHaveLength(0);

    await api?.loadEvents("run-1");

    expect(apiMock.listRunEvents).toHaveBeenCalledWith("run-1", 0);
  });

  it("keeps a terminal run for the card badge", async () => {
    let deliver: ((event: unknown) => void) | undefined;
    apiMock.streamEvents.mockImplementation((onEvent: (event: unknown) => void) => {
      deliver = onEvent;
      return new Promise<void>(() => undefined);
    });

    mountHarness();
    await flushPromises();

    const running = makeRun({ updated_at: "2026-11-29T00:00:02Z" });
    const succeeded = makeRun({
      status: "succeeded",
      updated_at: "2026-11-29T00:00:03Z",
      ended_at: "2026-11-29T00:00:03Z",
    });
    deliver?.({ event: "run.updated", data: { run: running } });
    deliver?.({ event: "run.updated", data: { run: succeeded } });
    await flushPromises();

    expect(api?.activeRuns.value).toHaveLength(0);
    expect(api?.badgeRunByIssue.value.get("issue-1")?.status).toBe("succeeded");
  });

  it("does not resurrect a terminal run from a stale cancel response", async () => {
    let deliver: ((event: unknown) => void) | undefined;
    apiMock.streamEvents.mockImplementation((onEvent: (event: unknown) => void) => {
      deliver = onEvent;
      return new Promise<void>(() => undefined);
    });

    mountHarness();
    await flushPromises();

    const running = makeRun({ updated_at: "2026-11-29T00:00:02Z" });
    const cancelled = makeRun({
      status: "cancelled",
      updated_at: "2026-11-29T00:00:03Z",
      ended_at: "2026-11-29T00:00:03Z",
    });
    deliver?.({ event: "run.updated", data: { run: running } });
    await flushPromises();
    expect(api?.activeRuns.value).toHaveLength(1);

    deliver?.({ event: "run.updated", data: { run: cancelled } });
    await flushPromises();
    expect(api?.activeRuns.value).toHaveLength(0);

    // The cancel request returns the earlier running row; it must lose to the
    // terminal event that already reached the client.
    apiMock.cancelRun.mockResolvedValue({
      ...running,
      cancel_requested_at: "2026-11-29T00:00:02Z",
    });
    await api?.cancel("run-1");
    await flushPromises();

    expect(api?.activeRuns.value).toHaveLength(0);
  });
});

describe("follow-up runs", () => {
  it("posts the message and updates the run caches", async () => {
    mountHarness("issue-1");
    await flushPromises();

    const queued = makeRun({
      id: "run-2",
      status: "queued",
      parent_run_id: "run-1",
      created_at: "2026-11-29T00:00:05Z",
      updated_at: "2026-11-29T00:00:05Z",
    });
    apiMock.followUpRun.mockResolvedValue(queued);
    apiMock.listRuns.mockResolvedValue({ items: [queued], total: 1 });

    const run = await api?.followUp("run-1", "把测试补上");
    await flushPromises();

    expect(apiMock.followUpRun).toHaveBeenCalledWith("run-1", "把测试补上");
    expect(run).toEqual(queued);
    expect(api?.activeRuns.value.map((item) => item.id)).toContain("run-2");
    expect(api?.issueRuns.value.map((item) => item.id)).toContain("run-2");
    expect(api?.currentRun.value?.id).toBe("run-2");
  });

  it("reports run_already_active with a dedicated message", async () => {
    mountHarness();
    await flushPromises();

    apiMock.followUpRun.mockRejectedValue(
      new ApiError({
        status: 409,
        code: "run_already_active",
        message: "This issue already has an active run",
      }),
    );

    await expect(api?.followUp("run-1", "继续")).rejects.toThrow();
    expect(api?.error.value).toContain("这张卡正在运行");
  });
});

describe("useRuns connection", () => {
  it("refreshes the board when another process changes the database", async () => {
    let onEvent: ((event: StreamEvent) => void) | undefined;
    apiMock.streamEvents.mockImplementation(
      (handler: (event: StreamEvent) => void) => {
        onEvent = handler;
        return new Promise(() => undefined);
      },
    );

    mountHarness();
    await flushPromises();
    expect(onEvent).toBeDefined();

    const invalidate = vi.spyOn(queryClientRef!, "invalidateQueries");
    onEvent!({ event: "board.changed", data: { revision: 7 } });
    await flushPromises();

    const queryKeys = invalidate.mock.calls.map(
      ([filters]) => (filters as { queryKey?: unknown } | undefined)?.queryKey,
    );
    expect(queryKeys).toContainEqual(["issues", "tenant-1"]);
    expect(queryKeys).toContainEqual(["labels", "tenant-1"]);
  });

  it("refreshes an issue's timeline when a comment changes", async () => {
    let onEvent: ((event: StreamEvent) => void) | undefined;
    apiMock.streamEvents.mockImplementation(
      (handler: (event: StreamEvent) => void) => {
        onEvent = handler;
        return new Promise(() => undefined);
      },
    );

    mountHarness();
    await flushPromises();
    expect(onEvent).toBeDefined();

    const invalidate = vi.spyOn(queryClientRef!, "invalidateQueries");
    onEvent!({
      event: "comment.updated",
      data: { issue_id: "issue-1", comment: { id: "comment-1" } },
    });
    await flushPromises();

    const queryKeys = invalidate.mock.calls.map(
      ([filters]) => (filters as { queryKey?: unknown } | undefined)?.queryKey,
    );
    expect(queryKeys).toContainEqual(["issue-comments", "tenant-1", "issue-1"]);
    expect(queryKeys).toContainEqual(["issue-activity", "tenant-1", "issue-1"]);
  });

  it("reconnects the event stream after a failure", async () => {
    vi.useFakeTimers();
    apiMock.streamEvents
      .mockImplementationOnce(() => Promise.reject(new Error("offline")))
      .mockImplementation(() => new Promise(() => undefined));

    mountHarness();
    await flushPromises();
    expect(apiMock.streamEvents).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(1_000);
    await flushPromises();
    expect(apiMock.streamEvents).toHaveBeenCalledTimes(2);
  });
});
