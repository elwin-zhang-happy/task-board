<script setup lang="ts">
import { computed, ref, watch } from "vue";

import type { BatchPatch } from "../../api/issues";
import type {
  Issue,
  Label,
  Project,
  StatusDefinition,
} from "../../api/schemas";
import { isOverdue } from "./boardGroups";
import {
  TABLE_COLUMNS,
  flattenGroups,
  formatDate,
  groupIssues,
  selectionRange,
  type TableColumn,
  type TableColumnKey,
  type TableGrouping,
  type TableSort,
} from "../../shared/issueTable";
import { priorityDisplay } from "../../shared/priority";

const props = defineProps<{
  /** Issues in the order the backend returned them. */
  issues: readonly Issue[];
  /** Workflow statuses, used for names, colors, and grouping. */
  statuses: readonly StatusDefinition[];
  /** Accepted priority keys, in display order. */
  priorities: readonly string[];
  /** Labels available for filtering and batch tagging. */
  labels: readonly Label[];
  /** Projects available for grouping. */
  projects: readonly Project[];
  /** Visible columns, in canonical header order. */
  columns: readonly TableColumnKey[];
  /** Active server-side sort. */
  sort: TableSort;
  /** Row grouping choice. */
  grouping: TableGrouping;
  /** Checked issue ids. */
  selectedIds: readonly string[];
  /** Issue highlighted by `J`/`K`, or `null`. */
  keyboardSelectedId?: string | null;
  /** Disables writes when the backend is unreachable. */
  readOnly?: boolean;
  /** Disables batch controls while a request runs. */
  busy?: boolean;
}>();

const emit = defineEmits<{
  open: [issue: Issue];
  sort: [key: NonNullable<TableColumn["sortable"]>];
  selection: [ids: string[], anchor: string | null];
  grouping: [grouping: TableGrouping];
  toggleColumn: [key: TableColumnKey];
  batch: [ids: string[], patch: BatchPatch];
}>();

const selected = computed(() => new Set(props.selectedIds));
const groups = computed(() =>
  groupIssues(
    props.issues,
    props.grouping,
    props.statuses,
    props.priorities,
    props.projects,
  ),
);
/** Row order on screen; Shift selection walks this list. */
const orderedIds = computed(() => flattenGroups(groups.value).map((issue) => issue.id));
const visibleColumns = computed(() =>
  TABLE_COLUMNS.filter((column) => props.columns.includes(column.key)),
);
const columnCount = computed(() => visibleColumns.value.length + 1);
const allSelected = computed(
  () =>
    orderedIds.value.length > 0 &&
    orderedIds.value.every((id) => selected.value.has(id)),
);
const statusMap = computed(
  () => new Map(props.statuses.map((status) => [status.key, status])),
);

const batchLabelIds = ref<string[]>([]);
const pendingArchive = ref(false);
/** Anchor row for Shift range selection; kept while the table is mounted. */
const anchorId = ref<string | null>(null);

// A different selection starts a fresh batch toolbar.
watch(
  () => props.selectedIds.slice().sort().join("|"),
  () => {
    pendingArchive.value = false;
    batchLabelIds.value = batchLabelIds.value.filter((id) =>
      props.labels.some((label) => label.id === id),
    );
  },
);

function isSelected(id: string): boolean {
  return selected.value.has(id);
}

/**
 * Handles a row checkbox.
 *
 * Shift-click extends from the last clicked row; a plain click toggles one row
 * and becomes the new anchor.
 */
function onRowSelect(id: string, event: MouseEvent): void {
  const next = new Set(props.selectedIds);
  if (event.shiftKey) {
    for (const candidate of selectionRange(orderedIds.value, anchorId.value, id)) {
      next.add(candidate);
    }
  } else if (next.has(id)) {
    next.delete(id);
  } else {
    next.add(id);
  }
  anchorId.value = id;
  emit("selection", [...next], id);
}

/** Selects every rendered row, or clears the selection when all are checked. */
function onSelectAll(): void {
  if (allSelected.value) {
    emit("selection", [], null);
    return;
  }
  const ids = [...orderedIds.value];
  emit("selection", ids, ids.length > 0 ? ids[ids.length - 1] : null);
}

