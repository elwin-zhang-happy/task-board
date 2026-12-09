<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useDraggable } from "vue-draggable-plus";

import IssueCard from "./IssueCard.vue";
import IssueCreator from "./IssueCreator.vue";
import type { BoardColumn } from "./boardGroups";
import type { BoardDrop } from "./boardDrops";
import type { Agent, Issue, Project, Run } from "../../api/schemas";

const props = defineProps<{
  column: BoardColumn;
  /** Accepted priority keys, passed through to the card editor. */
  priorities: readonly string[];
  /** Projects offered by the inline creator. */
  projects: readonly Project[];
  /** Project preselected by the board for a new card. */
  createProjectId?: string;
  /** Enabled agents offered by a card's run dialog. */
  agents: readonly Agent[];
  /** Active run per issue, used to disable the run trigger. */
  activeRunByIssue: ReadonlyMap<string, Run>;
  /** Newest run per issue, including terminal states, used for the badge. */
  badgeRunByIssue: ReadonlyMap<string, Run>;
  /** Whether this column's inline creator is open. */
  creating: boolean;
  /** Issue id currently being edited inline, or `null`. */
  editingId: string | null;
  /** Issue id awaiting archive confirmation. */
  archivingId: string | null;
  /** Issue id with a detail panel open, shown as the active card. */
  openId: string | null;
  /** Issue id highlighted by `J`/`K`, or `null`. */
  selectedId: string | null;
  /** Whether a create request is in flight. */
  creatingBusy: boolean;
  /** Whether a save request is in flight. */
  saving: boolean;
  /** Whether an archive request is in flight. */
  archiving: boolean;
  /** Whether the board is read-only because the API is unavailable. */
  readOnly: boolean;
  /** Status key a dragged card is hovering over, or `null`. */
  dragOver: string | null;
  /** Field errors from the last rejected create in this column. */
  createErrors: Record<string, string>;
  /** Field errors from the last rejected save in this column. */
  editErrors: Record<string, string>;
}>();

const emit = defineEmits<{
  startCreate: [columnKey: string];
  cancelCreate: [];
  create: [columnKey: string, title: string, projectId: string];
  edit: [issue: Issue];
  cancelEdit: [];
  save: [
    issue: Issue,
    patch: { title: string; priority: string; due_date: string | null },
  ];
  archive: [issue: Issue];
  confirmArchive: [issue: Issue];
  cancelArchive: [];
  open: [issue: Issue];
  run: [issue: Issue, agentId: string];
  openSettings: [];
  drop: [drop: BoardDrop];
  dragOver: [columnKey: string];
  dragOut: [];
}>();

const list = ref<HTMLElement | null>(null);

/**
 * The list the drag library sorts, kept apart from `column.issues`.
 *
 * `column.issues` is derived server state and must not be mutated; dragging
 * writes into this copy and the watch rebuilds it when the cache changes.
 * `onEnd` reads the drop position off the event's `data-issue-id` and
 * `newDraggableIndex`, because `vue-draggable-plus` has already restored the
 * source DOM by then.
 */
const items = ref<Issue[]>([]);

watch(
  () => props.column.issues,
  (issues) => {
    items.value = [...issues];
  },
  { immediate: true, deep: true },
);

/** Marks this column as the drag target while a card is over it. */
function noteDragOver(): void {
  emit("dragOver", props.column.key);
}

