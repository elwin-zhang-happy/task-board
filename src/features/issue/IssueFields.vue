<script setup lang="ts">
import { computed } from "vue";

import type { CreateLabelInput, UpdateLabelInput } from "../../api/labels";
import type { Issue, Label, LabelRef, Project } from "../../api/schemas";
import { priorityDisplay } from "../../shared/priority";
import LabelPicker from "./LabelPicker.vue";
import type { IssueDraft } from "./useIssueDraft";

const props = defineProps<{
  /** Issue the panel is editing, used for the number and read-only facts. */
  issue: Issue;
  /** Editable draft; `v-model` keeps it in the panel's local state. */
  draft: IssueDraft;
  /** Accepted priority keys from `meta`. */
  priorities: readonly string[];
  /** Workflow statuses from `meta`, in display order. */
  statuses: readonly { key: string; name: string }[];
  /** Every label of the tenant, used by the picker and the manager. */
  labels: readonly Label[];
  /** Every project of the tenant. */
  projects: readonly Project[];
  /** Field errors from the last rejected save. */
  errors?: Record<string, string>;
  /** Disables every control while a save or move is in flight. */
  busy?: boolean;
  /** Disables writes when the backend is unreachable. */
  readOnly?: boolean;
  createLabel: (input: CreateLabelInput) => Promise<Label>;
  renameLabel: (id: string, input: UpdateLabelInput) => Promise<Label>;
  deleteLabel: (id: string) => Promise<void>;
}>();

const emit = defineEmits<{
  "update:draft": [draft: IssueDraft];
  "change-status": [status: string];
}>();

/** Title and description limits mirror the backend's validators. */
const TITLE_MAX = 200;
const DESCRIPTION_MAX = 20_000;

/** Local messages for rules the backend would also reject. */
const localErrors = computed<Partial<Record<keyof IssueDraft, string>>>(() => {
  const next: Partial<Record<keyof IssueDraft, string>> = {};
  if (props.draft.title.trim().length === 0) {
    next.title = "标题不能为空";
  } else if (props.draft.title.trim().length > TITLE_MAX) {
    next.title = `标题最多 ${TITLE_MAX} 个字符`;
  }
  if (props.draft.description.length > DESCRIPTION_MAX) {
    next.description = `描述最多 ${DESCRIPTION_MAX} 个字符`;
  }
  return next;
});

/** Local errors win over server ones so the field explains the current text. */
function errorFor(field: keyof IssueDraft): string | undefined {
  return localErrors.value[field] ?? props.errors?.[field];
}

function updateTitle(event: Event): void {
  emit("update:draft", { ...props.draft, title: (event.target as HTMLInputElement).value });
}

function updateDescription(event: Event): void {
  emit("update:draft", {
    ...props.draft,
    description: (event.target as HTMLTextAreaElement).value,
  });
}

function updatePriority(event: Event): void {
  emit("update:draft", { ...props.draft, priority: (event.target as HTMLSelectElement).value });
}

function updateDueDate(event: Event): void {
  const raw = (event.target as HTMLInputElement).value;
  emit("update:draft", { ...props.draft, due_date: raw === "" ? null : raw });
}

function updateProject(event: Event): void {
  emit("update:draft", {
    ...props.draft,
    project_id: (event.target as HTMLSelectElement).value,
  });
}

function updateLabels(ids: string[]): void {
  emit("update:draft", { ...props.draft, label_ids: ids });
}

/**
 * Resolves the draft's label ids for the chips.
 *
 * The tenant label list is authoritative (it survives a rename); the issue's
 * embedded copy is the fallback while the label query is still loading.
 */
const selectedLabels = computed<LabelRef[]>(() =>
  props.draft.label_ids.map((id) => {
    const found =
      props.labels.find((label) => label.id === id) ??
      props.issue.labels.find((label) => label.id === id);
    return found
      ? { id: found.id, name: found.name, color: found.color }
      : { id, name: id, color: "#94a3b8" };
  }),
);

/** The current status's display name, tolerating a missing metadata entry. */
const currentStatusName = computed(
  () => props.statuses.find((status) => status.key === props.issue.status)?.name ?? props.issue.status,
);

/** Whether any field still needs a correction before the next save. */
const hasFieldErrors = computed(() => {
  const local = localErrors.value;
  return Object.keys(local).length > 0 || Object.keys(props.errors ?? {}).length > 0;
});
</script>

