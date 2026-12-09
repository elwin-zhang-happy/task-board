<script setup lang="ts">
import { nextTick, onMounted, ref, watch } from "vue";

import type { Project } from "../../api/schemas";

const props = defineProps<{
  /** Column key the new issue will start in. */
  status: string;
  /** Projects the card can be filed under. */
  projects: readonly Project[];
  /** Project selected by the board when the creator opens. */
  projectId?: string;
  /** Disables the form while the create request is in flight. */
  saving?: boolean;
  /** Field errors from a rejected create request. */
  serverErrors?: Record<string, string>;
}>();

const emit = defineEmits<{
  create: [title: string, projectId: string];
  cancel: [];
}>();

const title = ref("");
const project = ref(props.projectId ?? "");
const input = ref<HTMLInputElement | null>(null);
const localError = ref("");

onMounted(() => {
  void focusInput();
});

// Re-focus when the creator moves to another column without closing.
watch(
  () => props.status,
  () => {
    title.value = "";
    project.value = props.projectId ?? "";
    localError.value = "";
    void focusInput();
  },
);

// The board can resolve the default project after the creator is already open.
watch(
  () => props.projectId,
  (next) => {
    if (!project.value && next) {
      project.value = next;
    }
  },
);

async function focusInput(): Promise<void> {
  await nextTick();
  input.value?.focus();
}

function submit(): void {
  const trimmed = title.value.trim();
  if (trimmed.length === 0) {
    localError.value = "标题不能为空";
    return;
  }
  if (trimmed.length > 200) {
    localError.value = "标题最多 200 个字符";
    return;
  }
  localError.value = "";
  emit("create", trimmed, project.value);
}

function errorFor(field: string): string | undefined {
  if (field === "title" && localError.value) {
    return localError.value;
  }
  return props.serverErrors?.[field];
}
</script>

<template>
  <form class="creator" @submit.prevent="submit">
    <input
      ref="input"
      v-model="title"
      type="text"
      :maxlength="200"
      placeholder="新任务标题，Enter 保存，Esc 取消"
      :disabled="saving"
      aria-label="新任务标题"
      @keydown.esc.prevent="emit('cancel')"
    />
    <label v-if="projects.length > 0" class="project-field">
      <span>项目</span>
      <select v-model="project" :disabled="saving" aria-label="项目">
        <option v-for="item in projects" :key="item.id" :value="item.id">
          {{ item.name }}
        </option>
      </select>
    </label>
    <p v-if="errorFor('project_id')" class="error" role="alert">
      {{ errorFor("project_id") }}
    </p>
    <p v-if="errorFor('title')" class="error" role="alert">
      {{ errorFor("title") }}
    </p>
    <div class="actions">
      <button type="submit" class="primary" :disabled="saving">
        {{ saving ? "创建中…" : "创建" }}
      </button>
      <button type="button" :disabled="saving" @click="emit('cancel')">取消</button>
    </div>
  </form>
</template>

<style scoped>
.creator {
  display: grid;
  gap: 8px;
  padding: 10px;
  border: 1px dashed var(--border);
  border-radius: 12px;
  background: var(--surface-soft);
}

input {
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

input:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.project-field {
  display: flex;
  align-items: center;
  gap: 8px;
  color: var(--muted);
  font-size: 12px;
}

.project-field select {
  flex: 1;
  min-width: 0;
  padding: 5px 8px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 12px;
}

.error {
  margin: 0;
  color: var(--danger);
  font-size: 12px;
}

.actions {
  display: flex;
  gap: 8px;
}

button {
  padding: 5px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.primary {
  border-color: var(--accent);
  color: #fff;
  background: var(--accent);
  font-weight: 600;
}

button:disabled {
  cursor: wait;
  opacity: 0.6;
}
</style>
