<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";

import type { Agent, Issue, Run } from "../../api/schemas";
import RunBadge from "../runs/RunBadge.vue";
import RunButton from "../runs/RunButton.vue";
import { isOverdue } from "./boardGroups";
import { priorityDisplay } from "../../shared/priority";

const props = defineProps<{
  issue: Issue;
  /** Accepted priority keys, used by the inline editor. */
  priorities: readonly string[];
  /** Enabled agents offered by the run dialog. */
  agents: readonly Agent[];
  /** This issue's queued or running run, if any. */
  activeRun?: Run;
  /** Newest run of any status, shown as a badge. */
  badgeRun?: Run;
  /** Whether this card is in inline edit mode. */
  editing: boolean;
  /** Disables actions while an archive request is in flight. */
  busy?: boolean;
  /** Disables the editor while a save request is in flight. */
  saving?: boolean;
  /** Field errors returned by a rejected save. */
  serverErrors?: Record<string, string>;
}>();

const emit = defineEmits<{
  archive: [issue: Issue];
  edit: [issue: Issue];
  open: [issue: Issue];
  run: [issue: Issue, agentId: string];
  openSettings: [];
  cancelEdit: [];
  save: [issue: Issue, patch: { title: string; priority: string; due_date: string | null }];
}>();

const priority = computed(() => priorityDisplay(props.issue.priority));
const displayedRun = computed(() => props.badgeRun ?? props.activeRun);
const overdue = computed(() => isOverdue(props.issue.due_date));
const isDraft = computed(() => props.issue.number <= 0);

const draftTitle = ref("");
const draftPriority = ref("none");
const draftDueDate = ref("");
const localError = ref("");
const titleInput = ref<HTMLInputElement | null>(null);

/**
 * Opens the detail panel from the keyboard.
 *
 * Enter and Space are the natural activation keys for a focused card. Mouse
 * users click the card body, which is a separate handler. Nothing fires while
 * the inline editor is open, because its inputs own the keyboard there.
 */
function openFromKeyboard(event: KeyboardEvent): void {
  if (props.editing) {
    return;
  }
  if (event.key !== "Enter" && event.key !== " ") {
    return;
  }
  event.preventDefault();
  emit("open", props.issue);
}

watch(
  () => props.editing,
  async (editing) => {
    if (editing) {
      draftTitle.value = props.issue.title;
      draftPriority.value = props.issue.priority;
      draftDueDate.value = props.issue.due_date ?? "";
      localError.value = "";
      // Keyboard users land directly in the field they most likely want.
      await nextTick();
      titleInput.value?.focus();
      titleInput.value?.select();
    }
  },
  { immediate: true },
);

function submit(): void {
  const trimmed = draftTitle.value.trim();
  if (trimmed.length === 0) {
    localError.value = "标题不能为空";
    return;
  }
  if (trimmed.length > 200) {
    localError.value = "标题最多 200 个字符";
    return;
  }
  localError.value = "";
  emit("save", props.issue, {
    title: trimmed,
    priority: draftPriority.value,
    due_date: draftDueDate.value === "" ? null : draftDueDate.value,
  });
}

function errorFor(field: string): string | undefined {
  if (field === "title" && localError.value) {
    return localError.value;
  }
  return props.serverErrors?.[field];
}
</script>

