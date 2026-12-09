<script setup lang="ts">
import { computed, ref } from "vue";

import type { Label, Project, StatusDefinition } from "../../api/schemas";
import {
  isFilterActive,
  MAX_KEYWORD_LENGTH,
  toggleFilterValue,
  type BoardFilter,
  type FilterListField,
} from "../../shared/boardFilters";
import { canHideColumn, MIN_VISIBLE_COLUMNS, type SavedView } from "../../shared/boardViews";
import { priorityDisplay } from "../../shared/priority";

const props = defineProps<{
  /** Active filter. */
  filter: BoardFilter;
  /** Workflow statuses, used for the status filter and column visibility. */
  statuses: readonly StatusDefinition[];
  /** Accepted priority keys. */
  priorities: readonly string[];
  /** Labels available for filtering. */
  labels: readonly Label[];
  /** Projects available for filtering. */
  projects: readonly Project[];
  /** Built-in and user-saved views. */
  views: readonly SavedView[];
  /** Name of the view matching the current state, or `null` when custom. */
  activeView: string | null;
  /** Hidden status keys. */
  hiddenColumns: readonly string[];
  /** Whether columns without issues are rendered. */
  showEmpty: boolean;
}>();

const emit = defineEmits<{
  changeFilter: [filter: BoardFilter];
  applyView: [name: string];
  saveView: [name: string];
  deleteView: [name: string];
  toggleColumn: [key: string];
  setShowEmpty: [value: boolean];
}>();

/** Name form visibility for "保存视图". */
const saving = ref(false);
const draftName = ref("");
const saveError = ref("");

/** Number of active conditions, shown on the bar. */
const activeCount = computed(() => {
  const selected =
    props.filter.status.length +
    props.filter.priority.length +
    props.filter.label_id.length +
    props.filter.project_id.length;
  return selected + (props.filter.q.trim() ? 1 : 0);
});

const canClear = computed(() => isFilterActive(props.filter));

const selectedView = computed(() =>
  props.views.find((view) => view.name === props.activeView),
);

const canDeleteView = computed(
  () => selectedView.value !== undefined && !selectedView.value.builtin,
);

const statusNames = computed(
  () => new Map(props.statuses.map((status) => [status.key, status.name])),
);

const labelNames = computed(
  () => new Map(props.labels.map((label) => [label.id, label.name])),
);

const statusChips = computed(() =>
  props.filter.status.map((key) => ({
    field: "status" as const,
    value: key,
    label: statusNames.value.get(key) ?? key,
    color: props.statuses.find((status) => status.key === key)?.color,
  })),
);

const priorityChips = computed(() =>
  props.filter.priority.map((key) => ({
    field: "priority" as const,
    value: key,
    label: priorityDisplay(key).label,
    color: priorityDisplay(key).color,
  })),
);

const labelChips = computed(() =>
  props.filter.label_id.map((id) => ({
    field: "label_id" as const,
    value: id,
    label: labelNames.value.get(id) ?? id,
    color: props.labels.find((label) => label.id === id)?.color,
  })),
);

const projectNames = computed(
  () => new Map(props.projects.map((project) => [project.id, project.name])),
);

const projectChips = computed(() =>
  props.filter.project_id.map((id) => ({
    field: "project_id" as const,
    value: id,
    label: projectNames.value.get(id) ?? id,
    color: props.projects.find((project) => project.id === id)?.color,
  })),
);

const chips = computed(() => [
  ...statusChips.value,
  ...priorityChips.value,
  ...labelChips.value,
  ...projectChips.value,
]);

function toggle(field: FilterListField, value: string): void {
  emit("changeFilter", toggleFilterValue(props.filter, field, value));
}

function removeChip(chip: { field: FilterListField; value: string }): void {
  toggle(chip.field, chip.value);
}

function setKeyword(event: Event): void {
  emit("changeFilter", {
    ...props.filter,
    q: (event.target as HTMLInputElement).value,
  });
}

function clearKeyword(): void {
  emit("changeFilter", { ...props.filter, q: "" });
}

function clearAll(): void {
  emit("changeFilter", { status: [], priority: [], label_id: [], project_id: [], q: "" });
}

function onViewChange(event: Event): void {
  const name = (event.target as HTMLSelectElement).value;
  if (name) {
    emit("applyView", name);
  }
}

function removeSelectedView(): void {
  if (selectedView.value && !selectedView.value.builtin) {
    emit("deleteView", selectedView.value.name);
  }
}

function startSave(): void {
  saving.value = true;
  saveError.value = "";
  draftName.value = selectedView.value && !selectedView.value.builtin
    ? selectedView.value.name
    : "";
}

function submitSave(): void {
  const name = draftName.value.trim();
  if (!name) {
    saveError.value = "请输入视图名称";
    return;
  }
  if (props.views.some((view) => view.builtin && view.name === name)) {
    saveError.value = "该名称已被内置视图使用";
    return;
  }
  // Saving under an existing user view's name updates that view.
  emit("saveView", name);
  saving.value = false;
}

function cancelSave(): void {
  saving.value = false;
  saveError.value = "";
}

