import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";

import type { RunEvent } from "../../api/schemas";
import RunTimeline from "./RunTimeline.vue";
import { MAX_RUN_EVENTS } from "./runStore";

function event(seq: number, kind: string, payload: unknown): RunEvent {
  return {
    run_id: "run-1",
    seq,
    kind,
    payload,
    created_at: "2026-11-29T00:00:00Z",
  };
}

describe("RunTimeline", () => {
  it("renders assistant text, tool calls, tool results, and stderr", () => {
    const wrapper = mount(RunTimeline, {
      props: {
        events: [
          event(1, "init", { session_id: "sess-1", model: "sonnet" }),
          event(2, "assistant", {
            message: {
              content: [
                { type: "text", text: "正在修改文件" },
                { type: "tool_use", name: "Bash", input: { command: "npm test" } },
              ],
            },
          }),
          event(3, "tool_result", { content: "tests passed" }),
          event(4, "stderr", { line: "warning: deprecated flag" }),
          event(5, "result", { is_error: false, result: "done" }),
        ],
      },
    });

    const text = wrapper.text();
    expect(text).toContain("会话 sess-1");
    expect(text).toContain("正在修改文件");
    expect(text).toContain("Bash: npm test");
    expect(text).toContain("tests passed");
    expect(text).toContain("warning: deprecated flag");
    expect(text).toContain("done");
  });

  it("truncates memory to the newest 2000 events", () => {
    const events = Array.from({ length: MAX_RUN_EVENTS + 500 }, (_, index) =>
      event(index + 1, "result", { is_error: false, result: `result ${index + 1}` }),
    );

    const wrapper = mount(RunTimeline, { props: { events } });

    const timeline = wrapper.find('[data-test="run-timeline"]');
    expect(timeline.attributes("data-total")).toBe(String(MAX_RUN_EVENTS));
    expect(wrapper.text()).toContain("仅显示最近 2000 条");
  });

  it("only mounts the visible window of a large log", () => {
    const events = Array.from({ length: 1000 }, (_, index) =>
      event(index + 1, "assistant", { text: `line ${index + 1}` }),
    );

    const wrapper = mount(RunTimeline, { props: { events } });

    const rows = wrapper.findAll(".row");
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.length).toBeLessThan(40);
    expect(wrapper.find('[data-test="run-timeline"]').attributes("data-total")).toBe("1000");
  });

  it("shows an empty state while waiting for output", () => {
    const wrapper = mount(RunTimeline, { props: { events: [] } });
    expect(wrapper.text()).toContain("等待运行日志");
  });
});
