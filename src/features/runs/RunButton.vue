<script setup lang="ts">
import { computed, ref, watch } from "vue";

import type { Agent, Issue } from "../../api/schemas";

const props = withDefaults(
  defineProps<{
    issue: Pick<Issue, "id" | "number" | "title">;
    agents: readonly Agent[];
    /** Disables the trigger while an unrelated write is in flight. */
    disabled?: boolean;
    /** Trigger text; `运行` on cards and `重跑` in the panel. */
    label?: string;
    /** Smaller trigger used inside a card header. */
    compact?: boolean;
  }>(),
  { disabled: false, label: "运行", compact: false },
);

const emit = defineEmits<{
  start: [agentId: string];
  openSettings: [];
}>();

const open = ref(false);
const selectedId = ref("");

const enabledAgents = computed(() =>
  props.agents.filter((agent) => agent.enabled && agent.cli_available !== false),
);
const selectedAgent = computed(() =>
  enabledAgents.value.find((agent) => agent.id === selectedId.value),
);

watch(
  enabledAgents,
  (agents) => {
    if (!agents.some((agent) => agent.id === selectedId.value)) {
      selectedId.value = agents[0]?.id ?? "";
    }
  },
  { immediate: true },
);

function openDialog(): void {
  if (props.disabled) {
    return;
  }
  open.value = true;
}

function confirm(): void {
  if (!selectedAgent.value) {
    return;
  }
  open.value = false;
  emit("start", selectedAgent.value.id);
}

function goToSettings(): void {
  open.value = false;
  emit("openSettings");
}
</script>

<template>
  <button
    type="button"
    class="run-button"
    :class="{ compact }"
    :disabled="disabled"
    :aria-haspopup="'dialog'"
    data-test="run-open"
    @click.stop="openDialog"
  >
    {{ label }}
  </button>

  <Teleport to="body">
    <div
      v-if="open"
      class="run-dialog-layer"
      data-test="run-dialog"
      @click.self="open = false"
    >
      <section
        class="run-dialog"
        role="dialog"
        aria-modal="true"
        :aria-label="`运行任务 #${issue.number}`"
        @click.stop
      >
        <header>
          <h3>运行「{{ issue.title }}」</h3>
          <button
            type="button"
            class="close"
            aria-label="关闭运行对话框"
            @click="open = false"
          >
            ×
          </button>
        </header>

        <template v-if="enabledAgents.length > 0">
          <label class="field">
            <span class="field-label">智能体</span>
            <select v-model="selectedId" data-test="run-agent" aria-label="选择智能体">
              <option v-for="agent in enabledAgents" :key="agent.id" :value="agent.id">
                {{ agent.name }}（{{ agent.permission_mode }}）
              </option>
            </select>
          </label>

          <p class="warning">
            运行会在独立的 git worktree 中启动本机智能体，它可以读写仓库文件并执行命令；
            运行结束后改动会被提交或保存为补丁。
          </p>

          <footer>
            <button
              type="button"
              class="primary"
              data-test="run-confirm"
              @click="confirm"
            >
              开始运行
            </button>
            <button type="button" @click="open = false">取消</button>
          </footer>
        </template>

        <template v-else>
          <p class="empty">
            还没有可用的智能体。先在设置中创建并启用一个，并确保 CLI 探测通过。
          </p>
          <footer>
            <button type="button" class="primary" data-test="run-settings" @click="goToSettings">
              去设置
            </button>
            <button type="button" @click="open = false">取消</button>
          </footer>
        </template>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.run-button {
  padding: 5px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--accent-strong);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
  font-weight: 600;
}

.run-button.compact {
  padding: 2px 8px;
  border-color: transparent;
  background: transparent;
  color: var(--muted);
  font-size: 12px;
  font-weight: 500;
}

.run-button.compact:hover:not(:disabled) {
  border-color: var(--border);
  color: var(--accent-strong);
}

.run-button:disabled {
  cursor: wait;
  opacity: 0.5;
}

.run-dialog-layer {
  position: fixed;
  inset: 0;
  z-index: 40;
  display: grid;
  place-items: center;
  padding: 24px;
  background: rgb(15 23 42 / 40%);
}

.run-dialog {
  width: min(460px, 100%);
  padding: 18px 20px;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface);
  box-shadow: 0 24px 60px rgb(15 23 42 / 25%);
}

header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}

h3 {
  margin: 0;
  color: var(--text);
  font-size: 15px;
  font-weight: 600;
  overflow-wrap: anywhere;
}

.close {
  width: 26px;
  height: 26px;
  border: 1px solid transparent;
  border-radius: 7px;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font-size: 17px;
  line-height: 1;
}

.field {
  display: grid;
  gap: 6px;
  margin-top: 14px;
}

.field-label {
  color: var(--muted);
  font-size: 11px;
  font-weight: 600;
}

select {
  width: 100%;
  padding: 7px 9px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  font: inherit;
  font-size: 13px;
}

.warning,
.empty {
  margin: 14px 0;
  color: var(--muted);
  font-size: 12px;
  line-height: 1.6;
}

footer {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

footer button {
  padding: 6px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}

footer .primary {
  border-color: var(--accent);
  color: #fff;
  background: var(--accent);
  font-weight: 600;
}
</style>
