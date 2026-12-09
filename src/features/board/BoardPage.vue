<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";

import type { Issue } from "../../api/schemas";
import IssuePanel from "../issue/IssuePanel.vue";
import { useRuns } from "../runs/useRuns";
import { useBoard } from "./useBoard";
import BoardColumn from "./BoardColumn.vue";
import FilterBar from "./FilterBar.vue";
import IssueTable from "./IssueTable.vue";
import ProjectManager from "./ProjectManager.vue";
import SearchBar from "./SearchBar.vue";

const emit = defineEmits<{ openSettings: [] }>();

const {
  ui,
  tenantId,
  tenantName,
  statuses,
  priorities,
  columns,
  issues,
  labels,
  projects,
  defaultProject,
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
  filter,
  views,
  activeViewName,
  hiddenColumns,
  showEmpty,
  openIssueDetail,
  openIssueId,
  selectedIssueId,
  openIssueChildren,
  openIssueChildrenPending,
  openIssueChildrenError,
  openIssueComments,
  openIssueCommentsPending,
  openIssueCommentsError,
  openIssueActivity,
  openIssueActivityPending,
  openIssueActivityError,
  dragOverColumn,
  layout,
  tableColumns,
  tableSort,
  tableGrouping,
  selectedIssueIds,
  batchNotice,
  batchBusy,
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
  clearSelection,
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
  submitDrop,
  setDragOverColumn,
  setFilter,
  clearFilter,
  toggleColumn,
  setShowEmpty,
  setLayout,
  toggleTableColumn,
  setTableSort,
  setTableGrouping,
  selectRows,
  applyBatch,
  applyView,
  saveView,
  deleteView,
} = useBoard();

const {
  agents: runAgents,
  activeRunByIssue,
  badgeRunByIssue,
  issueRuns: openIssueRuns,
  currentRun,
  eventsFor: eventsForRun,
  loadEvents: loadRunEvents,
  start: startRunWithAgent,
  cancel: cancelRunById,
  followUp: followUpRunWithMessage,
  error: runError,
  clearError: clearRunError,
} = useRuns(tenantId, computed(() => tenantId.value !== ""), openIssueId);

/** Starts a run from a card's dialog; failures land in the banner. */
function startRun(issue: Issue, agentId: string): void {
  void startRunWithAgent(issue, agentId).catch(() => undefined);
}

/** Starts a run for the issue currently open in the detail panel. */
function startRunForOpenIssue(agentId: string): void {
  const issue = openIssueDetail.value;
  if (issue) {
    startRun(issue, agentId);
  }
}

/** Cancels a run; the backend reports the terminal state through the queue. */
async function cancelRun(runId: string): Promise<void> {
  await cancelRunById(runId).catch(() => undefined);
}

/**
 * Queues a follow-up message on a finished run.
 *
 * The rejection reaches the panel's composer, which keeps the typed message
 * and shows the reason inline; the composable also fills the board banner.
 */
function followUpRun(runId: string, message: string): Promise<void> {
  return followUpRunWithMessage(runId, message).then(() => undefined);
}

/** Opens the settings page from a run dialog. */
function openSettingsPage(): void {
  emit("openSettings");
}

/**
 * Closes the panel.
 *
 * Flushing the panel's pending edit belongs to `IssuePanel`: it saves on
 * unmount, so closing never discards the last keystrokes.
 */
function requestClose(): void {
  closeIssue();
}

/** Creates a direct subtask under the issue the panel is showing. */
function createSubtask(title: string): Promise<void> {
  const parent = openIssueDetail.value;
  if (!parent) {
    return Promise.resolve();
  }
  return addSubtask(parent.id, title);
}

/** Adds a comment or reply to the issue the panel is showing. */
function createComment(body: string, parentId: string | null = null): Promise<void> {
  const issue = openIssueDetail.value;
  if (!issue) {
    return Promise.resolve();
  }
  return addComment(issue.id, body, parentId);
}

