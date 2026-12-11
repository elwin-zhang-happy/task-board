// Local sync queries and actions for the settings card.
//
// M4 only exposes local capture: no query in this module performs network I/O
// against the sync hub. The status query polls the local backend.

import { computed, ref } from "vue";
import { useQuery, useQueryClient } from "@tanstack/vue-query";

import { resolveApiConfig } from "../../api/config";
import { errorMessage } from "../../api/errors";
import { keys } from "../../api/keys";
import {
  dismissSyncConflict as dismissSyncConflictApi,
  getSyncSettings,
  getSyncStatus,
  listSyncConflicts,
  runSync as runSyncApi,
  testSync as testSyncApi,
  updateSyncSettings as updateSyncSettingsApi,
  type TestSyncInput,
  type UpdateSyncSettingsInput,
} from "../../api/sync";
import type {
  SyncConflict,
  SyncRunResult,
  SyncSettings,
  SyncStatus,
} from "../../api/schemas";

/**
 * `localStorage` flag that reveals the sync card during M4.
 *
 * The card stays hidden for everyone else until M5 completes the network
 * loop; set `localStorage.setItem("lighthouse.sync.dev", "1")` to develop it.
 */
const SYNC_UI_FLAG = "lighthouse.sync.dev";

/** Whether the development-only sync card should render. */
export function isSyncUiEnabled(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  try {
    return window.localStorage.getItem(SYNC_UI_FLAG) === "1";
  } catch {
    return false;
  }
}

/** Loads sync settings/status/conflicts and exposes write actions. */
export function useSync() {
  const queryClient = useQueryClient();

  const configQuery = useQuery({
    queryKey: ["api-config"],
    queryFn: resolveApiConfig,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  });

  const tenantId = computed(() => configQuery.data.value?.tenantId ?? "");
  const configReady = computed(() => configQuery.isSuccess.value);

  const settingsQuery = useQuery({
    queryKey: computed(() => keys.syncSettings(tenantId.value)),
    queryFn: ({ signal }) => getSyncSettings({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
  });

  const statusQuery = useQuery({
    queryKey: computed(() => keys.syncStatus(tenantId.value)),
    queryFn: ({ signal }) => getSyncStatus({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
    refetchInterval: 5_000,
  });

  const conflictsQuery = useQuery({
    queryKey: computed(() => keys.syncConflicts(tenantId.value)),
    queryFn: ({ signal }) => listSyncConflicts({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
  });

  const settings = computed<SyncSettings | null>(
    () => settingsQuery.data.value ?? null,
  );
  const status = computed<SyncStatus | null>(
    () => statusQuery.data.value ?? null,
  );
  const conflicts = computed<SyncConflict[]>(
    () => conflictsQuery.data.value?.items ?? [],
  );
  const isPending = computed(
    () =>
      configQuery.isPending.value ||
      (configReady.value && settingsQuery.isPending.value),
  );
  const banner = computed(() => {
    if (configQuery.isError.value) {
      return `无法获取本地 API 配置：${errorMessage(configQuery.error.value)}`;
    }
    if (settingsQuery.isError.value) {
      return `无法加载同步设置：${errorMessage(settingsQuery.error.value)}`;
    }
    if (statusQuery.isError.value) {
      return `无法加载同步状态：${errorMessage(statusQuery.error.value)}`;
    }
    return "";
  });

  const saving = ref(false);
  const running = ref(false);

  /** Refreshes every sync query after a write. */
  function refresh(): Promise<void> {
    return Promise.all([
      queryClient.invalidateQueries({
        queryKey: keys.syncSettings(tenantId.value),
      }),
      queryClient.invalidateQueries({
        queryKey: keys.syncStatus(tenantId.value),
      }),
      queryClient.invalidateQueries({
        queryKey: keys.syncConflicts(tenantId.value),
      }),
    ]).then(() => undefined);
  }

  async function save(input: UpdateSyncSettingsInput): Promise<SyncSettings> {
    saving.value = true;
    try {
      const saved = await updateSyncSettingsApi(input);
      await refresh();
      return saved;
    } finally {
      saving.value = false;
    }
  }

  /** Calls `POST /api/sync/test`; M4 returns `not_wired`. */
  function testConnection(input: TestSyncInput): Promise<SyncRunResult> {
    return testSyncApi(input);
  }

  async function runNow(): Promise<SyncRunResult> {
    running.value = true;
    try {
      const result = await runSyncApi();
      await refresh();
      return result;
    } finally {
      running.value = false;
    }
  }

  async function dismissConflict(id: string): Promise<void> {
    await dismissSyncConflictApi(id);
    await refresh();
  }

  return {
    settings,
    status,
    conflicts,
    isPending,
    banner,
    saving,
    running,
    save,
    testConnection,
    runNow,
    dismissConflict,
  };
}
