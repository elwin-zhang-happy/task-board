// Local sync queries and actions for the settings card.
//
// Every call goes through the local backend; the sync hub is only reached by
// the backend worker. The status query polls so the settings card follows
// worker state without an extra event stream.

import { computed, ref } from "vue";
import { useQuery, useQueryClient } from "@tanstack/vue-query";

import { resolveApiConfig } from "../../api/config";
import { errorMessage } from "../../api/errors";
import { keys } from "../../api/keys";
import {
  bootstrapSync as bootstrapSyncApi,
  deleteSyncSettings as deleteSyncSettingsApi,
  dismissSyncConflict as dismissSyncConflictApi,
  getSyncSettings,
  getSyncStatus,
  listSyncConflicts,
  restoreSync as restoreSyncApi,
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
    refetchInterval: 3_000,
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
  const bootstrapping = ref(false);
  const restoring = ref(false);
  const clearing = ref(false);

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

  async function bootstrapNow(): Promise<SyncRunResult> {
    bootstrapping.value = true;
    try {
      const result = await bootstrapSyncApi();
      await refresh();
      return result;
    } finally {
      bootstrapping.value = false;
    }
  }

  async function restoreNow(): Promise<SyncRunResult> {
    restoring.value = true;
    try {
      const result = await restoreSyncApi();
      await refresh();
      return result;
    } finally {
      restoring.value = false;
    }
  }

  async function clearConfig(force: boolean): Promise<SyncSettings> {
    clearing.value = true;
    try {
      const cleared = await deleteSyncSettingsApi(force);
      await refresh();
      return cleared;
    } finally {
      clearing.value = false;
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
    bootstrapping,
    restoring,
    clearing,
    save,
    testConnection,
    runNow,
    bootstrapNow,
    restoreNow,
    clearConfig,
    dismissConflict,
  };
}
