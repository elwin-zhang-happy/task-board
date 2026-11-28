// Board queries, cache reconciliation, and write actions.
//
// Server state lives only in Vue Query; the reactive values exported here are
// views over those queries plus UI-store flags. `BoardPage` handles markup and
// styles, so this file can be reused by later views (M2-01 detail panel).

import { computed, ref, watch } from "vue";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/vue-query";

import { resolveApiConfig, resetApiConfig } from "../../api/config";
import { errorMessage, isApiError } from "../../api/errors";
import {
  BOARD_FILTERS,
  archiveIssue,
  createIssue,
  listIssues,
  moveIssue,
  updateIssue,
  type IssueFilters,
} from "../../api/issues";
import { keys } from "../../api/keys";
import {
  createLabel as createLabelApi,
  deleteLabel as deleteLabelApi,
  listLabels,
  updateLabel as updateLabelApi,
  type CreateLabelInput,
  type UpdateLabelInput,
} from "../../api/labels";
import { getHealth, getMeta } from "../../api/meta";
import { newRequestId } from "../../api/requestId";
import type { Issue, Label, StatusDefinition } from "../../api/schemas";
import { useUiStore } from "../../stores/ui";
import type { DraftPatch as IssueDraftPatch } from "../issue/useIssueDraft";
import { buildColumns, sortByPosition } from "./boardGroups";
import {
  issueFromList,
  mirrorIssues,
  patchCachedIssue as patchCacheIssue,
  removeFromCache as removeCacheIssue,
  replacePlaceholder as replaceCachePlaceholder,
  type IssueListCache,
} from "./issueCache";
import {
  applyDrop,
  applyMoveResponse,
  isDraggableIssue,
  resolveDrop,
  rollbackPlacement as rollbackPlacementInList,
  type BoardDrop,
  type DropSlot,
} from "./boardDrops";

/** Status used by the toolbar's "新建任务" button (`FR-04`). */
export const TOP_CREATE_STATUS = "todo";

/** How often the health probe re-runs so the banner appears without a reload. */
const HEALTH_POLL_MS = 15_000;

/** Fallback priority list used when meta is unavailable. */
const FALLBACK_PRIORITIES = ["urgent", "high", "medium", "low", "none"] as const;

/** Fields the card's inline editor can change; `status` goes through move. */
export interface IssuePatch {
  title: string;
  priority: string;
  due_date: string | null;
}

/** Banner shown above the board when a query fails. */
export interface BoardBanner {
  title: string;
  detail: string;
}