/** Replaces a comment body on the issue the panel is showing. */
function updateComment(commentId: string, body: string): Promise<void> {
  const issue = openIssueDetail.value;
  if (!issue) {
    return Promise.resolve();
  }
  return editComment(issue.id, commentId, body);
}

/** Deletes a comment from the issue the panel is showing. */
function deleteComment(commentId: string): Promise<void> {
  const issue = openIssueDetail.value;
  if (!issue) {
    return Promise.resolve();
  }
  return removeComment(issue.id, commentId);
}

const searchBar = ref<InstanceType<typeof SearchBar> | null>(null);
const projectManagerOpen = ref(false);

/**
 * Project preselected by a new card.
 *
 * A board filtered to one project files new cards there; otherwise the
 * tenant's default project receives them.
 */
const createProjectId = computed(() => {
  if (filter.value.project_id.length === 1) {
    const selected = projects.value.find(
      (project) => project.id === filter.value.project_id[0],
    );
    if (selected) {
      return selected.id;
    }
  }
  return defaultProject.value?.id ?? "";
});

/**
 * Handles the board-wide shortcuts (`FR-13`, `M5-01`).
 *
 * Every shortcut yields to a focused text control, the detail panel, and any
 * handler that already consumed the event. `Escape` clears the selection;
 * the panel installs its own listener and closes itself while it is open.
 */
function onShortcut(event: KeyboardEvent): void {
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) {
    return;
  }
  const target = event.target as HTMLElement | null;
  if (target && isTypingIn(target)) {
    return;
  }
  // The panel owns the keyboard while it is open: replacing it with a creator
  // would throw away the draft the user is in the middle of writing.
  if (openIssueId.value) {
    return;
  }

  if (event.key === "Escape") {
    event.preventDefault();
    searchBar.value?.close();
    clearSelection();
    return;
  }
  if (event.key === "/") {
    event.preventDefault();
    searchBar.value?.focus();
    return;
  }
  if (event.key === "j" || event.key === "J") {
    event.preventDefault();
    moveSelection(1);
    return;
  }
  if (event.key === "k" || event.key === "K") {
    event.preventDefault();
    moveSelection(-1);
    return;
  }
  if (event.key === "Enter") {
    // A focused card already handles Enter itself; this path serves users who
    // selected a card with J/K while focus stayed on the page.
    if (isPageBody(target) && selectedIssueId.value) {
      event.preventDefault();
      openSelectedIssue();
    }
    return;
  }
  if (event.key.toLowerCase() === "c") {
    event.preventDefault();
    openTopCreator();
  }
}

/** Whether the event target is the page itself rather than a widget. */
function isPageBody(target: EventTarget | null): boolean {
  return (
    target === null ||
    target === document ||
    target === document.body ||
    target === document.documentElement
  );
}

// Keep the keyboard selection on screen as J/K walk the board.
watch(selectedIssueId, async (id) => {
  if (!id) {
    return;
  }
  await nextTick();
  const card = document.querySelector<HTMLElement>(`[data-issue-id="${id}"]`);
  card?.scrollIntoView?.({ block: "nearest" });
});

