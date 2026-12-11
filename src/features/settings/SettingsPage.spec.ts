import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import SettingsPage from "./SettingsPage.vue";
import { ApiError } from "../../api/errors";
import type { Agent } from "../../api/schemas";

const TENANT = "00000000-0000-0000-0000-000000000001";

function makeAgent(overrides: Partial<Agent> = {}): Agent {
  return {
    id: "agent-1",
    tenant_id: TENANT,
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
    created_at: "2026-11-28T00:00:00Z",
    updated_at: "2026-11-28T00:00:00Z",
    ...overrides,
  };
}

const AGENT = makeAgent();

const apiMock = vi.hoisted(() => ({
  listAgents: vi.fn(),
  createAgent: vi.fn(),
  updateAgent: vi.fn(),
  deleteAgent: vi.fn(),
  probeAgent: vi.fn(),
  testAgent: vi.fn(),
  resolveApiConfig: vi.fn(),
}));

vi.mock("../../api/agents", () => ({
  listAgents: apiMock.listAgents,
  createAgent: apiMock.createAgent,
  updateAgent: apiMock.updateAgent,
  deleteAgent: apiMock.deleteAgent,
  probeAgent: apiMock.probeAgent,
  testAgent: apiMock.testAgent,
}));

vi.mock("../../api/config", () => ({
  resolveApiConfig: apiMock.resolveApiConfig,
  resetApiConfig: vi.fn(),
}));

// The sync card is mounted behind a development flag; keep its queries local
// so the visibility test never touches a real backend.
vi.mock("../../api/sync", () => ({
  getSyncSettings: vi.fn(async () => ({
    enabled: false,
    server_url: "",
    device_name: "",
    key_prefix: null,
    device_id: null,
    configured: false,
  })),
  getSyncStatus: vi.fn(async () => ({
    state: "disabled",
    enabled: false,
    lease_owner: false,
    device_id: null,
    pending_outbox: 0,
    pending_dirty: 0,
    conflicts: 0,
    cursor: 0,
    number_balance: 0,
    last_capture_at: null,
    last_error: null,
  })),
  listSyncConflicts: vi.fn(async () => ({ items: [], total: 0 })),
  updateSyncSettings: vi.fn(),
  dismissSyncConflict: vi.fn(),
  runSync: vi.fn(),
  testSync: vi.fn(),
  bootstrapSync: vi.fn(),
  restoreSync: vi.fn(),
}));

let activeWrapper: VueWrapper | undefined;

function mountPage() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0, gcTime: Infinity } },
  });
  activeWrapper = mount(SettingsPage, {
    global: {
      plugins: [createPinia(), [VueQueryPlugin, { queryClient }]],
    },
    attachTo: document.body,
  });
  return activeWrapper;
}

beforeEach(() => {
  vi.resetAllMocks();
  window.localStorage.removeItem("lighthouse.sync.dev");
  apiMock.resolveApiConfig.mockResolvedValue({
    baseUrl: "http://127.0.0.1:17820",
    token: "test-token",
    tenantId: TENANT,
  });
  apiMock.listAgents.mockResolvedValue({ items: [AGENT], total: 1 });
  apiMock.probeAgent.mockResolvedValue({
    installed: true,
    path: "/usr/local/bin/claude",
    version: "2.1.332",
    error: null,
  });
  apiMock.testAgent.mockResolvedValue({
    ok: true,
    output: "ok",
    cost_usd: 0.0021,
    duration_ms: 42,
    error: null,
  });
  apiMock.createAgent.mockImplementation(async (input: Partial<Agent>) =>
    makeAgent({ id: "agent-2", ...input }),
  );
  apiMock.updateAgent.mockImplementation(async (_id: string, input: Partial<Agent>) =>
    makeAgent({ ...AGENT, ...input }),
  );
});

afterEach(() => {
  activeWrapper?.unmount();
  activeWrapper = undefined;
  document.body.innerHTML = "";
  window.localStorage.removeItem("lighthouse.sync.dev");
});

async function settle(): Promise<void> {
  await flushPromises();
  await flushPromises();
}