/** Columns left visible when the user has unchecked every hidden one. */
function columnDisabled(key: string): boolean {
  return (
    !props.hiddenColumns.includes(key) &&
    !canHideColumn(props.hiddenColumns, props.statuses.map((status) => status.key), key)
  );
}

function toggleColumn(key: string): void {
  emit("toggleColumn", key);
}

function setShowEmpty(event: Event): void {
  emit("setShowEmpty", (event.target as HTMLInputElement).checked);
}

/** Opening one dropdown closes the others so they never overlap. */
function closeOtherMenus(event: Event): void {
  const target = event.target as HTMLDetailsElement;
  if (!target.open) {
    return;
  }
  const bar = target.closest(".filter-bar");
  for (const menu of bar?.querySelectorAll<HTMLDetailsElement>("details[open]") ?? []) {
    if (menu !== target) {
      menu.open = false;
    }
  }
}
</script>

<template>
  <div class="filter-bar">
    <div class="filter-row">
      <span class="filter-title">
        筛选<span v-if="activeCount > 0" class="count">{{ activeCount }}</span>
      </span>

      <details class="filter-menu" @toggle="closeOtherMenus">
        <summary>
          状态
          <span v-if="filter.status.length > 0" class="menu-count">{{ filter.status.length }}</span>
        </summary>
        <div class="menu">
          <label v-for="status in statuses" :key="status.key" class="option">
            <input
              type="checkbox"
              :aria-label="`状态：${status.name}`"
              :checked="filter.status.includes(status.key)"
              @change="toggle('status', status.key)"
            />
            <span class="dot" :style="{ background: status.color }" />
            {{ status.name }}
          </label>
          <p v-if="statuses.length === 0" class="hint">状态尚未加载</p>
        </div>
      </details>

      <details class="filter-menu" @toggle="closeOtherMenus">
        <summary>
          优先级
          <span v-if="filter.priority.length > 0" class="menu-count">{{ filter.priority.length }}</span>
        </summary>
        <div class="menu">
          <label v-for="priority in priorities" :key="priority" class="option">
            <input
              type="checkbox"
              :aria-label="`优先级：${priority}`"
              :checked="filter.priority.includes(priority)"
              @change="toggle('priority', priority)"
            />
            <span class="dot" :style="{ background: priorityDisplay(priority).color }" />
            {{ priorityDisplay(priority).label }}
          </label>
        </div>
      </details>

      <details class="filter-menu" @toggle="closeOtherMenus">
        <summary>
          项目
          <span v-if="filter.project_id.length > 0" class="menu-count">{{ filter.project_id.length }}</span>
        </summary>
        <div class="menu">
          <label v-for="project in projects" :key="project.id" class="option">
            <input
              type="checkbox"
              :aria-label="`项目：${project.name}`"
              :checked="filter.project_id.includes(project.id)"
              @change="toggle('project_id', project.id)"
            />
            <span class="dot" :style="{ background: project.color }" />
            {{ project.name }}
            <span v-if="project.is_default" class="hint-badge">默认</span>
          </label>
          <p v-if="projects.length === 0" class="hint">还没有项目</p>
        </div>
      </details>

      <details class="filter-menu" @toggle="closeOtherMenus">
        <summary>
          标签
          <span v-if="filter.label_id.length > 0" class="menu-count">{{ filter.label_id.length }}</span>
        </summary>
        <div class="menu">
          <label v-for="label in labels" :key="label.id" class="option">
            <input
              type="checkbox"
              :aria-label="`标签：${label.name}`"
              :checked="filter.label_id.includes(label.id)"
              @change="toggle('label_id', label.id)"
            />
            <span class="dot" :style="{ background: label.color }" />
            {{ label.name }}
          </label>
          <p v-if="labels.length === 0" class="hint">还没有标签</p>
        </div>
      </details>

      <input
        class="keyword"
        type="search"
        aria-label="关键词"
        placeholder="搜索标题或描述"
        :maxlength="MAX_KEYWORD_LENGTH"
        :value="filter.q"
        @input="setKeyword"
      />

      <button v-if="canClear" type="button" class="clear" @click="clearAll">清除筛选</button>
    </div>

    <div class="filter-row view-row">
      <label class="view-select">
        <span class="filter-title">视图</span>
        <select aria-label="视图" :value="activeView ?? ''" @change="onViewChange">
          <option value="">自定义</option>
          <option v-for="view in views" :key="view.name" :value="view.name">
            {{ view.name }}
          </option>
        </select>
      </label>
      <button type="button" class="chip-button" @click="startSave">保存视图</button>
      <button
        v-if="canDeleteView"
        type="button"
        class="chip-button danger"
        @click="removeSelectedView"
      >
        删除视图
      </button>

      <form v-if="saving" class="save-form" @submit.prevent="submitSave">
        <input
          v-model="draftName"
          type="text"
          aria-label="视图名称"
          placeholder="视图名称"
          maxlength="40"
        />
        <button type="submit" class="primary">保存</button>
        <button type="button" @click="cancelSave">取消</button>
        <span v-if="saveError" class="save-error" role="alert">{{ saveError }}</span>
      </form>

      <details class="filter-menu columns-menu" @toggle="closeOtherMenus">
        <summary>
          列
          <span v-if="hiddenColumns.length > 0" class="menu-count">{{ hiddenColumns.length }}</span>
        </summary>
        <div class="menu">
          <label v-for="status in statuses" :key="status.key" class="option">
            <input
              type="checkbox"
              :aria-label="`显示列：${status.name}`"
              :checked="!hiddenColumns.includes(status.key)"
              :disabled="columnDisabled(status.key)"
              @change="toggleColumn(status.key)"
            />
            {{ status.name }}
          </label>
          <label class="option">
            <input
              type="checkbox"
              aria-label="显示空列"
              :checked="showEmpty"
              @change="setShowEmpty"
            />
            显示空列
          </label>
          <p class="hint">至少保留 {{ MIN_VISIBLE_COLUMNS }} 列可见</p>
        </div>
      </details>
    </div>

    <div v-if="chips.length > 0 || filter.q.trim()" class="chips">
      <span
        v-for="chip in chips"
        :key="`${chip.field}-${chip.value}`"
        class="chip"
      >
        <span v-if="chip.color" class="dot" :style="{ background: chip.color }" />
        {{ chip.label }}
        <button
          type="button"
          class="chip-remove"
          :aria-label="`移除筛选：${chip.label}`"
          @click="removeChip(chip)"
        >
          ×
        </button>
      </span>
      <span v-if="filter.q.trim()" class="chip">
        关键词：{{ filter.q.trim() }}
        <button type="button" class="chip-remove" aria-label="移除筛选：关键词" @click="clearKeyword">
          ×
        </button>
      </span>
    </div>
  </div>