/** Whether keystrokes in this element belong to the element, not the board. */
function isTypingIn(element: HTMLElement): boolean {
  if (element.isContentEditable) {
    return true;
  }
  const tag = element.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

onMounted(() => {
  document.addEventListener("keydown", onShortcut);
});

onBeforeUnmount(() => {
  document.removeEventListener("keydown", onShortcut);
});
</script>

<template>
  <div class="board-page">
    <header class="toolbar">
      <div class="brand">
        <h1>任务看板</h1>
        <span v-if="tenantName" class="tenant">{{ tenantName }}</span>
      </div>
      <SearchBar
        ref="searchBar"
        class="toolbar-search"
        :tenant-id="tenantId"
        @open="openIssue"
      />
      <div class="layout-toggle" role="group" aria-label="视图切换">
        <button
          type="button"
          :class="{ active: layout === 'board' }"
          :aria-pressed="layout === 'board'"
          @click="setLayout('board')"
        >
          看板
        </button>
        <button
          type="button"
          :class="{ active: layout === 'table' }"
          :aria-pressed="layout === 'table'"
          @click="setLayout('table')"
        >
          表格
        </button>
      </div>
      <button type="button" class="settings-button" @click="projectManagerOpen = true">
        项目
      </button>
      <button type="button" class="settings-button" @click="emit('openSettings')">
        设置
      </button>
      <button type="button" class="primary" :disabled="readOnly" @click="openTopCreator">新建任务</button>
    </header>

    <FilterBar
      :filter="filter"
      :statuses="statuses"
      :priorities="priorities"
      :labels="labels"
      :projects="projects"
      :views="views"
      :active-view="activeViewName"
      :hidden-columns="hiddenColumns"
      :show-empty="showEmpty"
      @change-filter="setFilter"
      @apply-view="applyView"
      @save-view="saveView"
      @delete-view="deleteView"
      @toggle-column="toggleColumn"
      @set-show-empty="setShowEmpty"
    />

    <div v-if="banner" class="banner" role="alert">
      <div class="banner-text">
        <strong>{{ banner.title }}</strong>
        <span>{{ banner.detail }}</span>
      </div>
      <button type="button" :disabled="retrying" @click="retryAll">
        {{ retrying ? "重试中…" : "重试" }}
      </button>
    </div>

    <div v-if="actionError" class="action-error" role="alert">
      <span>{{ actionError }}</span>
      <button type="button" class="dismiss" aria-label="关闭提示" @click="ui.clearActionError()">×</button>
    </div>

    <div v-if="runError" class="action-error" role="alert">
      <span>{{ runError }}</span>
      <button type="button" class="dismiss" aria-label="关闭运行提示" @click="clearRunError()">×</button>
    </div>

    <div v-if="batchNotice" class="batch-notice" role="status">
      <span>{{ batchNotice }}</span>
      <button type="button" class="dismiss" aria-label="关闭批量结果" @click="ui.clearBatchNotice()">×</button>
    </div>

    <main class="board-area">
      <div v-if="isPending" class="loading" role="status" aria-live="polite">
        <span class="sr-only">正在加载任务…</span>
        <div class="skeleton-columns" aria-hidden="true">
          <div v-for="index in 4" :key="index" class="skeleton-column">
            <div class="skeleton skeleton-head" />
            <div class="skeleton skeleton-card" />
            <div class="skeleton skeleton-card short" />
          </div>
        </div>
      </div>

      <template v-else>
        <div v-if="showEmptyState" class="empty-board">
          <p class="empty-title">看板还没有任务</p>
          <p class="empty-hint">点击「新建任务」，或在任意列头的「+」创建第一条任务。</p>
          <button type="button" class="primary" @click="openTopCreator">新建任务</button>
        </div>

        <div v-if="showNoMatches" class="no-matches">
          <p class="empty-title">无匹配任务</p>
          <p class="empty-hint">当前筛选条件没有找到任务。</p>
          <button type="button" @click="clearFilter">清除筛选</button>
        </div>

        <div v-if="layout === 'board'" class="columns">
          <BoardColumn
            v-for="column in columns"
            :key="column.key"
            :column="column"
            :priorities="priorities"
            :projects="projects"
            :create-project-id="createProjectId"
            :agents="runAgents"
            :active-run-by-issue="activeRunByIssue"
            :badge-run-by-issue="badgeRunByIssue"
            :creating="ui.creatingColumn === column.key"
            :editing-id="ui.editingIssueId"
            :archiving-id="ui.archivingIssueId"
            :open-id="openIssueId"
            :selected-id="selectedIssueId"
            :creating-busy="creating"
            :saving="savingIssueId !== null"
            :archiving="archiving"
            :read-only="readOnly"
            :drag-over="dragOverColumn"
            :create-errors="createErrors"
            :edit-errors="editErrors"
            @start-create="openColumnCreator"
            @cancel-create="ui.stopCreate()"
            @create="submitCreate"
            @edit="startEdit"
            @cancel-edit="ui.stopEdit()"
            @save="submitEdit"
            @archive="(issue) => ui.requestArchive(issue.id)"
            @confirm-archive="(issue) => void submitArchive(issue).catch(() => undefined)"
            @cancel-archive="ui.cancelArchive()"
            @open="openIssue"
            @run="startRun"
            @open-settings="openSettingsPage"
            @drop="submitDrop"
            @drag-over="setDragOverColumn"
            @drag-out="setDragOverColumn(null)"
          />
        </div>

        <IssueTable
          v-else
          :issues="issues"
          :statuses="statuses"
          :priorities="priorities"
          :labels="labels"
          :projects="projects"
          :columns="tableColumns"
          :sort="tableSort"
          :grouping="tableGrouping"
          :selected-ids="selectedIssueIds"
          :keyboard-selected-id="selectedIssueId"
          :read-only="readOnly"
          :busy="batchBusy"
          @open="openIssue"
          @sort="setTableSort"
          @selection="selectRows"
          @grouping="setTableGrouping"
          @toggle-column="toggleTableColumn"
          @batch="applyBatch"
        />
      </template>
    </main>

    <!--
      Detail panel. The panel owns its draft and saves on unmount, so closing
      through any path (button, Esc, backdrop) flushes the last edit.
    -->
    <IssuePanel
      v-if="openIssueId && openIssueDetail"
      :issue="openIssueDetail"
      :statuses="statuses"
      :priorities="priorities"
      :labels="labels"
      :projects="projects"
      :subtasks="openIssueChildren"
      :subtasks-pending="openIssueChildrenPending"
      :subtasks-error="openIssueChildrenError"
      :comments="openIssueComments"
      :comments-pending="openIssueCommentsPending"
      :comments-error="openIssueCommentsError"
      :activity="openIssueActivity"
      :activity-pending="openIssueActivityPending"
      :activity-error="openIssueActivityError"
      :add-comment="createComment"
      :edit-comment="updateComment"
      :delete-comment="deleteComment"
      :read-only="readOnly"
      :archiving="archiving"
      :save="saveFields"
      :move="moveToStatus"
      :archive="submitArchive"
      :create-subtask="createSubtask"
      :create-label="addLabel"
      :rename-label="editLabel"
      :delete-label="removeLabel"
      :run-agents="runAgents"
      :runs="openIssueRuns"
      :current-run="currentRun"
      :events-for="eventsForRun"
      :load-run-events="loadRunEvents"
      :start-run="startRunForOpenIssue"
      :cancel-run="cancelRun"
      :follow-up-run="followUpRun"
      :open-settings="openSettingsPage"
      :request-close="requestClose"
    />

    <ProjectManager
      v-if="projectManagerOpen"
      :projects="projects"
      :read-only="readOnly"
      :create="addProject"
      :update="editProject"
      :remove="removeProject"
      @close="projectManagerOpen = false"
    />

    <footer class="footer">
      <span>{{ total }} 个任务</span>
      <span v-if="isRefetching">同步中…</span>
      <span v-if="readOnly" class="read-only">只读</span>
    </footer>
  </div>
</template>

<style scoped>
.board-page {
  display: flex;
  flex-direction: column;
  height: 100vh;
  min-height: 0;
  background: var(--page);
}

.toolbar {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 14px 20px;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
}

.brand {
  display: flex;
  align-items: baseline;
  gap: 12px;
  min-width: 0;
}

.toolbar-search {
  flex: 1 1 240px;
  max-width: 420px;
  margin-left: auto;
}

.layout-toggle {
  display: inline-flex;
  flex: none;
  padding: 2px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface-soft);
}

