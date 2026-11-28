<script setup lang="ts">
// Subtask block of the issue detail panel: the parent link, direct children
// with a completion bar, and a one-line creator.
//
// Only direct children are rendered; the backend computes `progress` over the
// same set, so the bar never reflects grandchildren.

import { computed, ref } from "vue";

import { errorMessage } from "../../api/errors";
import type {
  Issue,
  ParentRef,
  StatusDefinition,
  SubtaskProgress,
} from "../../api/schemas";

const props = defineProps<{
  /** Parent summary when this issue is nested. */
  parent: ParentRef | null;
  /** Direct-subtask completion, as counted by the backend. */
  progress: SubtaskProgress;
  /** Active direct subtasks. */
  subtasks: readonly Issue[];
  /** Whether the children query is still loading. */
  pending?: boolean;
  /** Load failure for the children query, if any. */
  loadError?: string;
  /** Disables writes when the backend is unreachable. */
  readOnly?: boolean;
  /** Workflow statuses, used for the child status labels. */
  statuses: readonly StatusDefinition[];
  /** Creates a subtask under this issue. */
  add: (title: string) => Promise<void>;
}>();

const title = ref("");
const adding = ref(false);
const error = ref("");

/** Share of direct children in a completed status, 0–100. */
const percent = computed(() =>
  props.progress.total === 0
    ? 0
    : Math.round((props.progress.completed / props.progress.total) * 100),
);

function statusName(key: string): string {
  return props.statuses.find((status) => status.key === key)?.name ?? key;
}

async function submit(): Promise<void> {
  const trimmed = title.value.trim();
  if (!trimmed || adding.value || props.readOnly) {
    return;
  }

  adding.value = true;
  error.value = "";
  try {
    await props.add(trimmed);
    title.value = "";
  } catch (failure) {
    error.value = `新增子任务失败：${errorMessage(failure)}`;
  } finally {
    adding.value = false;
  }
}
</script>

<template>
  <section class="subtasks" aria-label="子任务">
    <div v-if="parent" class="parent-row">
      <span class="row-label">父任务</span>
      <span class="parent-title">#{{ parent.number }} {{ parent.title }}</span>
      <span v-if="parent.archived_at" class="archived-badge">父任务已归档</span>
    </div>

    <div class="subtask-head">
      <span class="row-label">子任务</span>
      <span class="progress-text" data-testid="subtask-progress">
        {{ progress.completed }}/{{ progress.total }}
      </span>
    </div>
    <div
      class="progress-track"
      role="progressbar"
      aria-label="子任务完成度"
      :aria-valuenow="progress.completed"
      aria-valuemin="0"
      :aria-valuemax="Math.max(progress.total, 1)"
    >
      <div class="progress-fill" :style="{ width: `${percent}%` }" />
    </div>

    <p v-if="loadError" class="subtask-note error" role="alert">{{ loadError }}</p>
    <p v-else-if="pending" class="subtask-note">正在加载子任务…</p>
    <p v-else-if="subtasks.length === 0" class="subtask-note">暂无子任务</p>
    <ul v-else class="subtask-list">
      <li v-for="task in subtasks" :key="task.id" class="subtask-row">
        <span class="subtask-number">#{{ task.number }}</span>
        <span class="subtask-title">{{ task.title }}</span>
        <span class="subtask-status">{{ statusName(task.status) }}</span>
      </li>
    </ul>

    <div class="subtask-add">
      <input
        v-model="title"
        type="text"
        aria-label="子任务标题"
        placeholder="新增子任务…"
        maxlength="200"
        :disabled="adding || readOnly"
        @keydown.enter.prevent="submit"
      />
      <button
        type="button"
        :disabled="!title.trim() || adding || readOnly"
        @click="submit"
      >
        {{ adding ? "添加中…" : "添加" }}
      </button>
    </div>
    <p v-if="error" class="subtask-note error" role="alert">{{ error }}</p>
  </section>
</template>

<style scoped>
.subtasks {
  display: grid;
  gap: 8px;
  padding: 0 20px 16px;
}

.parent-row {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 8px;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface-soft);
  font-size: 12px;
}

.parent-title {
  color: var(--text);
  overflow-wrap: anywhere;
}

.archived-badge {
  padding: 1px 6px;
  border-radius: 999px;
  color: var(--muted);
  background: var(--border);
  font-size: 11px;
}

.subtask-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
}

.row-label {
  color: var(--muted);
  font-size: 12px;
}

.progress-text {
  color: var(--muted);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}

.progress-track {
  height: 6px;
  border-radius: 999px;
  background: var(--border);
  overflow: hidden;
}

.progress-fill {
  height: 100%;
  border-radius: inherit;
  background: var(--accent);
  transition: width 0.2s ease;
}

.subtask-note {
  margin: 0;
  color: var(--muted);
  font-size: 12px;
}

.subtask-note.error {
  color: var(--danger);
}

.subtask-list {
  display: grid;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.subtask-row {
  display: flex;
  align-items: baseline;
  gap: 8px;
  padding: 6px 8px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface);
  font-size: 12px;
}

.subtask-number {
  flex: none;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}

.subtask-title {
  flex: 1;
  min-width: 0;
  color: var(--text);
  overflow-wrap: anywhere;
}

.subtask-status {
  flex: none;
  color: var(--muted);
}

.subtask-add {
  display: flex;
  gap: 8px;
}

.subtask-add input {
  flex: 1;
  min-width: 0;
  padding: 7px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
}

.subtask-add input:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.subtask-add button {
  flex: none;
  padding: 6px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}

.subtask-add button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}
</style>
