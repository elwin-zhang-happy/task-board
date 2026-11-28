<script setup lang="ts">
import { computed, ref } from "vue";

import { errorMessage, isApiError } from "../../api/errors";
import type { CreateLabelInput, UpdateLabelInput } from "../../api/labels";
import type { Label, LabelRef } from "../../api/schemas";

const props = defineProps<{
  /** Every label of the tenant. */
  labels: readonly Label[];
  /** Labels currently assigned to the issue, in draft order. */
  selected: readonly LabelRef[];
  /** Disables every control while the panel is saving or moving. */
  busy?: boolean;
  /** Disables writes when the backend is unreachable. */
  readOnly?: boolean;
  /** Field error for `label_ids` returned by a rejected issue save. */
  serverError?: string;
  createLabel: (input: CreateLabelInput) => Promise<Label>;
  renameLabel: (id: string, input: UpdateLabelInput) => Promise<Label>;
  deleteLabel: (id: string) => Promise<void>;
}>();

const emit = defineEmits<{
  "update:selected": [ids: string[]];
}>();

/** Same limits the backend enforces. */
const NAME_MAX = 40;
const COLOR_PATTERN = /^#[0-9A-Fa-f]{6}$/;

/** Human-readable text for the backend's field error codes. */
const FIELD_MESSAGES: Record<string, string> = {
  required: "名称不能为空",
  too_long: `名称最多 ${NAME_MAX} 个字符`,
  duplicate: "同名标签已存在",
  invalid: "颜色必须是 #RRGGBB",
  not_nullable: "该字段不能为空",
  unknown: "标签不存在，可能已被删除",
};

const creating = ref(false);
const newName = ref("");
const newColor = ref("#3b82f6");
const createError = ref("");
const creatingBusy = ref(false);

const managing = ref(false);
const editingId = ref<string | null>(null);
const editName = ref("");
const editColor = ref("#3b82f6");
const editError = ref("");
const editBusy = ref(false);

const pendingDeleteId = ref<string | null>(null);
const deleteBusy = ref(false);
const mutationError = ref("");

const selectedIds = computed(() => new Set(props.selected.map((label) => label.id)));
const unassigned = computed(() =>
  props.labels.filter((label) => !selectedIds.value.has(label.id)),
);
const locked = computed(() => props.busy || props.readOnly);

function fieldMessage(code: string | undefined, fallback: string): string {
  return (code && FIELD_MESSAGES[code]) || fallback;
}

function errorText(error: unknown, field: string, fallback: string): string {
  if (isApiError(error) && error.status === 422) {
    return fieldMessage(error.fields[field], fallback);
  }
  return errorMessage(error);
}

function validateName(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return "名称不能为空";
  }
  if (trimmed.length > NAME_MAX) {
    return `名称最多 ${NAME_MAX} 个字符`;
  }
  return "";
}

function validateColor(raw: string): string {
  return COLOR_PATTERN.test(raw) ? "" : "颜色必须是 #RRGGBB";
}

function addLabel(id: string): void {
  if (!id || selectedIds.value.has(id)) {
    return;
  }
  emit("update:selected", [...props.selected.map((label) => label.id), id]);
}

/** Adds the chosen label and resets the select to its placeholder. */
function onAddChange(event: Event): void {
  const select = event.target as HTMLSelectElement;
  addLabel(select.value);
  select.value = "";
}

function removeLabel(id: string): void {
  emit(
    "update:selected",
    props.selected.map((label) => label.id).filter((selectedId) => selectedId !== id),
  );
}

function toggleCreate(): void {
  creating.value = !creating.value;
  creatingBusy.value = false;
  createError.value = "";
  if (creating.value) {
    newName.value = "";
    newColor.value = "#3b82f6";
  }
}

