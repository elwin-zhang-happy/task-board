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
  createComment as createCommentApi,
  deleteComment as deleteCommentApi,
  listComments,
  updateComment as updateCommentApi,
} from "../../api/comments";
import { listIssueActivity } from "../../api/activity";
import {
  archiveIssue,
  batchUpdateIssues,
  BOARD_FILTERS,
  createIssue,
  listIssueChildren,
  listIssues,
  moveIssue,
  updateIssue,
  type BatchPatch,
  type IssueFilters,
  type IssueSortKey,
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
import {
  createProject as createProjectApi,
  deleteProject as deleteProjectApi,
  listProjects,
  updateProject as updateProjectApi,
  type CreateProjectInput,
  type UpdateProjectInput,
} from "../../api/projects";
import { newRequestId } from "../../api/requestId";
import type {
  CommentList,
  Issue,
  Label,
  Project,
  StatusDefinition,
} from "../../api/schemas";
import { useUiStore } from "../../stores/ui";
import type { DraftPatch as IssueDraftPatch } from "../issue/useIssueDraft";
import {
  filterUrl,
  isFilterActive,
  normalizeFilter,
  toIssueFilters,
  type BoardFilter,
} from "../../shared/boardFilters";
import { buildColumns, sortByPosition } from "./boardGroups";
import {
  builtinViews,
  findMatchingView,
  type SavedView,
  type ViewDisplay,
} from "../../shared/boardViews";
import {
  batchSummary,
  flattenGroups,
  groupIssues,
  nextSort,
  type BoardLayout,
  type TableColumnKey,
  type TableGrouping,
} from "../../shared/issueTable";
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

/**
 * Fallback refresh for the board list.
 *
 * SSE is the primary path; this poll keeps the board honest when the stream is
 * down, when an event is missed, or when another process (the standalone
 * server) shares the database without being picked up by the watcher.
 */
const BOARD_POLL_MS = 60_000;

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

export function useBoard() {
  const queryClient = useQueryClient();
  const ui = useUiStore();

  const creating = ref(false);
  const savingIssueId = ref<string | null>(null);
  const archiving = ref(false);
  const batchBusy = ref(false);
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

  /**
   * API filters derived from the active board filter.
   *
   * Table sorting is a whitelisted server query so paging and grouping agree
   * with the backend order. The board keeps its own board order, which is why
   * the sort is only sent while the table is showing.
   */
  const issueFilters = computed<IssueFilters>(() => {
    const filters = toIssueFilters(ui.filter);
    if (ui.layout === "table" && ui.tableSort.key !== null) {
      filters.sort = ui.tableSort.key;
      filters.order = ui.tableSort.order;
    }
    return filters;
  });

  const issuesQuery = useQuery({
    queryKey: computed(() => keys.issues(tenantId.value, issueFilters.value)),
    // Read the filters from the key so a request that starts while the user is
    // still typing cannot store its page under a newer key.
    queryFn: ({ signal, queryKey }) =>
      listIssues(queryKey[2] as IssueFilters, { signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
    refetchInterval: BOARD_POLL_MS,
    refetchOnWindowFocus: true,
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

  const projectsQuery = useQuery({
    queryKey: computed(() => keys.projects(tenantId.value)),
    queryFn: ({ signal }) => listProjects({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
    staleTime: 5 * 60_000,
  });

  const openIssueId = computed(() => ui.openIssueId);
  // Direct subtasks of the open issue; the panel is the only consumer, so the
  // query waits until one is open.
  const childrenQuery = useQuery({
    queryKey: computed(() => keys.issueChildren(tenantId.value, openIssueId.value ?? "")),
    queryFn: ({ signal, queryKey }) => listIssueChildren(queryKey[2] as string, { signal }),
    enabled: computed(() => configReady.value && openIssueId.value !== null),
    retry: 1,
    retryDelay: 500,
  });

  // The timeline lives in the detail panel, so both queries wait for it. The
  // activity rows are written by the backend on issue writes; the client only
  // reads them.
  const commentsQuery = useQuery({
    queryKey: computed(() => keys.issueComments(tenantId.value, openIssueId.value ?? "")),
    queryFn: ({ signal, queryKey }) => listComments(queryKey[2] as string, { signal }),
    enabled: computed(() => configReady.value && openIssueId.value !== null),
    retry: 1,
    retryDelay: 500,
  });

  const activityQuery = useQuery({
    queryKey: computed(() => keys.issueActivity(tenantId.value, openIssueId.value ?? "")),
    queryFn: ({ signal, queryKey }) =>
      listIssueActivity(queryKey[2] as string, { signal }),
    enabled: computed(() => configReady.value && openIssueId.value !== null),
    retry: 1,
    retryDelay: 500,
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
  const projects = computed<Project[]>(() => projectsQuery.data.value?.items ?? []);
  /** Default destination for cards created without a project in view. */
  const defaultProject = computed<Project | undefined>(
    () => projects.value.find((project) => project.is_default) ?? projects.value[0],
  );
  const allColumnKeys = computed(() => statuses.value.map((status) => status.key));
  /** Built-in views first, then views saved on this machine. */
  const views = computed<SavedView[]>(() => [
    ...builtinViews(statuses.value),
    ...ui.savedViews,
  ]);
  const display = computed<ViewDisplay>(() => ({
    grouping: "status",
    showEmpty: ui.showEmpty,
    hiddenColumns: [...ui.hiddenColumns],
  }));
  /** The view whose filter and display match the board, or `null` when custom. */
  const activeViewName = computed(
    () => findMatchingView(views.value, ui.filter, display.value)?.name ?? null,
  );
  const filterActive = computed(() => isFilterActive(ui.filter));
  const allColumns = computed(() => buildColumns(statuses.value, issues.value));
  /**
   * Columns actually rendered.
   *
   * Hidden columns are persisted (`FR-12`); an empty column disappears only
   * when the display preference asks for it.
   */
  const columns = computed(() => {
    const hidden = new Set(ui.hiddenColumns);
    return allColumns.value.filter(
      (column) =>
        !hidden.has(column.key) && (ui.showEmpty || column.issues.length > 0),
    );
  });
  /** Cards in rendered board order. */
  const visibleIssues = computed(() => columns.value.flatMap((column) => column.issues));
  /** Table rows in rendered group/row order. */
  const tableRows = computed(() =>
    flattenGroups(
      groupIssues(
        issues.value,
        ui.tableGrouping,
        statuses.value,
        priorities.value,
        projects.value,
      ),
    ),
  );
  /** Rows the `J`/`K` keyboard navigation walks in the active layout. */
  const navigableIssues = computed(() =>
    ui.layout === "table" ? tableRows.value : visibleIssues.value,
  );
  /** Issue highlighted by keyboard navigation, or `null`. */
  const selectedIssueId = computed(() => ui.selectedIssueId);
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
  /**
   * Copy of an issue opened from search.
   *
   * Search can find an issue that the active filter hides from the board, so
   * the panel cannot always read the open issue out of the list cache. This
   * holds the opened hit until the panel closes; a board card still resolves
   * through the list, which stays the source of truth for visible issues.
   */
  const externalIssue = ref<Issue | null>(null);

  const isPending = computed(
    () =>
      configQuery.isPending.value || issuesQuery.isPending.value || metaQuery.isPending.value,
  );

  /**
   * The guidance card is for a genuinely empty board. It must not double as an
   * error state or as a filter result: when loading failed the banner explains
   * it, and when a filter matched nothing the no-match notice does.
   */
  const showEmptyState = computed(
    () =>
      !isPending.value &&
      issues.value.length === 0 &&
      !issuesQuery.isError.value &&
      !filterActive.value,
  );
  /** A filter that matches nothing; distinct from a board with no tasks. */
  const showNoMatches = computed(
    () =>
      !isPending.value &&
      issues.value.length === 0 &&
      !issuesQuery.isError.value &&
      filterActive.value,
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
   * Blocks write actions whenever the API configuration or any board query is
   * failing, so the UI never offers a write that the unavailable backend cannot
   * accept (`FR-08`). A failed `api_config` also disables every query, so it
   * would otherwise leave the write controls enabled while nothing can load.
   */
  const readOnly = computed(
    () =>
      configQuery.isError.value ||
      issuesQuery.isError.value ||
      metaQuery.isError.value ||
      healthQuery.isError.value,
  );

  /** Last operation failure, shown in its own banner so it is dismissible. */
  const actionError = computed(() => ui.actionError);

  /** Whether the list is refetching; drives the footer's "同步中…" hint. */
  const isRefetching = computed(() => issuesQuery.isFetching.value);

  // A keyboard selection must never point at a card the active layout no
  // longer shows.
  watch(navigableIssues, (list) => {
    if (ui.selectedIssueId !== null && !list.some((issue) => issue.id === ui.selectedIssueId)) {
      ui.clearSelection();
    }
  });

  // The batch selection follows the table rows; a filter change, refetch, or a
  // switch back to the board must not leave invisible rows selected.
  watch([tableRows, () => ui.layout], () => {
    if (ui.selectedIssueIds.length === 0) {
      return;
    }
    if (ui.layout !== "table") {
      ui.clearIssueSelection();
      return;
    }
    const visible = new Set(tableRows.value.map((issue) => issue.id));
    const kept = ui.selectedIssueIds.filter((id) => visible.has(id));
    if (kept.length !== ui.selectedIssueIds.length) {
      const anchor =
        ui.lastSelectedIssueId !== null && visible.has(ui.lastSelectedIssueId)
          ? ui.lastSelectedIssueId
          : (kept[kept.length - 1] ?? null);
      ui.selectIssues(kept, anchor);
    }
  });

  // A recovered list means the backend is answering again.
  watch(issuesQuery.isSuccess, (success) => {
    if (success) {
      ui.clearActionError();
    }
  });

  // The URL is the shareable, refresh-proof copy of the filter (`FR-11`).
  watch(
    () => ui.filter,
    (filter) => {
      if (typeof window === "undefined") {
        return;
      }
      window.history.replaceState(
        window.history.state,
        "",
        filterUrl(window.location.href, filter),
      );
    },
    { deep: true, immediate: true },
  );

  // A stored hidden-column list can outlive the statuses it names.
  watch(
    allColumnKeys,
    (allKeys) => ui.ensureVisibleColumns(allKeys),
    { immediate: true },
  );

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

  async function submitCreate(
    columnKey: string,
    title: string,
    projectId?: string,
  ): Promise<void> {
    if (creating.value) {
      return;
    }

    creating.value = true;
    createErrors.value = {};
    const queryKey = keys.issues(tenantId.value, issueFilters.value);
    // The creator's selection wins; otherwise the card follows the visible
    // project when the board is filtered to exactly one, else the default.
    const project =
      projects.value.find((item) => item.id === projectId) ??
      (ui.filter.project_id.length === 1
        ? projects.value.find((item) => item.id === ui.filter.project_id[0])
        : undefined) ??
      defaultProject.value;
    const projectFilter = issueFilters.value.project_id;
    const matchesFilter =
      projectFilter === undefined ||
      projectFilter.length === 0 ||
      (project !== undefined && projectFilter.includes(project.id));
    const placeholder = matchesFilter
      ? buildPlaceholder(
          queryClient,
          tenantId.value,
          issueFilters.value,
          columnKey,
          title,
          project,
        )
      : null;

    if (placeholder) {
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
    }

    try {
      const created = await createIssue({
        title,
        status: columnKey,
        ...(project ? { project_id: project.id } : {}),
      });
      if (placeholder) {
        replaceCachePlaceholder(
          queryClient,
          tenantId.value,
          queryKey,
          placeholder.id,
          created,
        );
      }
      ui.stopCreate();
      void reconcile();
    } catch (error) {
      if (placeholder) {
        removeCacheIssue(queryClient, tenantId.value, queryKey, placeholder.id);
      }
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
    const queryKey = keys.issues(tenantId.value, issueFilters.value);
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
    const queryKey = keys.issues(tenantId.value, issueFilters.value);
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
        closeIssue();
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
    externalIssue.value = issue;
    ui.openIssue(issue.id);
  }

  /** Closes the panel and forgets the search copy it may have used. */
  function closeIssue(): void {
    externalIssue.value = null;
    ui.closeIssue();
  }

  /**
   * Moves the `J`/`K` selection through the rendered cards.
   *
   * With nothing selected the first press enters the list from the matching
   * end; at either end the selection stays put instead of wrapping.
   */
  function moveSelection(delta: 1 | -1): void {
    const list = navigableIssues.value;
    if (list.length === 0) {
      return;
    }
    const index = list.findIndex((issue) => issue.id === ui.selectedIssueId);
    const next =
      index === -1
        ? delta > 0
          ? 0
          : list.length - 1
        : Math.min(list.length - 1, Math.max(0, index + delta));
    ui.selectIssue(list[next].id);
  }

  /** Opens the highlighted card. */
  function openSelectedIssue(): void {
    const issue = navigableIssues.value.find(
      (candidate) => candidate.id === ui.selectedIssueId,
    );
    if (issue) {
      openIssue(issue);
    }
  }

  /** Highlights the column a drag is hovering, or clears it with `null`. */
  function setDragOverColumn(columnKey: string | null): void {
    ui.setDragOverColumn(columnKey);
  }

  /**
   * Loads the unfiltered list a move needs to resolve its anchors.
   *
   * The move endpoint requires its two anchors to be adjacent in the full
   * column, but the board cache only holds filtered issues. Fetching on demand
   * keeps that order current without paying for a second list query whenever a
   * filter changes. `undefined` means the snapshot is unavailable; the move
   * then falls back to the visible neighbours, which the server may reject
   * rather than write into the wrong slot.
   */
  async function fullColumnIssues(): Promise<readonly Issue[] | undefined> {
    try {
      const page = await queryClient.fetchQuery({
        queryKey: keys.issues(tenantId.value, BOARD_FILTERS),
        queryFn: ({ signal }) => listIssues(BOARD_FILTERS, { signal }),
        // An old snapshot would name neighbours the server no longer has.
        staleTime: 0,
      });
      return page.items.length > 0 ? page.items : undefined;
    } catch {
      return undefined;
    }
  }

  /**
   * Applies a drop reported by a column's Sortable list.
   *
   * The cache is updated immediately and the request is queued behind any move
   * already in flight for the same issue. A rejected move puts the card back
   * where it was and refreshes the list rather than trusting a stale cache.
   */
  async function submitDrop(drop: BoardDrop): Promise<void> {
    if (readOnly.value) {
      ui.setActionError("本地 API 不可用，暂时无法移动任务。");
      return;
    }

    // Anchors must be adjacent in the full column; a filter can hide the cards
    // between the ones the user sees.
    const fullIssues = filterActive.value ? await fullColumnIssues() : undefined;
    // Re-read after the fetch: another write may have landed while it ran.
    const queryKey = keys.issues(tenantId.value, issueFilters.value);
    const cached = queryClient.getQueryData<IssueListCache>(queryKey);
    if (!cached) {
      return;
    }

    const outcome = resolveDrop(
      cached.items,
      drop,
      statuses.value.map((item) => item.key),
      fullIssues,
    );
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
    const queryKey = keys.issues(tenant, issueFilters.value);
    const issue =
      queryClient
        .getQueryData<IssueListCache>(queryKey)
        ?.items.find((item) => item.id === issueId) ??
      (externalIssue.value?.id === issueId ? externalIssue.value : undefined);
    if (!issue) {
      throw new Error("任务已不在看板上，刷新后重试");
    }

    const saved = await updateIssue(issueId, {
      title: patch.title,
      description: patch.description,
      priority: patch.priority,
      due_date: patch.due_date,
      project_id: patch.project_id,
      label_ids: patch.label_ids,
      expected_revision: patch.expected_revision,
    });
    patchCacheIssue(queryClient, tenant, queryKey, saved);
    refreshActivity(issueId);
    if (externalIssue.value?.id === saved.id) {
      externalIssue.value = saved;
    }
    return saved;
  }

  /**
   * Moves a search-opened issue that the board list does not hold.
   *
   * The full column comes from the server because no board cache describes
   * it, and the card is appended to the bottom — the same anchors as a drop
   * at the end of the list. The panel reads the result from the single-issue
   * cache, and a reconcile picks the card up when the filter allows it.
   */
  async function moveSearchIssue(
    issueId: string,
    status: string,
    current: Issue,
  ): Promise<void> {
    const page = await queryClient.fetchQuery({
      queryKey: keys.issues(tenantId.value, BOARD_FILTERS),
      queryFn: ({ signal }) => listIssues(BOARD_FILTERS, { signal }),
      staleTime: 0,
    });
    const column = sortByPosition(
      page.items.filter(
        (item) =>
          item.status === status && item.id !== issueId && isDraggableIssue(item),
      ),
    );
    const last = column.length > 0 ? column[column.length - 1] : undefined;

    const result = await moveIssue(issueId, {
      status,
      before_id: last?.id ?? null,
      after_id: null,
      expected_status: current.status,
      expected_revision: current.revision,
    });
    queryClient.setQueryData(keys.issue(tenantId.value, issueId), result.issue);
    if (externalIssue.value?.id === issueId) {
      externalIssue.value = result.issue;
    }
    void reconcile();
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

    const queryKey = keys.issues(tenantId.value, issueFilters.value);
    const listed = queryClient.getQueryData<IssueListCache>(queryKey);
    const current =
      listed?.items.find((item) => item.id === issueId) ??
      (externalIssue.value?.id === issueId ? externalIssue.value : undefined);
    if (!current) {
      throw new Error("任务已不在看板上，刷新后重试");
    }
    if (current.status === status) {
      return;
    }

    // A search hit hidden by the active filter is not in the list, so its
    // target column has to be read from the server instead of the cache.
    if (!listed?.items.some((item) => item.id === issueId)) {
      await moveSearchIssue(issueId, status, current);
      return;
    }

    const cached = queryClient.getQueryData<IssueListCache>(queryKey)?.items ?? [];
    const column = sortByPosition(
      cached.filter((item) => item.status === status && item.id !== issueId),
    );
    const last = column.length > 0 ? column[column.length - 1] : undefined;
    const slot: DropSlot = {
      issueId,
      status,
      beforeId: last?.id ?? null,
      afterId: null,
    };

    // A filter can hide the cards below the visible last one; the endpoint
    // still needs adjacent full-column anchors.
    if (filterActive.value) {
      const fullIssues = await fullColumnIssues();
      if (fullIssues) {
        const fullColumn = sortByPosition(
          fullIssues.filter(
            (item) =>
              item.status === status && item.id !== issueId && isDraggableIssue(item),
          ),
        );
        const fullLast = fullColumn[fullColumn.length - 1]?.id ?? null;
        if (fullLast !== slot.beforeId) {
          slot.requestBeforeId = fullLast;
          slot.requestAfterId = null;
        }
      }
    }

    await enqueueMove(queryKey, slot);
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
      // Visible anchors place the card for the user; the request may need the
      // full column's neighbours when a filter hides cards in between.
      const requestBeforeId =
        slot.requestBeforeId !== undefined ? slot.requestBeforeId : slot.beforeId;
      const requestAfterId =
        slot.requestAfterId !== undefined ? slot.requestAfterId : slot.afterId;
      const result = await moveIssue(slot.issueId, {
        status: slot.status,
        before_id: requestBeforeId,
        after_id: requestAfterId,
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
      // A rebalance renumbered the column and a subtask changed its parent's
      // completion; both need the server's view. An ordinary top-level move is
      // already fully described by the optimistic update and its echo.
      if (result.sibling_updates.length > 0 || result.issue.parent_id !== null) {
        void reconcile();
      }
      // A status change is audited; the panel's timeline must show it without
      // a reload. Reordering inside one column writes no activity.
      if (current.status !== slot.status) {
        refreshActivity(slot.issueId);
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

  /** Refetches the tenant's project list after a project write. */
  function refreshProjects(): Promise<void> {
    return queryClient
      .invalidateQueries({ queryKey: keys.projects(tenantId.value) })
      .then(() => undefined);
  }

  /** Creates a project and returns it. */
  async function addProject(input: CreateProjectInput): Promise<Project> {
    const project = await createProjectApi(input);
    await refreshProjects();
    return project;
  }

  /**
   * Renames or recolors a project.
   *
   * Cards embed a copy of their project, so the issue list is refetched to pick
   * up the new name and color.
   */
  async function editProject(id: string, input: UpdateProjectInput): Promise<Project> {
    const project = await updateProjectApi(id, input);
    await refreshProjects();
    void reconcile();
    return project;
  }

  /** Deletes an empty, non-default project. */
  async function removeProject(id: string): Promise<void> {
    await deleteProjectApi(id);
    // A filter naming the deleted project would hide the whole board.
    if (ui.filter.project_id.includes(id)) {
      ui.setFilter({
        ...ui.filter,
        project_id: ui.filter.project_id.filter((value) => value !== id),
      });
    }
    await refreshProjects();
    void reconcile();
  }

  /**
   * Creates a subtask under `parentId` and refreshes the parent's children.
   *
   * A subtask is still a normal issue, so the board list is reconciled as well;
   * the parent's completion then comes back from the server.
   */
  async function addSubtask(parentId: string, title: string): Promise<void> {
    if (readOnly.value) {
      throw new Error("本地 API 不可用，暂时无法新建任务");
    }
    const created = await createIssue({ title, parent_id: parentId });
    queryClient.setQueryData(keys.issue(tenantId.value, created.id), created);
    await queryClient.invalidateQueries({
      queryKey: keys.issueChildren(tenantId.value, parentId),
    });
    void reconcile();
  }

  /**
   * Refetches the open issue's activity after a write that the backend audits.
   *
   * The query only exists while the panel is open; writes from the board (or
   * for a different issue) do not pay for a refetch.
   */
  function refreshActivity(issueId: string): void {
    if (openIssueId.value !== issueId) {
      return;
    }
    void queryClient.invalidateQueries({
      queryKey: keys.issueActivity(tenantId.value, issueId),
    });
  }

  /**
   * Adds a comment (or a one-level reply) to the panel's timeline.
   *
   * The created row is folded into the cache immediately; the background
   * invalidation then reconciles author data and ordering with the server.
   */
  async function addComment(
    issueId: string,
    body: string,
    parentId: string | null = null,
  ): Promise<void> {
    if (readOnly.value) {
      throw new Error("本地 API 不可用，暂时无法添加评论");
    }
    const created = await createCommentApi(issueId, { body, parent_id: parentId });
    const queryKey = keys.issueComments(tenantId.value, issueId);
    queryClient.setQueryData<CommentList>(queryKey, (previous) =>
      previous
        ? {
            ...previous,
            items: [...previous.items, created],
            total: previous.total + 1,
          }
        : previous,
    );
    void queryClient.invalidateQueries({ queryKey });
  }

  /** Replaces a comment body and folds the server copy into the timeline. */
  async function editComment(
    issueId: string,
    commentId: string,
    body: string,
  ): Promise<void> {
    if (readOnly.value) {
      throw new Error("本地 API 不可用，暂时无法编辑评论");
    }
    const updated = await updateCommentApi(commentId, { body });
    const queryKey = keys.issueComments(tenantId.value, issueId);
    queryClient.setQueryData<CommentList>(queryKey, (previous) =>
      previous
        ? {
            ...previous,
            items: previous.items.map((comment) =>
              comment.id === commentId ? updated : comment,
            ),
          }
        : previous,
    );
  }

  /** Deletes a comment; the backend also removes its direct replies. */
  async function removeComment(issueId: string, commentId: string): Promise<void> {
    if (readOnly.value) {
      throw new Error("本地 API 不可用，暂时无法删除评论");
    }
    await deleteCommentApi(commentId);
    const queryKey = keys.issueComments(tenantId.value, issueId);
    queryClient.setQueryData<CommentList>(queryKey, (previous) => {
      if (!previous) {
        return previous;
      }
      const removed = previous.items.filter(
        (comment) => comment.id === commentId || comment.parent_id === commentId,
      ).length;
      return {
        ...previous,
        items: previous.items.filter(
          (comment) => comment.id !== commentId && comment.parent_id !== commentId,
        ),
        total: Math.max(0, previous.total - removed),
      };
    });
  }

  /** Replaces the active filter; the query key and URL follow. */
  function setFilter(filter: BoardFilter): void {
    ui.setFilter(filter);
  }

  /** Clears every filter condition, restoring the full board. */
  function clearFilter(): void {
    ui.clearFilter();
  }

  /** Hides or reveals one column, respecting the three-column minimum. */
  function toggleColumn(key: string): void {
    ui.toggleColumn(key, allColumnKeys.value);
  }

  /** Shows or hides columns without issues. */
  function setShowEmpty(value: boolean): void {
    ui.setShowEmpty(value);
  }

  /** Switches between the board and the table. */
  function setLayout(layout: BoardLayout): void {
    ui.setLayout(layout);
    if (layout === "board") {
      ui.clearBatchNotice();
    }
  }

  /** Hides or reveals one table column, keeping at least one visible. */
  function toggleTableColumn(key: TableColumnKey): void {
    ui.toggleTableColumn(key);
  }

  /** Cycles the server-side sort for a table header. */
  function setTableSort(key: IssueSortKey): void {
    ui.setTableSort(nextSort(ui.tableSort, key));
  }

  /** Replaces the table grouping. */
  function setTableGrouping(grouping: TableGrouping): void {
    ui.setTableGrouping(grouping);
  }

  /** Replaces the checked table rows and remembers the Shift anchor. */
  function selectRows(ids: readonly string[], anchor: string | null): void {
    ui.selectIssues(ids, anchor);
  }

  /** Drops the checked table rows. */
  function clearRowSelection(): void {
    ui.clearIssueSelection();
  }

  /**
   * Applies one patch to the checked rows.
   *
   * Successful items are folded into the list cache immediately; the server is
   * still refetched because a status change moves cards and archive changes
   * counts. Skipped items stay selected so the user can retry just those, and
   * the summary explains every reason.
   */
  async function applyBatch(
    ids: readonly string[],
    patch: BatchPatch,
  ): Promise<void> {
    if (readOnly.value) {
      ui.setActionError("本地 API 不可用，暂时无法批量修改任务。");
      return;
    }
    if (ids.length === 0 || batchBusy.value) {
      return;
    }

    batchBusy.value = true;
    ui.clearBatchNotice();
    const queryKey = keys.issues(tenantId.value, issueFilters.value);

    try {
      const result = await batchUpdateIssues(ids, patch);

      for (const item of result.results) {
        if (item.outcome !== "updated" || !item.issue) {
          continue;
        }
        if (patch.archive) {
          removeCacheIssue(queryClient, tenantId.value, queryKey, item.issue_id);
        } else {
          patchCacheIssue(queryClient, tenantId.value, queryKey, item.issue);
        }
      }

      const skipped = result.results
        .filter((item) => item.outcome === "skipped")
        .map((item) => item.issue_id);
      ui.selectIssues(skipped, skipped[skipped.length - 1] ?? null);
      ui.setBatchNotice(batchSummary(result));

      if (
        patch.archive &&
        openIssueId.value !== null &&
        ids.includes(openIssueId.value)
      ) {
        closeIssue();
      }

      await reconcile();
      if (openIssueId.value) {
        refreshActivity(openIssueId.value);
      }
    } catch (error) {
      ui.setActionError(`批量操作失败：${errorMessage(error)}`);
    } finally {
      batchBusy.value = false;
    }
  }

  /**
   * Saves the current filter and display as a named local view.
   *
   * Saving under an existing user view name replaces it; built-in names are
   * reserved. The view never reaches the backend.
   */
  function saveView(rawName: string): void {
    const name = rawName.trim();
    if (!name) {
      ui.setActionError("视图名称不能为空。");
      return;
    }
    if (views.value.some((view) => view.builtin && view.name === name)) {
      ui.setActionError(`内置视图“${name}”不能被覆盖，请换一个名称。`);
      return;
    }

    const view: SavedView = {
      name,
      layout: "board",
      filter: { ...normalizeFilter(ui.filter), q: ui.filter.q.trim() },
      display: {
        grouping: "status",
        showEmpty: ui.showEmpty,
        hiddenColumns: [...ui.hiddenColumns],
      },
      builtin: false,
    };
    ui.setSavedViews([...ui.savedViews.filter((saved) => saved.name !== name), view]);
    ui.clearActionError();
  }

  /** Merges a view's filter and display into the current board state. */
  function applyView(name: string): void {
    const view = views.value.find((candidate) => candidate.name === name);
    if (!view) {
      return;
    }
    ui.setFilter(view.filter);
    ui.setShowEmpty(view.display.showEmpty);
    ui.setHiddenColumns(view.display.hiddenColumns, allColumnKeys.value);
  }

  /** Deletes a user-saved view; built-in views are not stored. */
  function deleteView(name: string): void {
    if (!ui.savedViews.some((view) => view.name === name)) {
      return;
    }
    ui.setSavedViews(ui.savedViews.filter((view) => view.name !== name));
  }

  return {
    // State
    ui,
    tenantId,
    tenantName,
    statuses,
    priorities,
    issues,
    labels,
    projects,
    defaultProject,
    columns,
    total,
    isPending,
    showEmptyState,
    showNoMatches,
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
    /** Active filter, restored from the URL at startup. */
    filter: computed(() => ui.filter),
    /** Whether any filter condition is set. */
    filterActive,
    /** Built-in and user-saved views, built-ins first. */
    views,
    /** Name of the view matching the current state, or `null` when custom. */
    activeViewName,
    hiddenColumns: computed(() => ui.hiddenColumns),
    showEmpty: computed(() => ui.showEmpty),
    /** Active layout, persisted locally. */
    layout: computed(() => ui.layout),
    /** Visible table columns, in header order. */
    tableColumns: computed(() => ui.tableColumns),
    /** Active table sort. */
    tableSort: computed(() => ui.tableSort),
    /** Active table grouping. */
    tableGrouping: computed(() => ui.tableGrouping),
    /** Issue ids checked for a batch operation. */
    selectedIssueIds: computed(() => ui.selectedIssueIds),
    /** Summary of the last batch, or an empty string. */
    batchNotice: computed(() => ui.batchNotice),
    /** Whether a batch request is in flight. */
    batchBusy,
    openIssueId,
    /** Issue highlighted by `J`/`K`, or `null`. */
    selectedIssueId,
    /** Direct subtasks of the open issue. */
    openIssueChildren: computed(() => childrenQuery.data.value?.items ?? []),
    openIssueChildrenPending: computed(() => childrenQuery.isPending.value),
    openIssueChildrenError: computed(() =>
      childrenQuery.error.value ? errorMessage(childrenQuery.error.value) : "",
    ),
    /** Comments of the open issue, oldest first. */
    openIssueComments: computed(() => commentsQuery.data.value?.items ?? []),
    openIssueCommentsPending: computed(() => commentsQuery.isPending.value),
    openIssueCommentsError: computed(() =>
      commentsQuery.error.value ? errorMessage(commentsQuery.error.value) : "",
    ),
    /** Backend-recorded activity of the open issue, oldest first. */
    openIssueActivity: computed(() => activityQuery.data.value?.items ?? []),
    openIssueActivityPending: computed(() => activityQuery.isPending.value),
    openIssueActivityError: computed(() =>
      activityQuery.error.value ? errorMessage(activityQuery.error.value) : "",
    ),
    dragOverColumn: computed(() => ui.dragOverColumn),
    /** The issue whose detail panel is open, read from the list or a search hit. */
    openIssueDetail: computed(
      () =>
        openIssueFromCache.value ??
        (externalIssue.value?.id === openIssueId.value ? externalIssue.value : undefined) ??
        archivedSnapshot.value ??
        undefined,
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
    closeIssue,
    moveSelection,
    openSelectedIssue,
    clearSelection: () => ui.clearSelection(),
    submitDrop,
    setDragOverColumn,
    saveFields,
    moveToStatus,
    addLabel,
    editLabel,
    removeLabel,
    addProject,
    editProject,
    removeProject,
    addSubtask,
    addComment,
    editComment,
    removeComment,
    setFilter,
    clearFilter,
    toggleColumn,
    setShowEmpty,
    setLayout,
    toggleTableColumn,
    setTableSort,
    setTableGrouping,
    selectRows,
    clearRowSelection,
    applyBatch,
    applyView,
    saveView,
    deleteView,
  };
}

/** Builds a temporary card shown until the backend confirms the new issue. */
function buildPlaceholder(
  client: QueryClient,
  tenant: string,
  filters: IssueFilters,
  status: string,
  title: string,
  project: Project | undefined,
): Issue {
  const current = client.getQueryData<IssueListCache>(keys.issues(tenant, filters));
  const positions = (current?.items ?? [])
    .filter((item) => item.status === status)
    .map((item) => item.position);
  const firstPosition = positions.length === 0 ? 1024 : Math.min(...positions) - 1024;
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
    position: firstPosition,
    parent_id: null,
    parent: null,
    project_id: project?.id ?? "",
    project: {
      id: project?.id ?? "",
      name: project?.name ?? "",
      color: project?.color ?? "#94a3b8",
    },
    subtask_progress: { total: 0, completed: 0 },
    revision: 0,
    labels: [],
    archived_at: null,
    created_at: now,
    updated_at: now,
  };
}