export function useBoard(filters: IssueFilters = BOARD_FILTERS) {
  const queryClient = useQueryClient();
  const ui = useUiStore();

  const creating = ref(false);
  const savingIssueId = ref<string | null>(null);
  const archiving = ref(false);
  const retrying = ref(false);
  const createErrors = ref<Record<string, string>>({});
  const editErrors = ref<Record<string, string>>({});
  /**
   * Tail of each issue's move chain.
   *
   * Move requests for the same issue run one after another so two quick drags
   * cannot race: the second request's anchors are resolved against the cache
   * the first one already updated. Different issues move in parallel.
   */
  const moveChains = new Map<string, Promise<void>>();

  // `api_config` is the only IPC call; everything else is HTTP through apiFetch.
  const configQuery = useQuery({
    queryKey: ["api-config"],
    queryFn: resolveApiConfig,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  });

  const tenantId = computed(() => configQuery.data.value?.tenantId ?? "");
  const configReady = computed(() => configQuery.isSuccess.value);

  // The health probe is unauthenticated, so it keeps answering while the token
  // is rejected or the database is down; that is what makes the banner honest.
  const healthQuery = useQuery({
    queryKey: ["health"],
    queryFn: ({ signal }) => getHealth({ signal }),
    enabled: configReady,
    retry: 0,
    staleTime: HEALTH_POLL_MS,
    refetchInterval: HEALTH_POLL_MS,
  });

  const metaQuery = useQuery({
    queryKey: computed(() => keys.meta(tenantId.value)),
    queryFn: ({ signal }) => getMeta({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
    staleTime: 5 * 60_000,
  });

  const issuesQuery = useQuery({
    queryKey: computed(() => keys.issues(tenantId.value, filters)),
    queryFn: ({ signal }) => listIssues(filters, { signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
  });

  // Labels change rarely; the picker can be opened many times without a refetch.
  const labelsQuery = useQuery({
    queryKey: computed(() => keys.labels(tenantId.value)),
    queryFn: ({ signal }) => listLabels({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
    staleTime: 5 * 60_000,
  });

  const tenantName = computed(() => metaQuery.data.value?.tenant.name ?? "");
  const statuses = computed<StatusDefinition[]>(() => metaQuery.data.value?.statuses ?? []);
  const priorities = computed(() =>
    metaQuery.data.value?.priorities?.length
      ? metaQuery.data.value.priorities
      : [...FALLBACK_PRIORITIES],
  );
  const issues = computed(() => issuesQuery.data.value?.items ?? []);
  const labels = computed<Label[]>(() => labelsQuery.data.value?.items ?? []);
  const allColumns = computed(() => buildColumns(statuses.value, issues.value));
  /**
   * Columns actually rendered.
   *
   * `FR-12` (column hiding) lands in M3-02; the store field exists now so the
   * filter has a home. A column the metadata did not describe has no entry to
   * hide by, so it always renders.
   */
  const columns = computed(() => {
    const hidden = new Set(ui.hiddenColumns);
    return allColumns.value.filter((column) => !hidden.has(column.key));
  });
  const total = computed(() => issuesQuery.data.value?.total ?? 0);
  /** Direct handle on the cached list, used by the detail panel. */
  const listCache = computed(() => issuesQuery.data.value as IssueListCache | undefined);
  /** The open issue, derived from the list cache. */
  const openIssueFromCache = issueFromList(listCache, () => ui.openIssueId);
  /**
   * Copy of the issue being archived while the request runs.
   *
   * The optimistic archive removes the card from the list immediately, but the
   * detail panel reads from that list. Holding the object here keeps the panel
   * mounted and its draft intact until the server answers; a confirmed archive
   * ends with the panel closing anyway.
   */
  const archivedSnapshot = ref<Issue | null>(null);

  const isPending = computed(
    () =>
      configQuery.isPending.value || issuesQuery.isPending.value || metaQuery.isPending.value,
  );

  /**
   * The guidance card is for a genuinely empty board. It must not double as an
   * error state: when loading failed the banner explains it, and the columns
   * render whatever is cached.
   */
  const showEmptyState = computed(
    () => !isPending.value && issues.value.length === 0 && !issuesQuery.isError.value,
  );
  const hasCachedIssues = computed(() => issues.value.length > 0);

  const banner = computed<BoardBanner | null>(() => {
    const failure =
      configQuery.error.value ??
      healthQuery.error.value ??
      metaQuery.error.value ??
      issuesQuery.error.value;
    if (!failure) {
      return null;
    }

    // A rejected token is not a "backend down" condition: the health probe
    // answers fine and only authenticated requests fail. Say so plainly.
    if (isApiError(failure) && failure.status === 401) {
      return {
        title: "API 凭证被拒绝",
        detail: "本地 API 拒绝了当前 token；重新获取配置后重试。",
      };
    }

    const suffix = hasCachedIssues.value ? "；已加载的任务保持只读。" : "";
    if (configQuery.error.value) {
      return { title: "无法获取本地 API 配置", detail: errorMessage(configQuery.error.value) };
    }
    if (healthQuery.error.value) {
      return {
        title: "本地 API 不可用",
        detail: `${errorMessage(healthQuery.error.value)}${suffix}`,
      };
    }
    return { title: "加载数据失败", detail: `${errorMessage(failure)}${suffix}` };
  });

  /**
   * Blocks write actions whenever any board query is failing, so the UI never
   * offers a write that the unavailable backend cannot accept (`FR-08`).
   */
  const readOnly = computed(
    () => issuesQuery.isError.value || metaQuery.isError.value || healthQuery.isError.value,
  );

  /** Last operation failure, shown in its own banner so it is dismissible. */
  const actionError = computed(() => ui.actionError);

  /** Whether the list is refetching; drives the footer's "同步中…" hint. */
  const isRefetching = computed(() => issuesQuery.isFetching.value);

  // A recovered list means the backend is answering again.
  watch(issuesQuery.isSuccess, (success) => {
    if (success) {
      ui.clearActionError();
    }
  });

  async function retryAll(): Promise<void> {
    if (retrying.value) {
      return;
    }
    retrying.value = true;
    ui.clearActionError();
    ui.stopCreate();
    ui.stopEdit();
    ui.cancelArchive();

    try {
      if (configQuery.isError.value) {
        resetApiConfig();
        await configQuery.refetch();
      }
      if (configQuery.isSuccess.value) {
        await Promise.all([healthQuery.refetch(), metaQuery.refetch(), issuesQuery.refetch()]);
      }
    } finally {
      retrying.value = false;
    }
  }

  function openColumnCreator(columnKey: string): void {
    if (readOnly.value) {
      ui.setActionError("本地 API 不可用，暂时无法新建任务。");
      return;
    }
    createErrors.value = {};
    ui.startCreate(columnKey);
  }

  function openTopCreator(): void {
    // The toolbar button opens the `todo` column's creator per FR-04.
    openColumnCreator(TOP_CREATE_STATUS);
  }

  function startEdit(issue: Issue): void {
    if (readOnly.value) {
      ui.setActionError("本地 API 不可用，暂时无法编辑任务。");
      return;
    }
    editErrors.value = {};
    ui.startEdit(issue.id);
  }

  async function submitCreate(columnKey: string, title: string): Promise<void> {
    if (creating.value) {
      return;
    }

    creating.value = true;
    createErrors.value = {};
    const queryKey = keys.issues(tenantId.value, filters);
    const placeholder = buildPlaceholder(queryClient, tenantId.value, filters, columnKey, title);

    queryClient.setQueryData(queryKey, (previous: IssueListCache | undefined) => {
      if (!previous) {
        return previous;
      }
      return {
        ...previous,
        items: sortByPosition([...previous.items, placeholder]),
        total: previous.total + 1,
      };
    });

    try {
      const created = await createIssue({ title, status: columnKey });
      replaceCachePlaceholder(queryClient, tenantId.value, queryKey, placeholder.id, created);
      ui.stopCreate();
      void reconcile();
    } catch (error) {
      removeCacheIssue(queryClient, tenantId.value, queryKey, placeholder.id);
      if (isApiError(error) && error.status === 422) {
        // Keep the creator open with the user's text and the field error.
        createErrors.value = error.fields;
      } else {
        ui.stopCreate();
        ui.setActionError(`新建任务失败：${errorMessage(error)}`);
      }
    } finally {
      creating.value = false;
    }
  }

  async function submitEdit(issue: Issue, patch: IssuePatch): Promise<void> {
    if (savingIssueId.value !== null) {
      return;
    }

    savingIssueId.value = issue.id;
    editErrors.value = {};
    const queryKey = keys.issues(tenantId.value, filters);
    // Snapshot before the optimistic write so a failure restores it exactly.
    const previousList = queryClient.getQueryData<IssueListCache>(queryKey);

    patchCacheIssue(queryClient, tenantId.value, queryKey, {
      ...issue,
      title: patch.title,
      priority: patch.priority,
      due_date: patch.due_date,
    });

    try {
      const saved = await updateIssue(issue.id, {
        title: patch.title,
        priority: patch.priority,
        due_date: patch.due_date,
        expected_revision: issue.revision,
      });
      patchCacheIssue(queryClient, tenantId.value, queryKey, saved);
      ui.stopEdit();
      void reconcile();
    } catch (error) {
      if (previousList) {
        queryClient.setQueryData(queryKey, previousList);
      }
      if (isApiError(error) && error.status === 422) {
        // Keep the editor open so the user's input is not lost.
        editErrors.value = error.fields;
      } else {
        ui.stopEdit();
        ui.setActionError(`保存失败：${errorMessage(error)}`);
      }
    } finally {
      savingIssueId.value = null;
    }
  }

  async function submitArchive(issue: Issue): Promise<void> {
    if (archiving.value) {
      return;
    }

    archiving.value = true;
    const queryKey = keys.issues(tenantId.value, filters);
    const previousList = queryClient.getQueryData<IssueListCache>(queryKey);
    const wasOpen = ui.openIssueId === issue.id;

    // The panel reads its issue from the list cache. Take it out of the list
    // optimistically, but keep a copy for the panel so a rejected archive does
    // not tear the panel down mid-request; a confirmed archive closes it.
    if (wasOpen) {
      archivedSnapshot.value = issue;
    }
    removeCacheIssue(queryClient, tenantId.value, queryKey, issue.id);

    try {
      await archiveIssue(issue.id);
      ui.cancelArchive();
      // A card archived from its detail panel takes the panel with it.
      if (wasOpen) {
        ui.closeIssue();
      }
      void reconcile();
    } catch (error) {
      if (previousList) {
        queryClient.setQueryData(queryKey, previousList);
      }
      ui.cancelArchive();
      ui.setActionError(`归档失败：${errorMessage(error)}`);
      // The panel reports its own failure inline, so the reason is not lost.
      throw error;
    } finally {
      archiving.value = false;
      archivedSnapshot.value = null;
    }
  }

  /** Opens the detail panel for a card that can hold server state. */
  function openIssue(issue: Issue): void {
    if (!isDraggableIssue(issue)) {
      return;
    }
    ui.openIssue(issue.id);
  }

  /** Highlights the column a drag is hovering, or clears it with `null`. */
  function setDragOverColumn(columnKey: string | null): void {
    ui.setDragOverColumn(columnKey);
  }

  /**
   * Applies a drop reported by a column's Sortable list.
   *
   * The cache is updated immediately and the request is queued behind any move
   * already in flight for the same issue. A rejected move puts the card back
   * where it was and refreshes the list rather than trusting a stale cache.
   */
  function submitDrop(drop: BoardDrop): void {
    if (readOnly.value) {
      ui.setActionError("本地 API 不可用，暂时无法移动任务。");
      return;
    }

    const queryKey = keys.issues(tenantId.value, filters);
    const cached = queryClient.getQueryData<IssueListCache>(queryKey);
    if (!cached) {
      return;
    }

    const outcome = resolveDrop(cached.items, drop, statuses.value.map((item) => item.key));
    if (outcome.kind === "stale") {
      ui.setActionError(`移动失败：${outcome.reason}。`);
      void reconcile();
      return;
    }
    if (outcome.kind === "noop") {
      return;
    }

    // The drop has already reported its failure through the banner and a
    // refetch; nothing here awaits the link, so swallow the rejection to keep
    // it from surfacing as an unhandled promise.
    void enqueueMove(queryKey, outcome.slot).catch(() => undefined);
  }

  /**
   * Saves the detail panel's editable fields through `PATCH`.
   *
   * `status` is never sent: the panel's status control calls `moveToStatus`
   * instead, so the board order always comes from the move algorithm.
   */
  async function saveFields(issueId: string, patch: IssueDraftPatch): Promise<Issue> {
    const tenant = tenantId.value;
    const queryKey = keys.issues(tenant, filters);
    const issue = queryClient.getQueryData<IssueListCache>(queryKey)?.items
      .find((item) => item.id === issueId);
    if (!issue) {
      throw new Error("任务已不在看板上，刷新后重试");
    }

    const saved = await updateIssue(issueId, {
      title: patch.title,
      description: patch.description,
      priority: patch.priority,
      due_date: patch.due_date,
      label_ids: patch.label_ids,
      expected_revision: patch.expected_revision,
    });
    patchCacheIssue(queryClient, tenant, queryKey, saved);
    return saved;
  }

  /**
   * Moves an issue to a status from the detail panel's dropdown.
   *
   * The card is appended to the bottom of the target column — the same
   * neighbours the board reports for a drop at the end of the list — and the
   * response is folded into the cache exactly like a drag. The returned
   * promise settles when the queued move has run, so the panel can report a
   * rejection instead of swallowing it.
   */
  async function moveToStatus(issueId: string, status: string): Promise<void> {
    if (readOnly.value) {
      throw new Error("本地 API 不可用，暂时无法移动任务");
    }

    const queryKey = keys.issues(tenantId.value, filters);
    const current = queryClient.getQueryData<IssueListCache>(queryKey)?.items
      .find((item) => item.id === issueId);
    if (!current) {
      throw new Error("任务已不在看板上，刷新后重试");
    }
    if (current.status === status) {
      return;
    }

    const cached = queryClient.getQueryData<IssueListCache>(queryKey)?.items ?? [];
    const column = sortByPosition(
      cached.filter((item) => item.status === status && item.id !== issueId),
    );
    const last = column.length > 0 ? column[column.length - 1] : undefined;

    await enqueueMove(queryKey, {
      issueId,
      status,
      beforeId: last?.id ?? null,
      afterId: null,
    });
  }

  /**
   * Queues one move on its issue's chain and returns that link of the chain.
   *
   * The snapshot for a rollback is taken inside the chain, right before the
   * optimistic write, so it reflects any earlier move that already settled.
   */
  function enqueueMove(
    queryKey: ReturnType<typeof keys.issues>,
    slot: DropSlot,
  ): Promise<void> {
    const previous = moveChains.get(slot.issueId) ?? Promise.resolve();
    const run = previous.then(() => runMove(queryKey, slot));
    // The chain stores the settled link, never the rejected one: a failed move
    // must not stop later moves of the same card from being attempted.
    const settled = run.catch(() => undefined);
    moveChains.set(slot.issueId, settled);
    void settled.then(() => {
      if (moveChains.get(slot.issueId) === settled) {
        moveChains.delete(slot.issueId);
      }
    });
    // The caller gets the real link, so a panel can surface the rejection.
    return run;
  }

  async function runMove(
    queryKey: ReturnType<typeof keys.issues>,
    slot: DropSlot,
  ): Promise<void> {
    // Later drops for the same card make the earlier anchors meaningless.
    const current = queryClient.getQueryData<IssueListCache>(queryKey)?.items
      .find((issue) => issue.id === slot.issueId);
    // The card can be gone if an archive finished first; nothing to move.
    if (!current || !isDraggableIssue(current)) {
      return;
    }

    queryClient.setQueryData(queryKey, (previous: IssueListCache | undefined) =>
      previous
        ? { ...previous, items: applyDrop(previous.items, slot) }
        : previous,
    );

    try {
      const result = await moveIssue(slot.issueId, {
        status: slot.status,
        before_id: slot.beforeId,
        after_id: slot.afterId,
        expected_status: current.status,
        expected_revision: current.revision,
      });
      queryClient.setQueryData(queryKey, (previous: IssueListCache | undefined) =>
        previous
          ? { ...previous, items: applyMoveResponse(previous.items, result) }
          : previous,
      );
      // The single-issue entry mirrors the list so the panel sees the move and
      // the renumbered siblings; the list already holds their merged copies.
      const merged = queryClient.getQueryData<IssueListCache>(queryKey)?.items ?? [];
      const touched = merged.filter(
        (item) =>
          item.id === result.issue.id ||
          result.sibling_updates.some((sibling) => sibling.id === item.id),
      );
      mirrorIssues(queryClient, tenantId.value, touched);
      // A rebalance renumbered the column; the response only lists siblings,
      // so a refetch keeps every other position honest. Ordinary moves are
      // already fully described by the optimistic update and its echo.
      if (result.sibling_updates.length > 0) {
        void reconcile();
      }
    } catch (error) {
      rollbackPlacement(queryKey, current);
      ui.setActionError(`移动失败，请重试：${errorMessage(error)}`);
      // A 409 means the column changed under us; either way, the server is the
      // only trustworthy order after a rejected move, so refresh the board.
      void reconcile();
      throw error;
    }
  }

  /** Puts the card back where it stood before the rejected move. */
  function rollbackPlacement(
    queryKey: ReturnType<typeof keys.issues>,
    previous: Issue,
  ): void {
    queryClient.setQueryData(queryKey, (list: IssueListCache | undefined) =>
      list
        ? { ...list, items: rollbackPlacementInList(list.items, previous) }
        : list,
    );
  }

  /**
   * Refetches the list in the background after a successful write.
   *
   * The optimistic update already shows the change; this makes counts and
   * positions authoritative without making the user wait for the refetch.
   */
  function reconcile(): Promise<void> {
    return issuesQuery.refetch({ throwOnError: false }).then(() => undefined);
  }

  /** Refetches the tenant's label list after a label write. */
  function refreshLabels(): Promise<void> {
    return queryClient
      .invalidateQueries({ queryKey: keys.labels(tenantId.value) })
      .then(() => undefined);
  }

  /**
   * Creates a label and returns it.
   *
   * No issue can reference a brand-new label, so the issue cache is untouched.
   */
  async function addLabel(input: CreateLabelInput): Promise<Label> {
    const label = await createLabelApi(input);
    await refreshLabels();
    return label;
  }

  /**
   * Renames or recolors a label.
   *
   * Cards embed a copy of the label, so the issue list is refetched to pick up
   * the new name and color.
   */
  async function editLabel(id: string, input: UpdateLabelInput): Promise<Label> {
    const label = await updateLabelApi(id, input);
    await refreshLabels();
    void reconcile();
    return label;
  }

  /** Deletes a label; the backend also removes it from every task. */
  async function removeLabel(id: string): Promise<void> {
    await deleteLabelApi(id);
    await refreshLabels();
    void reconcile();
  }

  return {
    // State
    ui,
    tenantName,
    statuses,
    priorities,
    issues,
    labels,
    columns,
    total,
    isPending,
    showEmptyState,
    banner,
    readOnly,
    actionError,
    isRefetching,
    retrying,
    creating,
    savingIssueId,
    archiving,
    createErrors,
    editErrors,
    openIssueId: computed(() => ui.openIssueId),
    dragOverColumn: computed(() => ui.dragOverColumn),
    /** The issue whose detail panel is open, read from the list cache. */
    openIssueDetail: computed(
      () => openIssueFromCache.value ?? archivedSnapshot.value ?? undefined,
    ),
    /** Every issue currently cached, used by the panel's status dropdown. */
    cachedIssues: issues,
    // Actions
    retryAll,
    openColumnCreator,
    openTopCreator,
    startEdit,
    submitCreate,
    submitEdit,
    submitArchive,
    openIssue,
    closeIssue: () => ui.closeIssue(),
    submitDrop,
    setDragOverColumn,
    saveFields,
    moveToStatus,
    addLabel,
    editLabel,
    removeLabel,
  };
}

/** Builds a temporary card shown until the backend confirms the new issue. */
function buildPlaceholder(
  client: QueryClient,
  tenant: string,
  filters: IssueFilters,
  status: string,
  title: string,
): Issue {
  const current = client.getQueryData<IssueListCache>(keys.issues(tenant, filters));
  const lastPosition = Math.max(
    0,
    ...(current?.items ?? []).filter((item) => item.status === status).map((item) => item.position),
  );
  const now = new Date().toISOString();

  return {
    id: `pending-${newRequestId()}`,
    tenant_id: tenant,
    number: 0,
    title,
    description: "",
    status,
    priority: "none",
    due_date: null,
    position: lastPosition + 1024,
    revision: 0,
    labels: [],
    archived_at: null,
    created_at: now,
    updated_at: now,
  };
}
