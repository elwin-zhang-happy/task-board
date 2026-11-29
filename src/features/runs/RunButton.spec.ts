import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";

import type { Agent } from "../../api/schemas";
import RunButton from "./RunButton.vue";

function makeAgent(id: string, name: string, enabled = true): Agent {
  return {
    id,
    tenant_id: "00000000-0000-0000-0000-000000000001",
    name,
    runtime: "claude-code",
    model: null,
    repo_path: "/repo",
    permission_mode: "acceptEdits",
    max_turns: null,
    timeout_secs: 1800,
    concurrency: 1,
    max_budget_usd: null,
    cli_path: "/usr/local/bin/claude",
    enabled,
    created_at: "2026-11-29T00:00:00Z",
    updated_at: "2026-11-29T00:00:00Z",
  };
}

const ISSUE = { id: "issue-1", number: 7, title: "Fix login" };

function mountButton(agents: Agent[], disabled = false) {
  return mount(RunButton, {
    props: { issue: ISSUE, agents, disabled },
    global: { stubs: { teleport: true } },
  });
}

describe("RunButton", () => {
  it("confirms the selected agent before starting", async () => {
    const wrapper = mountButton([makeAgent("a1", "Coder"), makeAgent("a2", "Reviewer")]);

    await wrapper.get('[data-test="run-open"]').trigger("click");
    expect(wrapper.find('[data-test="run-dialog"]').exists()).toBe(true);
    await wrapper.get('[data-test="run-agent"]').setValue("a2");
    await wrapper.get('[data-test="run-confirm"]').trigger("click");

    expect(wrapper.emitted("start")).toEqual([["a2"]]);
    expect(wrapper.find('[data-test="run-dialog"]').exists()).toBe(false);
  });

  it("guides to settings when no agent is enabled", async () => {
    const wrapper = mountButton([makeAgent("a1", "Disabled", false)]);

    await wrapper.get('[data-test="run-open"]').trigger("click");
    expect(wrapper.text()).toContain("还没有可用的智能体");
    await wrapper.get('[data-test="run-settings"]').trigger("click");

    expect(wrapper.emitted("openSettings")).toHaveLength(1);
  });

  it("disables the trigger when the CLI is not available", async () => {
    const wrapper = mountButton([{ ...makeAgent("a1", "Coder"), cli_available: false }]);

    await wrapper.get('[data-test="run-open"]').trigger("click");
    expect(wrapper.text()).toContain("还没有可用的智能体");
    expect(wrapper.find('[data-test="run-confirm"]').exists()).toBe(false);
  });

  it("does not open while disabled", async () => {
    const wrapper = mountButton([makeAgent("a1", "Coder")], true);

    await wrapper.get('[data-test="run-open"]').trigger("click");
    expect(wrapper.find('[data-test="run-dialog"]').exists()).toBe(false);
  });
});