function sortableOf(column: TableColumn): NonNullable<TableColumn["sortable"]> | null {
  return column.sortable;
}

function onHeader(column: TableColumn): void {
  if (column.sortable) {
    emit("sort", column.sortable);
  }
}

function ariaSort(column: TableColumn): "ascending" | "descending" | "none" {
  if (!column.sortable || props.sort.key !== column.sortable) {
    return "none";
  }
  return props.sort.order === "asc" ? "ascending" : "descending";
}

function onGroupingChange(event: Event): void {
  emit("grouping", (event.target as HTMLSelectElement).value as TableGrouping);
}

function statusName(key: string): string {
  return statusMap.value.get(key)?.name ?? key;
}

function statusColor(key: string): string {
  return statusMap.value.get(key)?.color ?? "#94a3b8";
}

function emitBatch(patch: BatchPatch): void {
  if (props.selectedIds.length === 0) {
    return;
  }
  emit("batch", [...props.selectedIds], patch);
}

function applyStatus(event: Event): void {
  const select = event.target as HTMLSelectElement;
  const value = select.value;
  select.value = "";
  if (value) {
    emitBatch({ status: value });
  }
}

function applyPriority(event: Event): void {
  const select = event.target as HTMLSelectElement;
  const value = select.value;
  select.value = "";
  if (value) {
    emitBatch({ priority: value });
  }
}

/** Replaces the label set of every selected issue. */
function applyLabels(): void {
  emitBatch({ label_ids: [...batchLabelIds.value] });
}

/** Archives the selection on the second click. */
function archiveSelection(): void {
  if (!pendingArchive.value) {
    pendingArchive.value = true;
    return;
  }
  pendingArchive.value = false;
  emitBatch({ archive: true });
}

function clearSelection(): void {
  emit("selection", [], null);
}
</script>