.layout-toggle button {
  padding: 5px 12px;
  border: 0;
  border-radius: 6px;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.layout-toggle button.active {
  color: var(--text);
  background: var(--surface);
  box-shadow: 0 1px 2px rgb(15 23 42 / 16%);
  font-weight: 600;
}

.settings-button {
  flex: none;
  padding: 6px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

h1 {
  margin: 0;
  color: var(--text);
  font-size: 18px;
  letter-spacing: -0.02em;
}

.tenant {
  color: var(--muted);
  font-size: 12px;
}

.primary {
  flex: none;
  padding: 7px 14px;
  border: 1px solid var(--accent);
  border-radius: 8px;
  color: #fff;
  background: var(--accent);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
  font-weight: 600;
}

.primary:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}

.banner {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 10px 20px;
  border-bottom: 1px solid var(--danger);
  background: var(--danger-soft);
}

.banner-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  color: var(--text);
  font-size: 13px;
  line-height: 1.5;
}

.banner-text span {
  color: var(--muted);
  overflow-wrap: anywhere;
}

.banner button {
  flex: none;
  padding: 5px 12px;
  border: 1px solid var(--danger);
  border-radius: 8px;
  color: var(--danger);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
  font-weight: 600;
}

.banner button:disabled {
  cursor: wait;
  opacity: 0.6;
}

