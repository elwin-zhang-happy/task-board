import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import SyncSettings from "./SyncSettings.vue";
import { ApiError } from "../../api/errors";
import type {
  SyncConflict,
  SyncSettings as SyncSettingsPayload,
  SyncStatus,
} from "../../api/schemas";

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
  sse_connected: true,
  device_id: DEVICE,
  pending_outbox: 3,
  pending_dirty: 0,
  conflicts: 1,
  cursor: 0,
  number_balance: 100,
  last_capture_at: "2026-12-11T00:00:00Z",
  last_sync_at: "2026-12-11T00:00:05Z",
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
  deleteSyncSettings: vi.fn(),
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
  deleteSyncSettings: apiMock.deleteSyncSettings,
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
  apiMock.deleteSyncSettings.mockResolvedValue({
    enabled: false,
    server_url: "",
    device_name: "",
    key_prefix: null,
    device_id: null,
    configured: false,
  });
  apiMock.dismissSyncConflict.mockResolvedValue({ dismissed: true });
  apiMock.runSync.mockResolvedValue({
    status: "idle",
    captured: 2,
    pushed: 1,
    pulled: 3,
    applied: 2,
    message: null,
  });
  apiMock.testSync.mockResolvedValue({
    status: "ok",
    captured: 0,
    pushed: 0,
    pulled: 0,
    applied: 0,
    message: "Board · Desk · protocol 1 · cursor 7",
  });
});

afterEach(() => {
  activeWrapper?.unmount();
  activeWrapper = undefined;
  document.body.innerHTML = "";
});

describe("SyncSettings", () => {
  it("shows the masked key, state, counters, and conflicts", async () => {
    const page = mountSettings();
    await settle();

    expect(apiMock.getSyncSettings).toHaveBeenCalled();
    expect(page.get('[data-test="sync-state-badge"]').text()).toBe("已同步");
    expect(page.get('[data-test="sync-key-mask"]').text()).toContain(
      "已保存密钥：lstb_01932f…",
    );
    const key = page.get('[data-test="sync-key"]').element as HTMLInputElement;
    expect(key.value).toBe("");
    expect(key.placeholder).toContain("lstb_01932f");
    const status = page.get('[data-test="sync-status"]').text();
    expect(status).toContain("待推送");
    expect(status).toContain("3");
    expect(status).toContain("SSE 已连接");
    expect(status).toContain("2026-12-11T00:00:05Z");
    expect(page.get('[data-test="sync-conflicts"]').text()).toContain("最近冲突");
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

  it("confirms before discarding a non-empty outbox on a server switch", async () => {
    apiMock.updateSyncSettings
      .mockRejectedValueOnce(
        new ApiError({
          status: 409,
          code: "sync_outbox_not_empty",
          message: "outbox",
          fields: {},
        }),
      )
      .mockResolvedValueOnce({ ...SETTINGS, server_url: "https://other.example.com" });
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-url"]').setValue("https://other.example.com");
    await page.get('[data-test="sync-form"]').trigger("submit");
    await settle();

    expect(page.get('[data-test="sync-confirm"]').text()).toContain(
      "3 条尚未推送",
    );
    await page.get('[data-test="sync-confirm-yes"]').trigger("click");
    await settle();

    expect(apiMock.updateSyncSettings).toHaveBeenCalledTimes(2);
    expect(apiMock.updateSyncSettings.mock.calls[1][0]).toMatchObject({
      force: true,
      server_url: "https://other.example.com",
    });
    expect(page.text()).toContain("已切换服务器配置");
  });

  it("guides a seed device through bootstrap with confirmation", async () => {
    apiMock.getSyncStatus.mockResolvedValue({
      ...STATUS,
      state: "needs_bootstrap",
      lease_owner: true,
    });
    apiMock.bootstrapSync.mockResolvedValue({
      status: "bootstrapped",
      captured: 0,
      pushed: 0,
      pulled: 0,
      applied: 12,
      message: "上传 12 个实体；服务器游标 12",
    });
    const page = mountSettings();
    await settle();

    expect(page.get('[data-test="sync-guide"]').text()).toContain("服务器工作区为空");
    await page.get('[data-test="sync-bootstrap"]').trigger("click");
    expect(page.find('[data-test="sync-confirm"]').exists()).toBe(true);
    await page.get('[data-test="sync-confirm-yes"]').trigger("click");
    await settle();

    expect(apiMock.bootstrapSync).toHaveBeenCalledTimes(1);
    expect(page.text()).toContain("上传 12 个实体");
  });

  it("guides an empty device through restore with confirmation", async () => {
    apiMock.getSyncStatus.mockResolvedValue({
      ...STATUS,
      state: "needs_restore",
    });
    apiMock.restoreSync.mockResolvedValue({
      status: "restored",
      captured: 0,
      pushed: 0,
      pulled: 0,
      applied: 20,
      message: "恢复 20 个实体",
    });
    const page = mountSettings();
    await settle();

    expect(page.get('[data-test="sync-guide"]').text()).toContain("从服务器下载快照");
    await page.get('[data-test="sync-restore"]').trigger("click");
    await page.get('[data-test="sync-confirm-yes"]').trigger("click");
    await settle();

    expect(apiMock.restoreSync).toHaveBeenCalledTimes(1);
    expect(page.text()).toContain("恢复 20 个实体");
  });

  it("shows the key rotation hint when the device was revoked", async () => {
    apiMock.getSyncStatus.mockResolvedValue({
      ...STATUS,
      state: "auth_failed",
      last_error: "sync server revoked this device",
    });
    const page = mountSettings();
    await settle();

    expect(page.get('[data-test="sync-state-badge"]').text()).toBe("密钥被吊销");
    expect(page.text()).toContain("sync-server key rotate");
  });

  it("clears the configuration only after confirmation", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-clear"]').trigger("click");
    expect(page.get('[data-test="sync-confirm"]').text()).toContain("3 条");
    await page.get('[data-test="sync-confirm-yes"]').trigger("click");
    await settle();

    expect(apiMock.deleteSyncSettings).toHaveBeenCalledWith(true);
    expect(page.text()).toContain("已断开并清除同步配置");
  });

  it("keeps the local data untouched when the clear confirmation is cancelled", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-clear"]').trigger("click");
    await page.get('[data-test="sync-confirm-no"]').trigger("click");
    await settle();

    expect(apiMock.deleteSyncSettings).not.toHaveBeenCalled();
  });

  it("runs a round and reports captured, pushed, and pulled counts", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-run"]').trigger("click");
    await settle();

    expect(apiMock.runSync).toHaveBeenCalledTimes(1);
    expect(page.text()).toContain("捕获 2 · 推送 1 · 拉取 3 · 应用 2");
  });

  it("shows the workspace name from a successful connection test", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-test"]').trigger("click");
    await settle();

    expect(page.get('[data-test="sync-test-message"]').text()).toContain(
      "Board · Desk · protocol 1",
    );
  });

  it("dismisses a conflict from the list", async () => {
    const page = mountSettings();
    await settle();

    await page.get('[data-test="sync-conflict"] [data-test="sync-conflict-dismiss"]').trigger(
      "click",
    );
    await settle();

    expect(apiMock.dismissSyncConflict).toHaveBeenCalledWith("conflict-1");
    expect(page.text()).toContain("已忽略该冲突");
  });

  it("shows an empty state when there are no conflicts", async () => {
    apiMock.listSyncConflicts.mockResolvedValue({ items: [], total: 0 });
    const page = mountSettings();
    await settle();

    expect(page.get('[data-test="sync-conflicts-empty"]').text()).toContain(
      "没有冲突",
    );
  });
});
