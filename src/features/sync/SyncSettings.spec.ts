import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import SyncSettings from "./SyncSettings.vue";
import { isSyncUiEnabled } from "./useSync";
import { ApiError } from "../../api/errors";
import type { SyncConflict, SyncSettings as SyncSettingsPayload, SyncStatus } from "../../api/schemas";

const TENANT = "00000000-0000-0000-0000-000000000001";
const DEVICE = "01932f7c-0000-7000-8000-000000000001";

const SETTINGS: SyncSettingsPayload = {
  enabled: true,
  server_url: "https://sync.example.com",
  device_name: "Desk",
  key_prefix: "lstb_01932f",
  device_id: DEVICE,
  configured: true,
};

const STATUS: SyncStatus = {
  state: "idle",
  enabled: true,
  lease_owner: true,
  device_id: DEVICE,
  pending_outbox: 3,
  pending_dirty: 0,
  conflicts: 1,
  cursor: 0,
  number_balance: 100,
  last_capture_at: "2026-12-11T00:00:00Z",
  last_error: null,
};

const CONFLICT: SyncConflict = {
  id: "conflict-1",
  entity_type: "issue",
  entity_id: "issue-1",
  field: "title",
  local_value: "\"local\"",
  remote_value: "\"remote\"",
  winner: "remote",
  remote_device: DEVICE,
  detected_at: "2026-12-11T00:00:00Z",
};

const apiMock = vi.hoisted(() => ({
  getSyncSettings: vi.fn(),
  updateSyncSettings: vi.fn(),
  getSyncStatus: vi.fn(),
  listSyncConflicts: vi.fn(),
  dismissSyncConflict: vi.fn(),
  runSync: vi.fn(),
  testSync: vi.fn(),
  bootstrapSync: vi.fn(),
  restoreSync: vi.fn(),
  resolveApiConfig: vi.fn(),
}));

vi.mock("../../api/sync", () => ({
  getSyncSettings: apiMock.getSyncSettings,
  updateSyncSettings: apiMock.updateSyncSettings,
  getSyncStatus: apiMock.getSyncStatus,
  listSyncConflicts: apiMock.listSyncConflicts,
  dismissSyncConflict: apiMock.dismissSyncConflict,
  runSync: apiMock.runSync,
  testSync: apiMock.testSync,
  bootstrapSync: apiMock.bootstrapSync,
  restoreSync: apiMock.restoreSync,
}));

vi.mock("../../api/config", () => ({
  resolveApiConfig: apiMock.resolveApiConfig,
  resetApiConfig: vi.fn(),
}));

let activeWrapper: VueWrapper | undefined;

function mountSettings() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0, gcTime: Infinity } },
  });
  activeWrapper = mount(SyncSettings, {
    global: {
      plugins: [createPinia(), [VueQueryPlugin, { queryClient }]],
    },
    attachTo: document.body,
  });
  return activeWrapper;
}

async function settle(): Promise<void> {
  await flushPromises();
  await flushPromises();
}

beforeEach(() => {
  vi.resetAllMocks();
  apiMock.resolveApiConfig.mockResolvedValue({
    baseUrl: "http://127.0.0.1:17820",
    token: "test-token",
    tenantId: TENANT,
  });
  apiMock.getSyncSettings.mockResolvedValue({ ...SETTINGS });
  apiMock.getSyncStatus.mockResolvedValue({ ...STATUS });
  apiMock.listSyncConflicts.mockResolvedValue({
    items: [{ ...CONFLICT }],
    total: 1,
  });
  apiMock.updateSyncSettings.mockResolvedValue({ ...SETTINGS });
  apiMock.dismissSyncConflict.mockResolvedValue({ dismissed: true });
  apiMock.runSync.mockResolvedValue({
    status: "captured",
    captured: 2,
    message: null,
  });
});

afterEach(() => {
  activeWrapper?.unmount();
  activeWrapper = undefined;
  document.body.innerHTML = "";
  window.localStorage.removeItem("lighthouse.sync.dev");
});

describe("SyncSettings", () => {
  it("shows the masked key, status, and conflicts", async () => {
    const page = mountSettings();
    await settle();

    expect(apiMock.getSyncSettings).toHaveBeenCalled();
    expect(page.text()).toContain("本地捕获中");
    expect(page.text()).toContain("已保存密钥：lstb_01932f…");
    expect(page.text()).toContain("最近冲突");
    const key = page.get('[data-test="sync-key"]').element as HTMLInputElement;
    expect(key.value).toBe("");
    expect(key.placeholder).toContain("lstb_01932f");
    expect(page.get('[data-test="sync-status"]').text()).toContain("待推送");
  });

  it("omits the key when the field is left empty", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-form"]').trigger("submit");
    await settle();

    expect(apiMock.updateSyncSettings).toHaveBeenCalledTimes(1);
    const payload = apiMock.updateSyncSettings.mock.calls[0][0];
    expect(payload).not.toHaveProperty("key");
    expect(payload.server_url).toBe("https://sync.example.com");
    expect(page.text()).toContain("已保存");
  });

  it("sends a new key and clears the field after saving", async () => {
    const page = mountSettings();
    await settle();

    const key = page.get('[data-test="sync-key"]');
    await key.setValue("lstb_new_secret");
    await page.get('[data-test="sync-form"]').trigger("submit");
    await settle();

    expect(apiMock.updateSyncSettings).toHaveBeenCalledWith(
      expect.objectContaining({ key: "lstb_new_secret" }),
    );
    expect((key.element as HTMLInputElement).value).toBe("");
  });

  it("surfaces the key_required validation error", async () => {
    apiMock.updateSyncSettings.mockRejectedValue(
      new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { server_url: "key_required" },
      }),
    );
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-url"]').setValue("https://other.example.com");
    await page.get('[data-test="sync-form"]').trigger("submit");
    await settle();

    expect(page.text()).toContain("修改服务器地址需要重新输入密钥");
  });

  it("captures local changes with the run button", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-run"]').trigger("click");
    await settle();

    expect(apiMock.runSync).toHaveBeenCalledTimes(1);
    expect(page.text()).toContain("已捕获 2 条变更");
  });

  it("dismisses a conflict", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-conflict"] .dismiss').trigger("click");
    await settle();

    expect(apiMock.dismissSyncConflict).toHaveBeenCalledWith("conflict-1");
    expect(page.text()).toContain("已忽略该冲突");
  });

  it("reports that connection testing arrives in M5", async () => {
    apiMock.testSync.mockRejectedValue(
      new ApiError({
        status: 501,
        code: "not_wired",
        message: "sync transport is not wired until M5",
      }),
    );
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-test"]').trigger("click");
    await settle();

    expect(page.text()).toContain("M5 接入");
  });

  it("is hidden unless the development flag is set", () => {
    window.localStorage.removeItem("lighthouse.sync.dev");
    expect(isSyncUiEnabled()).toBe(false);
    window.localStorage.setItem("lighthouse.sync.dev", "1");
    expect(isSyncUiEnabled()).toBe(true);
  });
});