<template>
  <article
    v-if="!editing"
    class="card"
    :aria-label="`任务 #${issue.number}：${issue.title}`"
    :tabindex="isDraft ? undefined : 0"
    @click="emit('open', issue)"
    @keydown="openFromKeyboard"
  >
    <div class="card-head">
      <div class="head-left">
        <span v-if="!isDraft" class="number">#{{ issue.number }}</span>
        <span v-else class="number">创建中…</span>
        <RunBadge v-if="displayedRun" :run="displayedRun" />
      </div>
      <span v-if="!isDraft" class="card-actions">
        <!-- Since the whole card opens the panel, the actions must not bubble. -->
        <span class="drag-handle" aria-hidden="true" title="拖动改变状态或排序">⠿</span>
        <RunButton
          v-if="!activeRun"
          :issue="issue"
          :agents="agents"
          :disabled="busy"
          compact
          @start="(agentId) => emit('run', issue, agentId)"
          @open-settings="emit('openSettings')"
        />
        <button
          type="button"
          class="edit"
          :disabled="busy"
          @click.stop="emit('edit', issue)"
        >
          编辑
        </button>
        <button
          type="button"
          class="archive"
          :disabled="busy"
          :aria-label="`归档任务：${issue.title}`"
          title="归档"
          @click.stop="emit('archive', issue)"
        >
          归档
        </button>
      </span>
    </div>

    <h3 class="title" :title="issue.title">{{ issue.title }}</h3>

    <div class="meta">
      <span
        v-if="issue.project.name"
        class="project"
        :style="{ color: issue.project.color, borderColor: issue.project.color }"
        :title="`项目：${issue.project.name}`"
      >
        <span class="dot" :style="{ background: issue.project.color }" aria-hidden="true" />
        {{ issue.project.name }}
      </span>
      <span class="priority" :style="{ color: priority.color }">
        <span class="dot" :style="{ background: priority.color }" aria-hidden="true" />
        {{ priority.label }}
      </span>
      <span v-if="issue.due_date" class="due" :class="{ overdue }">
        {{ overdue ? "逾期 " : "" }}{{ issue.due_date }}
      </span>
    </div>

    <ul v-if="issue.labels.length > 0" class="labels">
      <li
        v-for="label in issue.labels.slice(0, 3)"
        :key="label.id"
        :style="{ borderColor: label.color, color: label.color }"
      >
        {{ label.name }}
      </li>
      <li v-if="issue.labels.length > 3" class="more">
        +{{ issue.labels.length - 3 }}
      </li>
    </ul>
  </article>

  <form
    v-else
    class="card editor"
    :aria-label="`编辑任务 #${issue.number}`"
    @submit.prevent="submit"
    @keydown.esc.prevent="emit('cancelEdit')"
  >
    <label class="field">
      <span class="field-label">标题</span>
      <input
        ref="titleInput"
        v-model="draftTitle"
        type="text"
        :maxlength="200"
        :disabled="saving"
        aria-label="标题"
      />
      <span v-if="errorFor('title')" class="field-error" role="alert">{{ errorFor("title") }}</span>
    </label>

    <label class="field">
      <span class="field-label">优先级</span>
      <select v-model="draftPriority" :disabled="saving" aria-label="优先级">
        <option v-for="key in priorities" :key="key" :value="key">
          {{ priorityDisplay(key).label }}
        </option>
      </select>
      <span v-if="errorFor('priority')" class="field-error" role="alert">{{ errorFor("priority") }}</span>
    </label>

    <label class="field">
      <span class="field-label">截止日期</span>
      <input v-model="draftDueDate" type="date" :disabled="saving" aria-label="截止日期" />
      <span v-if="errorFor('due_date')" class="field-error" role="alert">{{ errorFor("due_date") }}</span>
    </label>

    <div class="editor-actions">
      <button type="submit" class="primary" :disabled="saving">
        {{ saving ? "保存中…" : "保存" }}
      </button>
      <button type="button" :disabled="saving" @click="emit('cancelEdit')">取消</button>
    </div>
  </form>
</template>

<style scoped>
.card {
  display: grid;
  gap: 8px;
  padding: 12px 14px;
  border: 1px solid var(--border);
  border-radius: 12px;
  background: var(--surface);
  cursor: pointer;
  transition: border-color 120ms ease;
}

/* The whole card is the drag handle. A press must not start a text selection,
   or dragging sweeps one across neighbouring cards. The inline editor keeps
   its text selectable. */
.card:not(.editor) {
  -webkit-user-select: none;
  user-select: none;
}

.card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.head-left {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 6px;
}

.number {
  color: var(--muted);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}

.card-actions {
  display: flex;
  gap: 4px;
}

.card-actions button {
  padding: 2px 8px;
  border: 1px solid transparent;
  border-radius: 6px;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.card-actions button:hover:not(:disabled) {
  border-color: var(--border);
  color: var(--accent-strong);
}

.card-actions .archive:hover:not(:disabled) {
  color: var(--danger);
}

.card:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}

/* The card itself is the open target; show it on hover and on keyboard focus. */
.card:hover {
  border-color: var(--accent);
}

.card-actions button:disabled {
  cursor: wait;
  opacity: 0.5;
}

.drag-handle {
  display: inline-flex;
  align-items: center;
  color: var(--muted);
  cursor: grab;
  font-size: 13px;
  letter-spacing: 1px;
  opacity: 0.55;
}

/* The grip marks the whole card as draggable; emphasize it on hover. */
.card:hover .drag-handle,
.card:focus-within .drag-handle {
  color: var(--accent);
  opacity: 1;
}

.title {
  margin: 0;
  display: -webkit-box;
  overflow: hidden;
  color: var(--text);
  font-size: 14px;
  font-weight: 600;
  line-height: 1.4;
  overflow-wrap: anywhere;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
}

.meta {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 12px;
  color: var(--muted);
  font-size: 12px;
}

.priority {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-weight: 600;
}

.project {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  max-width: 100%;
  padding: 0 7px;
  border: 1px solid;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.dot {
  width: 7px;
  height: 7px;
  border-radius: 999px;
}

.due {
  font-variant-numeric: tabular-nums;
}

.overdue {
  color: var(--danger);
  font-weight: 600;
}

.labels {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.labels li {
  padding: 1px 7px;
  border: 1px solid;
  border-radius: 999px;
  font-size: 11px;
}

.more {
  border-color: var(--border) !important;
  color: var(--muted) !important;
}

.editor {
  border-color: var(--accent);
}

.field {
  display: grid;
  gap: 4px;
}

.field-label {
  color: var(--muted);
  font-size: 11px;
  font-weight: 600;
}

input,
select {
  width: 100%;
  padding: 6px 8px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface-soft);
  font: inherit;
  font-size: 13px;
  box-sizing: border-box;
}

input:focus-visible,
select:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.field-error {
  color: var(--danger);
  font-size: 11px;
}

.editor-actions {
  display: flex;
  gap: 8px;
}

.editor-actions button {
  padding: 5px 12px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.editor-actions .primary {
  border-color: var(--accent);
  color: #fff;
  background: var(--accent);
  font-weight: 600;
}

.editor-actions button:disabled {
  cursor: wait;
  opacity: 0.6;
}
</style>
