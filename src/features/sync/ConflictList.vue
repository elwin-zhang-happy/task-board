<script setup lang="ts">
import { ref } from "vue";

import type { SyncConflict } from "../../api/schemas";

const props = defineProps<{
  conflicts: SyncConflict[];
  dismissingId?: string;
}>();

const emit = defineEmits<{ dismiss: [id: string] }>();

const copiedId = ref("");
const copyError = ref("");

/** Unwraps JSON-encoded strings for display without hiding complex values. */
function displayValue(value: string | null): string {
  if (value === null || value === "") {
    return "—";
  }
  try {
    const parsed: unknown = JSON.parse(value);
    if (typeof parsed === "string") {
      return parsed;
    }
  } catch {
    // Stored values are usually JSON, but show the raw text if not.
  }
  return value;
}

async function copy(conflict: SyncConflict): Promise<void> {
  const text = displayValue(conflict.local_value);
  copyError.value = "";
  try {
    if (!navigator.clipboard?.writeText) {
      throw new Error("clipboard unavailable");
    }
    await navigator.clipboard.writeText(text);
    copiedId.value = conflict.id;
  } catch {
    copyError.value = "无法访问剪贴板，请手动选择本地值复制。";
  }
}
</script>

<template>
  <section class="conflicts" data-test="sync-conflicts">
    <header class="conflict-head">
      <h3>最近冲突</h3>
      <span class="muted small">远端胜出后本地保留的旧值，可复制后自行恢复。</span>
    </header>

    <p v-if="props.conflicts.length === 0" class="empty" data-test="sync-conflicts-empty">
      没有冲突。两端修改已按字段自动合并。
    </p>

    <ul v-else>
      <li
        v-for="conflict in props.conflicts"
        :key="conflict.id"
        data-test="sync-conflict"
      >
        <div class="conflict-main">
          <strong>{{ conflict.entity_type }} · {{ conflict.entity_id }}</strong>
          <span class="muted small">
            {{ conflict.field ?? "整条记录" }} · {{ conflict.detected_at }}
            <template v-if="conflict.remote_device">
              · 来自 {{ conflict.remote_device }}
            </template>
          </span>
        </div>
        <div class="conflict-values">
          <span>本地：{{ displayValue(conflict.local_value) }}</span>
          <span>远端：{{ displayValue(conflict.remote_value) }}</span>
        </div>
        <div class="conflict-actions">
          <button
            type="button"
            class="copy"
            data-test="sync-conflict-copy"
            @click="copy(conflict)"
          >
            {{ copiedId === conflict.id ? "已复制" : "复制本地值" }}
          </button>
          <button
            type="button"
            class="dismiss"
            data-test="sync-conflict-dismiss"
            :disabled="props.dismissingId === conflict.id"
            @click="emit('dismiss', conflict.id)"
          >
            忽略
          </button>
        </div>
      </li>
    </ul>

    <p v-if="copyError" class="copy-error" role="alert">{{ copyError }}</p>
  </section>
</template>

<style scoped>
.conflicts {
  margin-top: 18px;
  padding-top: 14px;
  border-top: 1px solid var(--border);
}

.conflict-head {
  display: flex;
  flex-direction: column;
  gap: 2px;
  margin-bottom: 10px;
}

h3 {
  margin: 0;
  font-size: 14px;
}

.muted {
  color: var(--muted);
}

.small {
  font-size: 11px;
  line-height: 1.6;
}

.empty {
  margin: 0;
  padding: 12px 14px;
  border: 1px dashed var(--border);
  border-radius: 10px;
  color: var(--muted);
  font-size: 12px;
}

ul {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
}

li {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface-soft);
  font-size: 12px;
}

.conflict-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.conflict-values {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  color: var(--muted);
  overflow-wrap: anywhere;
}

.conflict-actions {
  display: flex;
  flex: none;
  gap: 6px;
  margin-left: auto;
}

.conflict-actions button {
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.conflict-actions button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}

.copy-error {
  margin: 8px 0 0;
  color: var(--danger);
  font-size: 11px;
}

@media (max-width: 760px) {
  li {
    flex-direction: column;
    align-items: flex-start;
  }

  .conflict-actions {
    margin-left: 0;
  }
}
</style>