async function submitCreate(): Promise<void> {
  if (creatingBusy.value) {
    return;
  }
  const nameError = validateName(newName.value);
  const colorError = validateColor(newColor.value);
  if (nameError || colorError) {
    createError.value = nameError || colorError;
    return;
  }

  creatingBusy.value = true;
  createError.value = "";
  try {
    const label = await props.createLabel({
      name: newName.value.trim(),
      color: newColor.value,
    });
    creating.value = false;
    // A freshly created label is almost certainly meant for this issue.
    addLabel(label.id);
  } catch (error) {
    createError.value = errorText(error, "name", "创建标签失败");
  } finally {
    creatingBusy.value = false;
  }
}

function startEdit(label: Label): void {
  editingId.value = label.id;
  editName.value = label.name;
  editColor.value = label.color;
  editError.value = "";
  pendingDeleteId.value = null;
}

function cancelEdit(): void {
  editingId.value = null;
  editError.value = "";
}

async function submitEdit(label: Label): Promise<void> {
  if (editBusy.value) {
    return;
  }
  const nameError = validateName(editName.value);
  const colorError = validateColor(editColor.value);
  if (nameError || colorError) {
    editError.value = nameError || colorError;
    return;
  }

  const input: UpdateLabelInput = {};
  if (editName.value.trim() !== label.name) {
    input.name = editName.value.trim();
  }
  if (editColor.value !== label.color) {
    input.color = editColor.value;
  }
  if (input.name === undefined && input.color === undefined) {
    cancelEdit();
    return;
  }

  editBusy.value = true;
  editError.value = "";
  try {
    await props.renameLabel(label.id, input);
    editingId.value = null;
  } catch (error) {
    editError.value = errorText(error, "name", "保存标签失败");
  } finally {
    editBusy.value = false;
  }
}

function requestDelete(id: string): void {
  if (pendingDeleteId.value !== id) {
    pendingDeleteId.value = id;
    return;
  }
  void confirmDelete(id);
}

async function confirmDelete(id: string): Promise<void> {
  if (deleteBusy.value) {
    return;
  }

  deleteBusy.value = true;
  mutationError.value = "";
  try {
    await props.deleteLabel(id);
    pendingDeleteId.value = null;
    if (editingId.value === id) {
      cancelEdit();
    }
    // The backend already removed the association; keep the draft in step so
    // the next save does not send a now-unknown id.
    if (selectedIds.value.has(id)) {
      removeLabel(id);
    }
  } catch (error) {
    mutationError.value = `删除标签失败：${errorMessage(error)}`;
  } finally {
    deleteBusy.value = false;
  }
}
</script>