<template>
  <section class="table-view" aria-label="任务表格">
    <div class="table-toolbar">
      <span class="count">{{ issues.length }} 个任务</span>

      <label class="control">
        分组
        <select :value="grouping" @change="onGroupingChange">
          <option value="none">不分组</option>
          <option value="status">按状态</option>
          <option value="priority">按优先级</option>
          <option value="project">按项目</option>
        </select>
      </label>

      <details class="column-menu">
        <summary>列</summary>
        <div class="column-list">
          <label v-for="column in TABLE_COLUMNS" :key="column.key" class="column-option">
            <input
              type="checkbox"
              :checked="columns.includes(column.key)"
              :disabled="columns.length === 1 && columns.includes(column.key)"
              @change="emit('toggleColumn', column.key)"
            />
            {{ column.label }}
          </label>
        </div>
      </details>
    </div>

    <div v-if="selectedIds.length > 0" class="batch-bar" role="status">
      <span class="selected-count">已选 {{ selectedIds.length }} 项</span>

      <select
        class="batch-select"
        :disabled="busy || readOnly"
        aria-label="批量修改状态"
        @change="applyStatus"
      >
        <option value="">状态…</option>
        <option v-for="status in statuses" :key="status.key" :value="status.key">
          {{ status.name }}
        </option>
      </select>

      <select
        class="batch-select"
        :disabled="busy || readOnly"
        aria-label="批量修改优先级"
        @change="applyPriority"
      >
        <option value="">优先级…</option>
        <option v-for="priority in priorities" :key="priority" :value="priority">
          {{ priorityDisplay(priority).label }}
        </option>
      </select>

      <details class="batch-labels">
        <summary>标签…</summary>
        <div class="label-menu">
          <p class="label-hint">将替换所选任务的全部标签</p>
          <label v-for="label in labels" :key="label.id" class="label-option">
            <input v-model="batchLabelIds" type="checkbox" :value="label.id" />
            <span class="label-dot" :style="{ background: label.color }"></span>
            {{ label.name }}
          </label>
          <p v-if="labels.length === 0" class="label-hint">还没有标签。</p>
          <button
            type="button"
            class="apply"
            :disabled="busy || readOnly"
            @click="applyLabels"
          >
            应用标签
          </button>
        </div>
      </details>

      <button
        type="button"
        class="danger"
        :disabled="busy || readOnly"
        @click="archiveSelection"
      >
        {{ pendingArchive ? "确认归档" : "归档" }}
      </button>

      <button type="button" class="link" :disabled="busy" @click="clearSelection">
        清除选择
      </button>
    </div>

    <div class="table-scroll">
      <table>
        <thead>
          <tr>
            <th class="check-cell" scope="col">
              <input
                type="checkbox"
                :checked="allSelected"
                :disabled="issues.length === 0"
                aria-label="全选可见任务"
                @change="onSelectAll"
              />
            </th>
            <th
              v-for="column in visibleColumns"
              :key="column.key"
              scope="col"
              :aria-sort="ariaSort(column)"
              :class="{ sortable: column.sortable !== null }"
            >
              <button
                v-if="sortableOf(column)"
                type="button"
                class="sort-button"
                @click="onHeader(column)"
              >
                {{ column.label }}
                <span
                  v-if="sort.key === column.sortable"
                  class="sort-indicator"
                  aria-hidden="true"
                >
                  {{ sort.order === "asc" ? "▲" : "▼" }}
                </span>
              </button>
              <span v-else>{{ column.label }}</span>
            </th>
          </tr>
        </thead>

        <tbody v-for="group in groups" :key="group.key">
          <tr v-if="grouping !== 'none'" class="group-row">
            <td :colspan="columnCount">
              <span class="group-label">{{ group.label }}</span>
              <span class="group-count">{{ group.issues.length }}</span>
            </td>
          </tr>
          <tr
            v-for="issue in group.issues"
            :key="issue.id"
            :data-issue-id="issue.id"
            class="issue-row"
            :class="{
              selected: isSelected(issue.id),
              'kb-selected': keyboardSelectedId === issue.id,
            }"
            @click="emit('open', issue)"
          >
            <td class="check-cell" @click.stop>
              <input
                type="checkbox"
                :checked="isSelected(issue.id)"
                :aria-label="`选择任务：${issue.title}`"
                @click.stop="onRowSelect(issue.id, $event)"
              />
            </td>
            <td v-for="column in visibleColumns" :key="column.key" class="cell">
              <template v-if="column.key === 'title'">
                <span class="issue-number">#{{ issue.number }}</span>
                <span class="issue-title" :title="issue.title">{{ issue.title }}</span>
              </template>

              <template v-else-if="column.key === 'status'">
                <span class="status">
                  <span
                    class="status-dot"
                    :style="{ background: statusColor(issue.status) }"
                  ></span>
                  {{ statusName(issue.status) }}
                </span>
              </template>

              <template v-else-if="column.key === 'project'">
                <span v-if="issue.project.name" class="label-chip">
                  <span
                    class="label-dot"
                    :style="{ background: issue.project.color }"
                  ></span>
                  {{ issue.project.name }}
                </span>
                <span v-else class="muted">—</span>
              </template>

              <template v-else-if="column.key === 'priority'">
                <span :style="{ color: priorityDisplay(issue.priority).color }">
                  {{ priorityDisplay(issue.priority).label }}
                </span>
              </template>

              <template v-else-if="column.key === 'labels'">
                <span v-if="issue.labels.length === 0" class="muted">—</span>
                <template v-else>
                  <span
                    v-for="label in issue.labels"
                    :key="label.id"
                    class="label-chip"
                  >
                    <span class="label-dot" :style="{ background: label.color }"></span>
                    {{ label.name }}
                  </span>
                </template>
              </template>

              <template v-else-if="column.key === 'due_date'">
                <span
                  v-if="issue.due_date"
                  :class="{ overdue: isOverdue(issue.due_date) }"
                >
                  {{ issue.due_date }}
                </span>
                <span v-else class="muted">—</span>
              </template>

              <template v-else-if="column.key === 'created_at'">
                <span class="muted">{{ formatDate(issue.created_at) }}</span>
              </template>
            </td>
          </tr>
        </tbody>

        <tbody v-if="issues.length === 0">
          <tr>
            <td :colspan="columnCount" class="empty">没有可显示的任务。</td>
          </tr>
        </tbody>
      </table>
    </div>
  </section>
</template>