</template>

<style scoped>
.filter-bar {
  display: flex;
  flex: none;
  flex-direction: column;
  gap: 8px;
  padding: 10px 20px;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
  font-size: 13px;
}

.filter-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}

.view-row {
  gap: 6px;
}

.filter-title {
  color: var(--muted);
  font-weight: 600;
}

.count,
.menu-count {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 18px;
  height: 18px;
  margin-left: 4px;
  padding: 0 5px;
  border-radius: 999px;
  color: #fff;
  background: var(--accent);
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.filter-menu {
  position: relative;
}

.filter-menu summary {
  display: flex;
  align-items: center;
  padding: 5px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  list-style: none;
  user-select: none;
}

.filter-menu summary::-webkit-details-marker {
  display: none;
}

.filter-menu[open] summary {
  border-color: var(--accent);
}

.menu {
  position: absolute;
  z-index: 20;
  top: calc(100% + 4px);
  left: 0;
  display: grid;
  gap: 2px;
  min-width: 180px;
  max-height: 320px;
  padding: 8px;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface);
  box-shadow: 0 12px 28px rgb(15 23 42 / 14%);
}

.columns-menu .menu {
  right: 0;
  left: auto;
}

.option {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 5px 6px;
  border-radius: 6px;
  color: var(--text);
  cursor: pointer;
  white-space: nowrap;
}

.option:hover {
  background: var(--surface-soft);
}

.option input {
  margin: 0;
}

.option input:disabled {
  cursor: not-allowed;
}

.option:has(input:disabled) {
  color: var(--muted);
  cursor: not-allowed;
}

.dot {
  display: inline-block;
  flex: none;
  width: 8px;
  height: 8px;
  border-radius: 50%;
}

.keyword {
  width: 220px;
  max-width: 100%;
  padding: 5px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
}

.keyword:focus-visible,
.filter-menu summary:focus-visible,
.chip-button:focus-visible,
.clear:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.clear,
.chip-button {
  padding: 5px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--muted);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.chip-button:hover,
.clear:hover {
  color: var(--text);
  background: var(--surface-soft);
}

.chip-button.danger {
  color: var(--danger);
}

.view-select {
  display: flex;
  align-items: center;
  gap: 6px;
}

.view-select select {
  padding: 5px 8px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
}

.save-form {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.save-form input {
  width: 150px;
  padding: 5px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
}

.save-form button {
  padding: 5px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.save-form .primary {
  border-color: var(--accent);
  color: #fff;
  background: var(--accent);
}

.save-error {
  color: var(--danger);
  font-size: 12px;
}

.hint {
  margin: 4px 6px 2px;
  color: var(--muted);
  font-size: 11px;
}

.hint-badge {
  padding: 0 6px;
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  font-size: 10px;
}

.chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 3px 4px 3px 8px;
  border: 1px solid var(--border);
  border-radius: 999px;
  color: var(--text);
  background: var(--surface-soft);
  font-size: 12px;
}

.chip-remove {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  border: 0;
  border-radius: 50%;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 14px;
  line-height: 1;
}

.chip-remove:hover {
  color: var(--danger);
  background: var(--surface);
}

@media (max-width: 700px) {
  .filter-bar {
    padding-right: 16px;
    padding-left: 16px;
  }

  .keyword {
    width: 100%;
  }
}
</style>
