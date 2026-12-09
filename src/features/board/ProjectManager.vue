<script setup lang="ts">
import { onMounted, ref } from "vue";

import { errorMessage, isApiError } from "../../api/errors";
import type { CreateProjectInput, UpdateProjectInput } from "../../api/projects";
import type { Project } from "../../api/schemas";

const props = defineProps<{
  /** Every project of the tenant, default first. */
  projects: readonly Project[];
  /** Disables writes when the backend is unreachable. */
  readOnly?: boolean;
  create: (input: CreateProjectInput) => Promise<Project>;
  update: (id: string, input: UpdateProjectInput) => Promise<Project>;
  remove: (id: string) => Promise<void>;
}>();

const emit = defineEmits<{ close: [] }>();

const panel = ref<HTMLElement | null>(null);

onMounted(() => {
  panel.value?.focus();
});

const DEFAULT_COLOR = "#3b82f6";

const newName = ref("");
const newColor = ref(DEFAULT_COLOR);
const editingId = ref<string | null>(null);
const draftName = ref("");
const draftColor = ref(DEFAULT_COLOR);
const deletingId = ref<string | null>(null);
const saving = ref(false);
const error = ref("");
const notice = ref("");

function clearMessages(): void {
  error.value = "";
  notice.value = "";
}

function fieldMessage(code: string | undefined): string {
  switch (code) {
    case "required":
      return "名称不能为空";
    case "too_long":
      return "名称最多 60 个字符";
    case "duplicate":
      return "已有同名项目";
    case "invalid":
      return "颜色格式不正确";
    default:
      return code ?? "请检查输入";
  }
}

function report(errorValue: unknown): void {
  if (isApiError(errorValue)) {
    const field = errorValue.fields.name;
    if (field) {
      error.value = fieldMessage(field);
      return;
    }
    if (errorValue.code === "project_in_use") {
      error.value = "该项目还有任务，先把任务移到其他项目再删除。";
      return;
    }
    if (errorValue.code === "project_default") {
      error.value = "默认项目不能删除。";
      return;
    }
    error.value = errorValue.message;
    return;
  }
  error.value = errorMessage(errorValue);
}

async function createProject(): Promise<void> {
  if (saving.value || props.readOnly) {
    return;
  }
  const name = newName.value.trim();
  if (!name) {
    error.value = fieldMessage("required");
    return;
  }
  saving.value = true;
  clearMessages();
  try {
    await props.create({ name, color: newColor.value });
    newName.value = "";
    newColor.value = DEFAULT_COLOR;
    notice.value = `已创建「${name}」`;
  } catch (failure) {
    report(failure);
  } finally {
    saving.value = false;
  }
}

function startEdit(project: Project): void {
  clearMessages();
  deletingId.value = null;
  editingId.value = project.id;
  draftName.value = project.name;
  draftColor.value = project.color;
}

function cancelEdit(): void {
  editingId.value = null;
}

async function saveEdit(): Promise<void> {
  const id = editingId.value;
  if (!id || saving.value || props.readOnly) {
    return;
  }
  const name = draftName.value.trim();
  if (!name) {
    error.value = fieldMessage("required");
    return;
  }
  saving.value = true;
  clearMessages();
  try {
    await props.update(id, { name, color: draftColor.value });
    editingId.value = null;
    notice.value = `已更新「${name}」`;
  } catch (failure) {
    report(failure);
  } finally {
    saving.value = false;
  }
}

async function confirmDelete(project: Project): Promise<void> {
  if (saving.value || props.readOnly) {
    return;
  }
  saving.value = true;
  clearMessages();
  try {
    await props.remove(project.id);
    deletingId.value = null;
    notice.value = `已删除「${project.name}」`;
  } catch (failure) {
    report(failure);
  } finally {
    saving.value = false;
  }
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === "Escape" && !event.defaultPrevented) {
    event.preventDefault();
    emit("close");
  }
}
</script>

