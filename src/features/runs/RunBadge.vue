<script setup lang="ts">
import { computed } from "vue";

import type { Run } from "../../api/schemas";

const props = defineProps<{
  run: Pick<Run, "status" | "cancel_requested_at" | "queue_position">;
}>();

const label = computed(() => {
  if (props.run.status === "running" && props.run.cancel_requested_at) {
    return "取消中";
  }
  switch (props.run.status) {
    case "queued":
      return props.run.queue_position
        ? `排队中 · 第 ${props.run.queue_position} 位`
        : "排队中";
    case "running":
      return "运行中";
    case "succeeded":
      return "成功";
    case "failed":
      return "失败";
    case "cancelled":
      return "已取消";
    default:
      return props.run.status;
  }
});
</script>

<template>
  <span
    class="run-badge"
    :class="run.status"
    :aria-label="`运行状态：${label}`"
    :title="label"
  >
    <span class="dot" aria-hidden="true" />
    {{ label }}
  </span>
</template>

<style scoped>
.run-badge {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border: 1px solid var(--border);
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  font-size: 11px;
  font-weight: 600;
  line-height: 1.5;
  white-space: nowrap;
}

.dot {
  width: 6px;
  height: 6px;
  border-radius: 999px;
  background: currentColor;
}

.queued {
  color: var(--muted);
}

.running {
  border-color: rgb(59 130 246 / 35%);
  color: var(--accent-strong);
  background: rgb(59 130 246 / 10%);
}

.running .dot {
  animation: pulse 1.2s ease-in-out infinite;
}

.succeeded {
  border-color: rgb(34 197 94 / 30%);
  color: rgb(21 128 61);
  background: rgb(34 197 94 / 10%);
}

.failed {
  border-color: rgb(220 38 38 / 30%);
  color: var(--danger);
  background: var(--danger-soft);
}

.cancelled {
  color: var(--muted);
}

@keyframes pulse {
  0%,
  100% {
    opacity: 1;
  }
  50% {
    opacity: 0.25;
  }
}
</style>
