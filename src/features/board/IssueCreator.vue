<script setup lang="ts">
import { nextTick, onMounted, ref, watch } from "vue";

const props = defineProps<{
  /** Column key the new issue will start in. */
  status: string;
  /** Disables the form while the create request is in flight. */
  saving?: boolean;
  /** Field errors from a rejected create request. */
  serverErrors?: Record<string, string>;
}>();

const emit = defineEmits<{
  create: [title: string];
  cancel: [];
}>();

const title = ref("");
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
    localError.value = "";
    void focusInput();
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
  emit("create", trimmed);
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
