import { describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";

import { ApiError } from "../../api/errors";
import type { Agent, Issue, Run, RunEvent } from "../../api/schemas";
import RunPanel from "./RunPanel.vue";

const ISSUE: Issue = {
  id: "issue-1",
  tenant_id: "00000000-0000-0000-0000-000000000001",
  number: 7,
  title: "Fix login",
  description: "",
  status: "in_progress",
  priority: "none",
  due_date: null,
  position: 1024,
  parent_id: null,
  parent: null,
  project_id: "project-1",
  project: { id: "project-1", name: "项目", color: "#3b82f6" },
  subtask_progress: { total: 0, completed: 0 },
  revision: 1,
  labels: [],
  archived_at: null,
  created_at: "2026-11-29T00:00:00Z",
  updated_at: "2026-11-29T00:00:00Z",
};

const AGENT: Agent = {
  id: "agent-1",
  tenant_id: ISSUE.tenant_id,
  name: "Coder",
  runtime: "claude-code",
  model: null,
  repo_path: "/repo",
  permission_mode: "acceptEdits",
  max_turns: null,
  timeout_secs: 1800,
  concurrency: 1,
  max_budget_usd: null,
  cli_path: "/usr/local/bin/claude",
  enabled: true,
  created_at: "2026-11-29T00:00:00Z",
  updated_at: "2026-11-29T00:00:00Z",
};

function makeRun(overrides: Partial<Run> = {}): Run {
  return {
    id: "run-1",
    tenant_id: ISSUE.tenant_id,
    issue_id: ISSUE.id,
    parent_run_id: null,
    agent_id: AGENT.id,
    status: "running",
    prompt: "Fix login",
    previous_status: "todo",
    issue_revision: 2,
    session_id: null,
    worktree_path: "/tmp/worktree",
    branch: "agent/TASK-7-run1",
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

function event(seq: number, kind: string, payload: unknown): RunEvent {
  return {
    run_id: "run-1",
    seq,
    kind,
    payload,
    created_at: "2026-11-29T00:00:00Z",
  };
}

type PanelProps = {
  issue: Issue;
  agents: readonly Agent[];
  runs: readonly Run[];
  currentRun?: Run;
  eventsFor: (runId: string) => readonly RunEvent[];
  loadEvents: (runId: string) => Promise<void>;
  start: (agentId: string) => void;
  cancel: (runId: string) => Promise<void>;
  followUp: (runId: string, message: string) => Promise<void>;
  readOnly?: boolean;
  openSettings?: () => void;
};

function mountPanel(overrides: Partial<PanelProps> = {}) {
  const loadEvents = vi.fn().mockResolvedValue(undefined);
  const start = vi.fn();
  const cancel = vi.fn().mockResolvedValue(undefined);
  const followUp = vi.fn().mockResolvedValue(undefined);
  const runs = overrides.runs ?? [makeRun()];
  const currentRun = "currentRun" in overrides ? overrides.currentRun : runs[0];
  const wrapper = mount(RunPanel, {
    props: {
      issue: ISSUE,
      agents: [AGENT],
      runs,
      currentRun,
      eventsFor: (runId: string) =>
        runId === "run-1"
          ? [event(1, "assistant", { text: "正在修改登录" })]
          : [],
      loadEvents,
      start,
      cancel,
      followUp,
      ...overrides,
    },
    global: { stubs: { teleport: true } },
  });
  return { wrapper, loadEvents, start, cancel, followUp };
}

describe("RunPanel", () => {
  it("loads events for the selected run and shows the stream", async () => {
    const { wrapper, loadEvents } = mountPanel();
    await flushPromises();

    expect(loadEvents).toHaveBeenCalledWith("run-1");
    expect(wrapper.text()).toContain("运行中");
    expect(wrapper.text()).toContain("正在修改登录");
    expect(wrapper.text()).toContain("Coder");
    expect(wrapper.text()).toContain("agent/TASK-7-run1");
  });

  it("requires a second click before cancelling", async () => {
    const { wrapper, cancel } = mountPanel();

    await wrapper.get('[data-test="run-cancel"]').trigger("click");
    expect(cancel).not.toHaveBeenCalled();
    expect(wrapper.find('[data-test="run-cancel-confirm"]').exists()).toBe(true);

    await wrapper.get('[data-test="run-cancel-confirm"]').trigger("click");
    await flushPromises();

    expect(cancel).toHaveBeenCalledWith("run-1");
  });

  it("hides cancel when the user browses an older run during a live one", async () => {
    const active = makeRun({ id: "run-active", status: "running" });
    const finished = makeRun({
      id: "run-old",
      status: "succeeded",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper, cancel } = mountPanel({ runs: [active, finished], currentRun: active });
    await flushPromises();

    const history = wrapper.findAll('[data-test="run-history-item"]');
    const older = history.find((item) => item.text().includes("成功"));
    await older?.trigger("click");

    expect(wrapper.find('[data-test="run-cancel"]').exists()).toBe(false);
    expect(cancel).not.toHaveBeenCalled();
  });

  it("reruns a finished issue with the chosen agent", async () => {
    const finished = makeRun({ status: "succeeded", ended_at: "2026-11-29T00:01:00Z" });
    const { wrapper, start } = mountPanel({ runs: [finished], currentRun: undefined });

    await wrapper.get('[data-test="run-open"]').trigger("click");
    await wrapper.get('[data-test="run-confirm"]').trigger("click");

    expect(start).toHaveBeenCalledWith("agent-1");
  });

  it("shows the failure code, error message, and stderr tail", () => {
    const failed = makeRun({
      status: "failed",
      error_code: "exit_nonzero",
      error_message: "boom\nstderr: fatal: something broke",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper } = mountPanel({
      runs: [failed],
      currentRun: undefined,
      eventsFor: () => [
        event(1, "stderr", { line: "fatal: something broke" }),
        event(2, "result", { is_error: true, result: "boom" }),
      ],
    });

    const text = wrapper.text();
    expect(text).toContain("失败");
    expect(text).toContain("exit_nonzero");
    expect(text).toContain("stderr: fatal: something broke");
    expect(text).toContain("fatal: something broke");
    expect(text).toContain("boom");
  });

  it("shows the empty state before the first run", () => {
    const { wrapper } = mountPanel({ runs: [], currentRun: undefined });
    expect(wrapper.text()).toContain("还没有运行记录");
    expect(wrapper.text()).toContain("点击「运行」");
  });

  it("continues a finished run's session with the composer", async () => {
    const finished = makeRun({
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper, followUp } = mountPanel({ runs: [finished], currentRun: undefined });

    const input = wrapper.get('[data-test="run-follow-up-input"]');
    await input.setValue("  把测试补上  ");
    await wrapper.get('[data-test="run-follow-up"]').trigger("click");
    await flushPromises();

    expect(followUp).toHaveBeenCalledWith("run-1", "把测试补上");
    expect((input.element as HTMLTextAreaElement).value).toBe("");
  });

  it("keeps the message and reports a failed follow-up", async () => {
    const finished = makeRun({
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper, followUp } = mountPanel({ runs: [finished], currentRun: undefined });
    followUp.mockRejectedValueOnce(
      new ApiError({
        status: 409,
        code: "run_already_active",
        message: "This issue already has an active run",
      }),
    );

    const input = wrapper.get('[data-test="run-follow-up-input"]');
    await input.setValue("继续");
    await wrapper.get('[data-test="run-follow-up"]').trigger("click");
    await flushPromises();

    expect((input.element as HTMLTextAreaElement).value).toBe("继续");
    expect(wrapper.text()).toContain("发送失败：这张卡正在运行，结束后再继续");
    expect(wrapper.get('[data-test="run-follow-up"]').attributes("disabled")).toBeUndefined();
  });

  it("does not send an empty follow-up message", async () => {
    const finished = makeRun({
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper, followUp } = mountPanel({ runs: [finished], currentRun: undefined });

    const button = wrapper.get('[data-test="run-follow-up"]');
    expect(button.attributes("disabled")).toBeDefined();
    await wrapper.get('[data-test="run-follow-up-input"]').setValue("   ");
    await button.trigger("click");

    expect(followUp).not.toHaveBeenCalled();
  });

  it("sends with Cmd/Ctrl+Enter and keeps plain Enter for newlines", async () => {
    const finished = makeRun({
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper, followUp } = mountPanel({ runs: [finished], currentRun: undefined });

    const input = wrapper.get('[data-test="run-follow-up-input"]');
    await input.setValue("继续");
    await input.trigger("keydown", { key: "Enter" });
    expect(followUp).not.toHaveBeenCalled();

    await input.trigger("keydown", { key: "Enter", metaKey: true });
    await flushPromises();
    expect(followUp).toHaveBeenCalledWith("run-1", "继续");
  });

  it("hides the composer while a run is active", async () => {
    const active = makeRun({ id: "run-active", status: "running" });
    const finished = makeRun({
      id: "run-old",
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper } = mountPanel({ runs: [active, finished], currentRun: active });

    expect(wrapper.find('[data-test="run-composer"]').exists()).toBe(false);
    expect(wrapper.text()).toContain("运行中，结束后可继续会话");
  });

  it("hides the composer for a run without a session", () => {
    const failed = makeRun({
      status: "failed",
      session_id: null,
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper } = mountPanel({ runs: [failed], currentRun: undefined });

    expect(wrapper.find('[data-test="run-composer"]').exists()).toBe(false);
    expect(wrapper.text()).toContain("这次运行没有产生可续接的会话");
  });

  it("hides the composer in read-only mode", () => {
    const finished = makeRun({
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const { wrapper } = mountPanel({
      runs: [finished],
      currentRun: undefined,
      readOnly: true,
    });

    expect(wrapper.find('[data-test="run-composer"]').exists()).toBe(false);
  });

  it("shows the follow-up prompt and marks follow-up runs in history", () => {
    const parent = makeRun({
      id: "run-parent",
      status: "succeeded",
      session_id: "sess-1",
      ended_at: "2026-11-29T00:01:00Z",
    });
    const follow = makeRun({
      id: "run-follow",
      status: "succeeded",
      session_id: "sess-1",
      parent_run_id: "run-parent",
      prompt: "把测试补上，再跑一遍",
      created_at: "2026-11-29T00:02:00Z",
      updated_at: "2026-11-29T00:02:00Z",
      ended_at: "2026-11-29T00:03:00Z",
    });
    const { wrapper } = mountPanel({ runs: [follow, parent], currentRun: undefined });

    expect(wrapper.get('[data-test="run-follow-up-bubble"]').text()).toContain(
      "把测试补上，再跑一遍",
    );
    expect(wrapper.get('[data-test="run-follow-up-mark"]').text()).toBe("跟进");
  });
});