<template>
  <div class="label-picker">
    <ul v-if="selected.length > 0" class="selected" aria-label="已选标签">
      <li
        v-for="label in selected"
        :key="label.id"
        :style="{ borderColor: label.color, color: label.color }"
      >
        <span class="chip-name">{{ label.name }}</span>
        <button
          type="button"
          class="remove"
          :disabled="locked"
          :aria-label="`移除标签：${label.name}`"
          title="移除标签"
          @click="removeLabel(label.id)"
        >
          ×
        </button>
      </li>
    </ul>
    <p v-else class="empty">未设置标签</p>

    <div class="picker-actions">
      <select
        aria-label="添加标签"
        :disabled="locked || unassigned.length === 0"
        @change="onAddChange"
      >
        <option value="">{{ unassigned.length === 0 ? "没有可添加的标签" : "添加标签…" }}</option>
        <option v-for="label in unassigned" :key="label.id" :value="label.id">
          {{ label.name }}
        </option>
      </select>
      <button type="button" class="link" :disabled="locked" @click="toggleCreate">
        {{ creating ? "取消新建" : "新建标签" }}
      </button>
      <button type="button" class="link" :disabled="locked" @click="managing = !managing">
        {{ managing ? "收起管理" : "管理标签" }}
      </button>
    </div>

    <form v-if="creating" class="create-form" @submit.prevent="submitCreate">
      <input
        v-model="newName"
        type="text"
        :maxlength="NAME_MAX"
        placeholder="标签名称"
        aria-label="新标签名称"
        :disabled="creatingBusy"
      />
      <input
        v-model="newColor"
        type="color"
        aria-label="新标签颜色"
        :disabled="creatingBusy"
      />
      <button type="submit" :disabled="creatingBusy">
        {{ creatingBusy ? "创建中…" : "创建" }}
      </button>
      <span v-if="createError" class="field-error" role="alert">{{ createError }}</span>
    </form>

    <ul v-if="managing" class="manage" aria-label="全部标签">
      <li v-for="label in labels" :key="label.id" class="manage-row">
        <template v-if="editingId === label.id">
          <input
            v-model="editName"
            type="text"
            :maxlength="NAME_MAX"
            class="edit-name"
            :aria-label="`编辑名称：${label.name}`"
            :disabled="editBusy"
          />
          <input
            v-model="editColor"
            type="color"
            :aria-label="`编辑颜色：${label.name}`"
            :disabled="editBusy"
          />
          <button type="button" :disabled="editBusy" @click="submitEdit(label)">保存</button>
          <button type="button" :disabled="editBusy" @click="cancelEdit">取消</button>
        </template>
        <template v-else>
          <span class="swatch" :style="{ background: label.color }" aria-hidden="true" />
          <span class="manage-name">{{ label.name }}</span>
          <button type="button" :disabled="locked" @click="startEdit(label)">编辑</button>
          <button
            type="button"
            class="danger"
            :disabled="locked || deleteBusy"
            @click="requestDelete(label.id)"
          >
            {{ pendingDeleteId === label.id ? "确认删除" : "删除" }}
          </button>
        </template>
        <span v-if="editingId === label.id && editError" class="field-error" role="alert">
          {{ editError }}
        </span>
      </li>
    </ul>

    <p v-if="mutationError" class="field-error" role="alert">{{ mutationError }}</p>
    <p v-if="serverError" class="field-error" role="alert">
      {{ FIELD_MESSAGES[serverError] ?? serverError }}
    </p>
  </div>
</template>

<style scoped>
.label-picker {
  display: grid;
  gap: 8px;
}

.selected {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.selected li {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 4px 2px 8px;
  border: 1px solid;
  border-radius: 999px;
  font-size: 12px;
}

.remove {
  padding: 0 4px;
  border: 0;
  border-radius: 999px;
  color: inherit;
  background: transparent;
  cursor: pointer;
  font-size: 13px;
  line-height: 1;
}

.remove:hover:not(:disabled) {
  background: rgb(15 23 42 / 10%);
}

.empty {
  margin: 0;
  color: var(--muted);
  font-size: 12px;
}

.picker-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.picker-actions select {
  flex: 1;
  min-width: 140px;
}

.picker-actions .link {
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--muted);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.create-form {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.create-form input[type="text"] {
  flex: 1;
  min-width: 120px;
}

.create-form input[type="color"],
.manage-row input[type="color"] {
  width: 36px;
  height: 30px;
  padding: 2px;
  border: 1px solid var(--border);
  border-radius: 7px;
  background: var(--surface);
}

.create-form button,
.manage-row button {
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.manage {
  display: grid;
  gap: 6px;
  margin: 0;
  padding: 8px;
  border: 1px dashed var(--border);
  border-radius: 8px;
  list-style: none;
}

.manage-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.manage-row .edit-name {
  flex: 1;
  min-width: 100px;
}

.swatch {
  width: 12px;
  height: 12px;
  border-radius: 999px;
}

.manage-name {
  flex: 1;
  overflow: hidden;
  color: var(--text);
  font-size: 12px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.manage-row button.danger {
  color: var(--danger);
}

.field-error {
  flex-basis: 100%;
  color: var(--danger);
  font-size: 12px;
}

button:disabled {
  cursor: wait;
  opacity: 0.5;
}

input:focus-visible,
select:focus-visible,
button:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}
</style>