.action-error {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 20px;
  border-bottom: 1px solid var(--border);
  color: var(--danger);
  background: var(--surface);
  font-size: 13px;
}

.dismiss {
  padding: 0 6px;
  border: 0;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 16px;
  line-height: 1;
}

.batch-notice {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 20px;
  border-bottom: 1px solid var(--border);
  color: var(--text);
  background: color-mix(in srgb, var(--accent) 10%, var(--surface));
  font-size: 13px;
}

.board-area {
  flex: 1;
  min-height: 0;
  padding: 16px 20px;
  overflow: auto;
}

.loading {
  padding: 8px 0;
}

/* Screen readers announce the live region; sighted users get the skeleton. */
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  margin: -1px;
  padding: 0;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
}

.skeleton-columns {
  display: flex;
  gap: 14px;
}

.skeleton-column {
  display: grid;
  align-content: start;
  gap: 10px;
  min-width: 280px;
  padding: 12px;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface-soft);
}

.skeleton {
  border-radius: 8px;
  background: linear-gradient(90deg, var(--border) 25%, var(--surface) 50%, var(--border) 75%);
  background-size: 200% 100%;
  animation: shimmer 1.4s ease-in-out infinite;
}

.skeleton-head {
  height: 22px;
}

.skeleton-card {
  height: 72px;
}

.skeleton-card.short {
  height: 52px;
}

@keyframes shimmer {
  from {
    background-position: 100% 0;
  }
  to {
    background-position: -100% 0;
  }
}

.empty-board {
  max-width: 420px;
  margin: 0 auto 20px;
  padding: 24px;
  border: 1px dashed var(--border);
  border-radius: 16px;
  background: var(--surface);
  text-align: center;
}

.no-matches {
  max-width: 420px;
  margin: 0 auto 20px;
  padding: 20px;
  border: 1px solid var(--border);
  border-radius: 16px;
  background: var(--surface);
  text-align: center;
}

.no-matches button {
  padding: 6px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}

.empty-title {
  margin: 0 0 8px;
  color: var(--text);
  font-size: 16px;
  font-weight: 700;
}

.empty-hint {
  margin: 0 0 16px;
  color: var(--muted);
  font-size: 13px;
  line-height: 1.6;
}

.columns {
  display: flex;
  height: 100%;
  align-items: stretch;
  gap: 14px;
  /* The request asks for horizontal-only scrolling; wide boards pan aside. */
  min-width: min-content;
}

.issue-panel-placeholder {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 20px;
  border-top: 1px solid var(--border);
  color: var(--muted);
  background: var(--surface);
  font-size: 13px;
}

.issue-panel-placeholder p {
  margin: 0;
}

.issue-panel-placeholder button {
  padding: 4px 12px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.footer {
  display: flex;
  flex: none;
  gap: 12px;
  padding: 6px 20px;
  border-top: 1px solid var(--border);
  color: var(--muted);
  background: var(--surface);
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.read-only {
  color: var(--danger);
}

@media (max-width: 700px) {
  .toolbar,
  .banner,
  .action-error,
  .footer {
    padding-right: 16px;
    padding-left: 16px;
  }

  .board-area {
    padding: 12px 16px;
  }
}
</style>