useDraggable(list, items, {
  // The card is the dragged element and the drop target. SortableJS moves the
  // dragged element itself, so its DOM parent must be the list container —
  // hence no per-card wrapper element.
  draggable: "article.card",
  // The whole card is the drag handle: people grab the card, not a tiny grip.
  // A press that never moves stays a click, so opening the panel still works —
  // SortableJS reports `onEnd` only after the pointer has actually moved.
  // Interactive controls are excluded so their own presses stay clicks.
  filter: "button, input, select, textarea, a",
  preventOnFilter: false,
  group: { name: "board", pull: true, put: true },
  // Native HTML5 drags cannot cross the Tauri WebView's nested DOM reliably,
  // so the fallback (pointer emulation) is used everywhere.
  forceFallback: true,
  fallbackOnBody: true,
  animation: 150,
  ghostClass: "drag-ghost",
  chosenClass: "drag-chosen",
  onMove: () => {
    noteDragOver();
    // SortableJS cancels the drop unless the callback returns something other
    // than `false`; a bare `emit` returns `undefined`, which it treats as false.
    return true;
  },
  onEnd: (event) => {
    settleDrag();
    const dragged = event.item;
    const issueId = dragged?.getAttribute("data-issue-id") ?? "";
    const toStatus = (event.to as HTMLElement | null)?.dataset.status ?? props.column.key;
    // `vue-draggable-plus` restores the dragged node into its source list
    // before this callback runs. When the card moved to another column, the
    // cache update renders it there while this stale node stays here — the card
    // would appear in both lists until a reload. Remove the source copy; the
    // target column renders its own node from the updated cache.
    if (dragged && toStatus !== props.column.key) {
      dragged.remove();
    }

    // A cancelled or empty drag reports no target index; not a move.
    const index = event.newDraggableIndex;
    if (dragged == null || index == null) {
      return;
    }
    emit("drop", {
      issueId,
      // `from`/`to` are the list containers, which carry the status key.
      fromStatus: (event.from as HTMLElement | null)?.dataset.status ?? props.column.key,
      toStatus,
      newIndex: index,
    });
  },
});

/** Whether a card is currently hovering this column. */
const isDragTarget = computed(() => props.dragOver === props.column.key);

/** Whether this column renders the empty drop zone. */
const isEmpty = computed(() => props.column.count === 0 && !props.creating);

/**
 * Guards the card's open action against a drag.
 *
 * A pointer drag ends with a `click` on the card, and SortableJS only suppresses
 * that click when `preventOnFilter` fires. Without this, dropping a card would
 * also open its detail panel; suppressing for a beat after `end` is cheap and
 * cannot misfire for a real click, which never follows a drag.
 */
let dragEndedAt = 0;

/** Emits a drag event and remembers when the drag stopped. */
function settleDrag(): void {
  dragEndedAt = performance.now();
  emit("dragOut");
}

/** Opens a card unless the click is the tail of a drag. */
function openCard(issue: Issue): void {
  if (performance.now() - dragEndedAt < 250) {
    return;
  }
  emit("open", issue);
}

/** Field errors to show for one issue's inline editor. */
function errorsFor(issueId: string): Record<string, string> {
  return props.editingId === issueId ? props.editErrors : {};
}
</script>

<template>
  <section
    class="column"
    :class="{ 'drop-target': isDragTarget }"
    :aria-label="column.name"
    :data-status="column.key"
  >
    <header class="column-head" :style="{ borderTopColor: column.color }">
      <span class="column-name">{{ column.name }}</span>
      <span class="count" :aria-label="`${column.count} 个任务`">{{ column.count }}</span>
      <button
        type="button"
        class="add"
        :aria-label="`在${column.name}新建任务`"
        title="新建任务"
        :disabled="creating || creatingBusy || readOnly"
        @click="emit('startCreate', column.key)"
      >
        +
      </button>
    </header>

    <IssueCreator
      v-if="creating"
      :status="column.key"
      :projects="projects"
      :project-id="createProjectId"
      :saving="creatingBusy"
      :server-errors="createErrors"
      @create="(title, projectId) => emit('create', column.key, title, projectId)"
      @cancel="emit('cancelCreate')"
    />

    <div ref="list" class="column-body" :data-status="column.key">
      <div v-if="isEmpty" class="empty">
        <p class="empty-label">暂无任务</p>
        <p class="empty-hint">可拖放到此列</p>
      </div>

      <template v-for="issue in items" :key="issue.id">
        <IssueCard
          :issue="issue"
          :data-issue-id="issue.id"
          :priorities="priorities"
          :agents="agents"
          :active-run="activeRunByIssue.get(issue.id)"
          :badge-run="badgeRunByIssue.get(issue.id)"
          :editing="editingId === issue.id"
          :busy="archiving && archivingId === issue.id"
          :saving="saving && editingId === issue.id"
          :server-errors="errorsFor(issue.id)"
          :class="{ active: openId === issue.id, selected: selectedId === issue.id }"
          @open="(target) => openCard(target)"
          @edit="(target) => emit('edit', target)"
          @run="(target, agentId) => emit('run', target, agentId)"
          @open-settings="emit('openSettings')"
          @cancel-edit="emit('cancelEdit')"
          @save="(target, patch) => emit('save', target, patch)"
          @archive="(target) => emit('archive', target)"
        />

        <!--
          The confirmation stays outside the sortable list: a non-draggable
          sibling would count towards SortableJS's sibling-based index.
        -->
        <div
          v-if="archivingId === issue.id"
          class="confirm"
          role="alertdialog"
          :aria-label="`确认归档 ${issue.title}`"
        >
          <p>归档「{{ issue.title }}」？归档后不再出现在看板。</p>
          <div class="confirm-actions">
            <button type="button" class="danger" :disabled="archiving" @click="emit('confirmArchive', issue)">
              {{ archiving ? "归档中…" : "确认归档" }}
            </button>
            <button type="button" :disabled="archiving" @click="emit('cancelArchive')">取消</button>
          </div>
        </div>
      </template>
    </div>
  </section>