describe("SettingsPage", () => {
  it("selects the first agent and shows the probe result", async () => {
    const page = mountPage();
    await settle();

    expect(apiMock.listAgents).toHaveBeenCalled();
    expect(apiMock.probeAgent).toHaveBeenCalledWith(AGENT.id);
    expect(page.text()).toContain("已安装 · 版本 2.1.332");
    expect(page.text()).toContain("/usr/local/bin/claude");
    const name = page.get('[data-test="agent-name"]').element as HTMLInputElement;
    expect(name.value).toBe("Coder");
  });

  it("marks an unavailable CLI and says the run entry is disabled", async () => {
    apiMock.probeAgent.mockResolvedValue({
      installed: false,
      path: "/usr/local/bin/claude",
      version: null,
      error: "not_found",
    });

    const page = mountPage();
    await settle();

    expect(page.text()).toContain("不可用：未找到 CLI");
    expect(page.text()).toContain("运行入口已禁用");
  });

  it("saves the form and sends the optional limits as null when empty", async () => {
    const page = mountPage();
    await settle();

    await page.get('[data-test="agent-name"]').setValue("Renamed");
    await page.get('[data-test="agent-budget"]').setValue("2.5");
    await page.get('[data-test="agent-form"]').trigger("submit");
    await flushPromises();

    expect(apiMock.updateAgent).toHaveBeenCalledWith(
      AGENT.id,
      expect.objectContaining({
        name: "Renamed",
        repo_path: "/repo",
        permission_mode: "acceptEdits",
        max_turns: null,
        timeout_secs: 1800,
        concurrency: 1,
        max_budget_usd: 2.5,
        cli_path: "/usr/local/bin/claude",
        model: null,
        enabled: true,
      }),
    );
    expect(page.text()).toContain("已保存");
  });

  it("shows the resolved absolute path after probing an empty CLI field", async () => {
    apiMock.listAgents.mockResolvedValue({
      items: [makeAgent({ cli_path: null })],
      total: 1,
    });

    const page = mountPage();
    await settle();

    const input = page.get('[data-test="agent-cli"]').element as HTMLInputElement;
    expect(input.value).toBe("/usr/local/bin/claude");
  });

  it("shows the API configuration failure instead of loading forever", async () => {
    apiMock.resolveApiConfig.mockRejectedValue(
      new Error("无法获取 API 配置：Tauri 中请通过 api_config"),
    );

    const page = mountPage();
    await settle();

    expect(page.text()).toContain("无法获取本地 API 配置");
    expect(page.text()).not.toContain("加载中…");
    expect(apiMock.listAgents).not.toHaveBeenCalled();
  });

  it("blocks a direct form submit until the first enable is confirmed", async () => {
    const page = mountPage();
    await settle();

    await page.get('[data-test="agent-new"]').trigger("click");
    await page.get('[data-test="agent-name"]').setValue("New agent");
    await page.get('[data-test="agent-repo"]').setValue("/tmp/repo");
    await page.get('[data-test="agent-enabled"]').setValue(true);
    await nextTick();

    await page.get('[data-test="agent-form"]').trigger("submit");
    await flushPromises();

    expect(apiMock.createAgent).not.toHaveBeenCalled();
    expect(page.text()).toContain("我了解风险");
  });

  it("requires the safety confirmation before the first enable", async () => {
    const page = mountPage();
    await settle();

    await page.get('[data-test="agent-new"]').trigger("click");
    await page.get('[data-test="agent-name"]').setValue("New agent");
    await page.get('[data-test="agent-repo"]').setValue("/tmp/repo");
    await page.get('[data-test="agent-enabled"]').setValue(true);
    await nextTick();

    expect(page.text()).toContain("我了解风险");
    expect(page.get('[data-test="agent-save"]').attributes("disabled")).toBeDefined();

    await page.get('[data-test="confirm-risk"]').trigger("click");
    await nextTick();
    expect(page.get('[data-test="agent-save"]').attributes("disabled")).toBeUndefined();

    await page.get('[data-test="agent-form"]').trigger("submit");
    await flushPromises();

    expect(apiMock.createAgent).toHaveBeenCalledWith(
      expect.objectContaining({
        name: "New agent",
        repo_path: "/tmp/repo",
        enabled: true,
        max_turns: null,
        max_budget_usd: null,
        cli_path: null,
      }),
    );
  });

  it("warns before the paid test call and shows the model output", async () => {
    const page = mountPage();
    await settle();

    await page.get('[data-test="agent-test"]').trigger("click");
    expect(apiMock.testAgent).not.toHaveBeenCalled();
    expect(page.text()).toContain("可能产生少量费用");

    await page.get('[data-test="confirm-test"]').trigger("click");
    await flushPromises();

    expect(apiMock.testAgent).toHaveBeenCalledWith(AGENT.id);
    expect(page.text()).toContain("连接成功");
    expect(page.text()).toContain("ok");
    expect(page.text()).toContain("$0.0021");
  });

  it("explains a 409 when deleting an agent with active runs", async () => {
    apiMock.deleteAgent.mockRejectedValue(
      new ApiError({
        status: 409,
        code: "agent_has_active_runs",
        message: "Agent still has queued or running runs",
      }),
    );

    const page = mountPage();
    await settle();

    await page.get('[data-test="agent-delete"]').trigger("click");
    await page.get('[data-test="confirm-delete"]').trigger("click");
    await flushPromises();

    expect(page.text()).toContain("该智能体仍有排队或运行中的任务，无法删除。");
  });

  it("shows server-side field errors next to the form", async () => {
    apiMock.updateAgent.mockRejectedValue(
      new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { repo_path: "not_a_git_repo" },
      }),
    );

    const page = mountPage();
    await settle();

    await page.get('[data-test="agent-form"]').trigger("submit");
    await flushPromises();

    expect(page.text()).toContain("不是 git 仓库");
  });

  it("keeps the sync preview hidden unless the development flag is set", async () => {
    const page = mountPage();
    await settle();

    expect(page.find('[data-test="sync-settings"]').exists()).toBe(false);
  });

  it("mounts the sync preview when the development flag is set", async () => {
    window.localStorage.setItem("lighthouse.sync.dev", "1");

    const page = mountPage();
    await settle();

    expect(page.find('[data-test="sync-settings"]').exists()).toBe(true);
  });
});