<style scoped>
.table-view {
  display: flex;
  flex-direction: column;
  min-height: 0;
  gap: 10px;
}

.table-toolbar,
.batch-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 10px;
}

.table-toolbar {
  color: var(--muted);
  font-size: 12px;
}

.count {
  font-variant-numeric: tabular-nums;
}

.control {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.control select,
.batch-select {
  padding: 4px 8px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 12px;
}

.column-menu,
.batch-labels {
  position: relative;
}

.column-menu summary,
.batch-labels summary {
  padding: 4px 9px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font-size: 12px;
  list-style: none;
}

.column-menu summary::-webkit-details-marker,
.batch-labels summary::-webkit-details-marker {
  display: none;
}

.column-list,
.label-menu {
  position: absolute;
  z-index: 5;
  top: calc(100% + 6px);
  left: 0;
  display: flex;
  min-width: 170px;
  flex-direction: column;
  gap: 6px;
  padding: 10px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface);
  box-shadow: 0 10px 30px rgb(15 23 42 / 18%);
}

.column-option,
.label-option {
  display: flex;
  align-items: center;
  gap: 7px;
  color: var(--text);
  font-size: 12px;
  white-space: nowrap;
}

.batch-bar {
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface);
}

.selected-count {
  color: var(--text);
  font-size: 12px;
  font-weight: 700;
}

.batch-bar .danger {
  padding: 5px 11px;
  border: 1px solid var(--danger);
  border-radius: 7px;
  color: var(--danger);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.batch-bar .link {
  padding: 5px 8px;
  border: 0;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.batch-bar button:disabled,
.batch-select:disabled,
.label-menu .apply:disabled {
  cursor: not-allowed;
  opacity: 0.55;
}

.label-hint {
  max-width: 190px;
  margin: 0;
  color: var(--muted);
  font-size: 11px;
  line-height: 1.4;
}

.label-menu .apply {
  padding: 5px 10px;
  border: 1px solid var(--accent);
  border-radius: 7px;
  color: #fff;
  background: var(--accent);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.label-dot {
  display: inline-block;
  width: 8px;
  height: 8px;
  flex: none;
  border-radius: 50%;
}

.table-scroll {
  flex: 1;
  min-height: 0;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: 12px;
  background: var(--surface);
}

table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}

thead th {
  position: sticky;
  top: 0;
  z-index: 1;
  padding: 9px 12px;
  border-bottom: 1px solid var(--border);
  color: var(--muted);
  background: var(--surface-soft);
  font-weight: 600;
  text-align: left;
  white-space: nowrap;
}

th.sortable {
  padding: 0;
}

.sort-button {
  display: inline-flex;
  width: 100%;
  align-items: center;
  gap: 4px;
  padding: 9px 12px;
  border: 0;
  color: inherit;
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-weight: 600;
  text-align: left;
}

.sort-indicator {
  color: var(--accent);
  font-size: 9px;
}

.check-cell {
  width: 36px;
  padding: 8px 10px;
}

tbody td {
  padding: 8px 12px;
  border-bottom: 1px solid var(--border);
}

.issue-row {
  cursor: pointer;
}

.issue-row:hover td {
  background: var(--surface-soft);
}

.issue-row.selected td {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}

.issue-row.kb-selected td {
  box-shadow: inset 0 0 0 2px color-mix(in srgb, var(--accent) 55%, transparent);
}

.issue-number {
  margin-right: 8px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}

.issue-title {
  color: var(--text);
  font-weight: 600;
}

.status {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.status-dot {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 50%;
}

.label-chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  margin-right: 8px;
  padding: 1px 7px;
  border: 1px solid var(--border);
  border-radius: 999px;
  color: var(--text);
  background: var(--surface-soft);
  font-size: 11px;
  white-space: nowrap;
}

.overdue {
  color: var(--danger);
  font-weight: 600;
}

.muted {
  color: var(--muted);
}

.group-row td {
  padding: 7px 12px;
  background: var(--surface-soft);
}

.group-label {
  color: var(--text);
  font-weight: 700;
}

.group-count {
  margin-left: 8px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}

.empty {
  padding: 28px 12px;
  color: var(--muted);
  text-align: center;
}
</style>