</template>

<style scoped>
.column {
  display: flex;
  flex-direction: column;
  flex: 1 1 280px;
  min-width: 280px;
  max-width: 360px;
  max-height: 100%;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface-soft);
  overflow: hidden;
  transition: background 120ms ease, border-color 120ms ease;
}

.column.drop-target {
  border-color: var(--accent);
  background: color-mix(in srgb, var(--accent) 8%, var(--surface-soft));
}

.column-head {
  display: flex;
  flex: none;
  align-items: center;
  gap: 8px;
  padding: 10px 12px;
  border-top: 3px solid;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
}

.column-name {
  flex: 1;
  color: var(--text);
  font-size: 13px;
  font-weight: 700;
}

.count {
  min-width: 22px;
  padding: 1px 7px;
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  text-align: center;
}

.add {
  width: 24px;
  height: 24px;
  padding: 0;
  border: 1px solid var(--border);
  border-radius: 6px;
  color: var(--muted);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 15px;
  line-height: 1;
}

.add:hover:not(:disabled) {
  border-color: var(--accent);
  color: var(--accent);
}

.add:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}

.column-body {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 8px;
  padding: 10px;
  overflow-y: auto;
  min-height: 72px;
}

/* The card is the only sortable child of the list; highlight the open one. */
.column-body :deep(.card.selected) {
  border-color: var(--accent);
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 35%, transparent);
}

.column-body :deep(.card.active) {
  border-color: var(--accent);
}

.empty {
  padding: 18px 8px;
  border: 1px dashed var(--border);
  border-radius: 10px;
  color: var(--muted);
  text-align: center;
}

.empty-label {
  margin: 0;
  font-size: 12px;
}

.empty-hint {
  margin: 4px 0 0;
  font-size: 11px;
  opacity: 0.75;
}

/* SortableJS injects its own class names; they are styled here, not scoped. */
:deep(.drag-ghost) {
  border-style: dashed !important;
  border-color: var(--accent) !important;
  background: var(--surface-soft) !important;
  opacity: 0.55;
}

:deep(.drag-chosen) {
  border-color: var(--accent) !important;
  box-shadow: 0 6px 18px rgb(15 23 42 / 18%);
}

.confirm {
  padding: 10px;
  border: 1px solid var(--danger);
  border-radius: 10px;
  background: var(--danger-soft);
}

.confirm p {
  margin: 0 0 8px;
  color: var(--text);
  font-size: 12px;
  line-height: 1.5;
}

.confirm-actions {
  display: flex;
  gap: 8px;
}

.confirm-actions button {
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 6px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.confirm-actions .danger {
  border-color: var(--danger);
  color: #fff;
  background: var(--danger);
  font-weight: 600;
}

.confirm-actions button:disabled {
  cursor: wait;
  opacity: 0.6;
}
</style>