<template>
  <div class="manager-layer">
    <div class="manager-backdrop" aria-hidden="true" @click="emit('close')" />
    <section
      ref="panel"
      class="manager"
      role="dialog"
      aria-modal="true"
      aria-label="项目管理"
      tabindex="-1"
      @keydown="onKeydown"
    >
      <header class="manager-head">
        <h2>项目管理</h2>
        <button type="button" class="close" aria-label="关闭项目管理" @click="emit('close')">
          ×
        </button>
      </header>

      <p class="intro">
        每张任务卡片都属于一个项目。项目可用来筛选和分组；默认项目接收未指定项目的卡片，不能删除。
      </p>

      <form class="create-form" @submit.prevent="createProject">
        <input
          v-model="newName"
          type="text"
          maxlength="60"
          placeholder="新项目名称"
          aria-label="新项目名称"
          :disabled="saving || readOnly"
        />
        <input
          v-model="newColor"
          type="color"
          aria-label="新项目颜色"
          :disabled="saving || readOnly"
        />
        <button type="submit" class="primary" :disabled="saving || readOnly">新建项目</button>
      </form>

      <div v-if="error" class="notice error" role="alert">{{ error }}</div>
      <div v-if="notice" class="notice" role="status">{{ notice }}</div>

      <ul class="project-list">
        <li v-for="project in projects" :key="project.id" class="project-row">
          <template v-if="editingId === project.id">
            <form class="edit-form" @submit.prevent="saveEdit">
              <input
                v-model="draftName"
                type="text"
                maxlength="60"
                aria-label="项目名称"
                :disabled="saving || readOnly"
              />
              <input
                v-model="draftColor"
                type="color"
                aria-label="项目颜色"
                :disabled="saving || readOnly"
              />
              <button type="submit" class="primary" :disabled="saving || readOnly">保存</button>
              <button type="button" :disabled="saving" @click="cancelEdit">取消</button>
            </form>
          </template>

          <template v-else>
            <span class="swatch" :style="{ background: project.color }" aria-hidden="true" />
            <span class="name">{{ project.name }}</span>
            <span v-if="project.is_default" class="badge">默认</span>
            <span class="actions">
              <button
                type="button"
                :disabled="saving || readOnly"
                @click="startEdit(project)"
              >
                编辑
              </button>
              <template v-if="deletingId === project.id">
                <button
                  type="button"
                  class="danger"
                  :disabled="saving || readOnly"
                  @click="confirmDelete(project)"
                >
                  确认删除
                </button>
                <button type="button" :disabled="saving" @click="deletingId = null">
                  取消
                </button>
              </template>
              <button
                v-else
                type="button"
                class="danger"
                :disabled="saving || readOnly || project.is_default"
                :title="project.is_default ? '默认项目不能删除' : '删除项目'"
                @click="deletingId = project.id"
              >
                删除
              </button>
            </span>
          </template>
        </li>
      </ul>

      <p v-if="projects.length === 0" class="empty">还没有项目。</p>
    </section>
  </div>
</template>

<style scoped>
.manager-layer {
  position: fixed;
  z-index: 30;
  inset: 0;
  display: grid;
  place-items: center;
  padding: 24px;
}

.manager-backdrop {
  position: absolute;
  inset: 0;
  background: rgb(15 23 42 / 45%);
}

.manager {
  position: relative;
  display: flex;
  width: min(560px, 100%);
  max-height: 80vh;
  flex-direction: column;
  gap: 14px;
  padding: 18px 20px 22px;
  overflow-y: auto;
  border: 1px solid var(--border);
  border-radius: 16px;
  background: var(--surface);
  box-shadow: 0 24px 60px rgb(15 23 42 / 28%);
  outline: none;
}

.manager-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}

h2 {
  margin: 0;
  color: var(--text);
  font-size: 16px;
}

.close {
  width: 28px;
  height: 28px;
  border: 0;
  border-radius: 8px;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 18px;
  line-height: 1;
}

.close:hover {
  color: var(--text);
  background: var(--surface-soft);
}

.intro {
  margin: 0;
  color: var(--muted);
  font-size: 12px;
  line-height: 1.6;
}

.create-form,
.edit-form {
  display: flex;
  align-items: center;
  gap: 8px;
}

input[type="text"] {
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

input[type="color"] {
  width: 38px;
  height: 32px;
  padding: 2px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface);
}

button {
  padding: 6px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}

.primary {
  border-color: var(--accent);
  color: #fff;
  background: var(--accent);
  font-weight: 600;
}

.danger {
  color: var(--danger);
}

.notice {
  padding: 7px 10px;
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  font-size: 12px;
}

.notice.error {
  color: var(--danger);
  background: var(--danger-soft);
}

.project-list {
  display: grid;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.project-row {
  display: flex;
  min-height: 40px;
  align-items: center;
  gap: 10px;
  padding: 6px 8px;
  border: 1px solid var(--border);
  border-radius: 10px;
}

.swatch {
  width: 12px;
  height: 12px;
  flex: none;
  border-radius: 50%;
}

.name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  color: var(--text);
  font-size: 13px;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.badge {
  padding: 1px 8px;
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  font-size: 11px;
}

.actions {
  display: flex;
  gap: 6px;
}

.project-row .actions button {
  padding: 4px 9px;
}

.empty {
  margin: 0;
  color: var(--muted);
  font-size: 12px;
  text-align: center;
}
</style>