<template>
  <div class="fields">
    <div class="issue-head">
      <span class="number">#{{ issue.number }}</span>
      <span class="status-name">{{ currentStatusName }}</span>
      <span v-if="hasFieldErrors" class="save-state">有字段需要修正</span>
    </div>

    <label class="field">
      <span class="field-label">标题</span>
      <input
        type="text"
        :value="draft.title"
        :maxlength="TITLE_MAX"
        :disabled="busy || readOnly"
        aria-label="标题"
        @input="updateTitle"
      />
      <span v-if="errorFor('title')" class="field-error" role="alert">{{ errorFor("title") }}</span>
    </label>

    <label class="field">
      <span class="field-label">状态</span>
      <select
        :value="issue.status"
        :disabled="busy || readOnly"
        aria-label="状态"
        @change="emit('change-status', ($event.target as HTMLSelectElement).value)"
      >
        <option v-for="status in statuses" :key="status.key" :value="status.key">
          {{ status.name }}
        </option>
      </select>
      <span class="field-hint">状态变更会走移动接口，与拖拽使用同一套排序逻辑。</span>
    </label>

    <label class="field">
      <span class="field-label">优先级</span>
      <select :value="draft.priority" :disabled="busy || readOnly" aria-label="优先级" @change="updatePriority">
        <option v-for="key in priorities" :key="key" :value="key">
          {{ priorityDisplay(key).label }}
        </option>
      </select>
      <span v-if="errorFor('priority')" class="field-error" role="alert">{{ errorFor("priority") }}</span>
    </label>

    <label class="field">
      <span class="field-label">项目</span>
      <select
        :value="draft.project_id"
        :disabled="busy || readOnly"
        aria-label="项目"
        @change="updateProject"
      >
        <option v-for="project in projects" :key="project.id" :value="project.id">
          {{ project.name }}
        </option>
        <!--
          A card always belongs to a project; when the project list has not
          loaded yet, keep the current assignment selectable instead of
          silently showing the first project.
        -->
        <option
          v-if="!projects.some((project) => project.id === draft.project_id)"
          :value="draft.project_id"
        >
          {{ issue.project.name || "当前项目" }}
        </option>
      </select>
      <span v-if="errorFor('project_id')" class="field-error" role="alert">
        {{ errorFor("project_id") }}
      </span>
    </label>

    <label class="field">
      <span class="field-label">截止日期</span>
      <input
        type="date"
        :value="draft.due_date ?? ''"
        :disabled="busy || readOnly"
        aria-label="截止日期"
        @input="updateDueDate"
      />
      <span v-if="errorFor('due_date')" class="field-error" role="alert">{{ errorFor("due_date") }}</span>
    </label>

    <div class="field">
      <span class="field-label">标签</span>
      <LabelPicker
        :labels="labels"
        :selected="selectedLabels"
        :busy="busy"
        :read-only="readOnly"
        :server-error="errors?.label_ids"
        :create-label="createLabel"
        :rename-label="renameLabel"
        :delete-label="deleteLabel"
        @update:selected="updateLabels"
      />
    </div>

    <label class="field">
      <span class="field-label">描述</span>
      <textarea
        :value="draft.description"
        :maxlength="DESCRIPTION_MAX"
        rows="10"
        :disabled="busy || readOnly"
        aria-label="描述"
        placeholder="纯文本描述（Markdown 渲染为后续版本）"
        @input="updateDescription"
      />
      <span v-if="errorFor('description')" class="field-error" role="alert">
        {{ errorFor("description") }}
      </span>
    </label>
  </div>
</template>

<style scoped>
.fields {
  display: grid;
  gap: 14px;
  padding: 4px 20px 20px;
}

.issue-head {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 8px;
  color: var(--muted);
  font-size: 12px;
}

.number {
  font-variant-numeric: tabular-nums;
  font-weight: 600;
}

.save-state {
  margin-left: auto;
  color: var(--danger);
}

.field {
  display: grid;
  gap: 5px;
}

.field-label {
  color: var(--muted);
  font-size: 12px;
}

input,
select,
textarea {
  width: 100%;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
  box-sizing: border-box;
}

textarea {
  resize: vertical;
  min-height: 120px;
  line-height: 1.5;
}

input:focus-visible,
select:focus-visible,
textarea:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.field-hint {
  color: var(--muted);
  font-size: 11px;
}

.field-error {
  color: var(--danger);
  font-size: 12px;
}
</style>
