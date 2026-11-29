<script setup lang="ts">
import { computed, ref, watch } from "vue";

import type { Agent, Issue, Run, RunEvent } from "../../api/schemas";
import RunBadge from "./RunBadge.vue";
import RunButton from "./RunButton.vue";
import RunTimeline from "./RunTimeline.vue";
import { isActiveRun } from "./useRuns";

const props = defineProps<{
  issue: Issue;
  agents: readonly Agent[];
  /** Run history, newest first. */
  runs: readonly Run[];
  /** The issue's queued or running run, if any. */
  currentRun?: Run;
  eventsFor: (runId: string) => readonly RunEvent[];
  loadEvents: (runId: string) => Promise<void>;
  start: (agentId: string) => void;
  cancel: (runId: string) => Promise<void>;
  readOnly?: boolean;
  openSettings?: () => void;
}>();

const selectedRunId = ref<string | null>(null);
const confirmingCancel = ref(false);
const cancelling = ref(false);

const activeRun = computed<Run | undefined>(() => {
  if (props.currentRun && isActiveRun(props.currentRun)) {
    return props.currentRun;
  }
  return props.runs.find((run) => isActiveRun(run));
});

const selectedRun = computed<Run | undefined>(
  () =>
    props.runs.find((run) => run.id === selectedRunId.value) ??
    props.currentRun ??
    props.runs[0],
);

const events = computed<readonly RunEvent[]>(() => {
  const run = selectedRun.value;
  return run ? props.eventsFor(run.id) : [];
});

const history = computed(() => props.runs.slice(0, 10));

watch(
  () => props.currentRun?.id,
  (id) => {
    if (id) {
      selectedRunId.value = id;
    }
  },
  { immediate: true },
);

watch(
  () => selectedRun.value?.id,
  (id) => {
    confirmingCancel.value = false;
    if (id) {
      void props.loadEvents(id);
    }
  },
  { immediate: true },
);

function selectRun(runId: string): void {
  selectedRunId.value = runId;
}

async function confirmCancel(): Promise<void> {
  const run = selectedRun.value;
  // Cancel the run the user is looking at, never some other active run: the
  // history list stays browsable while another run is in flight.
  if (!run || !isActiveRun(run)) {
    return;
  }
  cancelling.value = true;
  try {
    await props.cancel(run.id);
    confirmingCancel.value = false;
  } finally {
    cancelling.value = false;
  }
}

function agentName(agentId: string): string {
  return props.agents.find((agent) => agent.id === agentId)?.name ?? "智能体";
}

function durationText(run: Run): string {
  const start = Date.parse(run.started_at ?? run.created_at);
  const end = run.ended_at ? Date.parse(run.ended_at) : Date.now();
  if (!Number.isFinite(start) || !Number.isFinite(end) || end < start) {
    return "";
  }
  const seconds = Math.round((end - start) / 1000);
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

function costText(run: Run): string {
  return run.cost_usd === null ? "" : `$${run.cost_usd.toFixed(4)}`;
}

function createdText(run: Run): string {
  const date = new Date(run.created_at);
  return Number.isNaN(date.getTime()) ? run.created_at : date.toLocaleString();
}
</script>

<template>
  <section class="run-panel" data-test="run-panel" aria-label="运行记录">
    <header class="run-head">
      <div>
        <h3>运行</h3>
        <p class="hint">
          {{ activeRun ? "当前运行" : runs.length > 0 ? "最近运行" : "还没有运行记录" }}
        </p>
      </div>
      <div class="run-head-actions">
        <RunButton
          :issue="issue"
          :agents="agents"
          :disabled="Boolean(activeRun) || readOnly"
          :label="runs.length > 0 ? '重跑' : '运行'"
          @start="start"
          @open-settings="openSettings?.()"
        />
      </div>
    </header>

    <template v-if="selectedRun">
      <div class="run-summary">
        <RunBadge :run="selectedRun" />
        <span class="meta">{{ agentName(selectedRun.agent_id) }}</span>
        <span v-if="durationText(selectedRun)" class="meta">
          {{ durationText(selectedRun) }}
        </span>
        <span v-if="costText(selectedRun)" class="meta">
          {{ costText(selectedRun) }}
        </span>
        <span v-if="selectedRun.branch" class="branch" :title="selectedRun.branch">
          {{ selectedRun.branch }}
        </span>
      </div>

      <p v-if="selectedRun.error_message" class="run-error" role="alert">
        <strong v-if="selectedRun.error_code">{{ selectedRun.error_code }}：</strong>
        {{ selectedRun.error_message }}
      </p>

      <div v-if="isActiveRun(selectedRun)" class="cancel-area">
        <template v-if="!confirmingCancel">
          <button
            type="button"
            class="danger"
            data-test="run-cancel"
            :disabled="readOnly || cancelling"
            @click="confirmingCancel = true"
          >
            取消运行
          </button>
        </template>
        <template v-else>
          <span class="confirm-text">取消后当前进程会被终止，确定吗？</span>
          <button
            type="button"
            class="danger"
            data-test="run-cancel-confirm"
            :disabled="cancelling"
            @click="confirmCancel"
          >
            {{ cancelling ? "取消中…" : "确认取消" }}
          </button>
          <button type="button" :disabled="cancelling" @click="confirmingCancel = false">
            返回
          </button>
        </template>
      </div>

      <RunTimeline :events="events" />

      <div v-if="history.length > 0" class="history">
        <h4>历史</h4>
        <ul>
          <li v-for="run in history" :key="run.id">
            <button
              type="button"
              class="history-item"
              :class="{ active: run.id === selectedRun.id }"
              data-test="run-history-item"
              @click="selectRun(run.id)"
            >
              <RunBadge :run="run" />
              <span class="history-time">{{ createdText(run) }}</span>
              <span v-if="run.cost_usd !== null" class="history-cost">
                {{ costText(run) }}
              </span>
              <span v-if="run.error_code" class="history-error">{{ run.error_code }}</span>
            </button>
          </li>
        </ul>
      </div>
    </template>

    <p v-else class="empty">
      点击「运行」启动一次智能体执行；实时日志会显示在这里。
    </p>
  </section>
</template>

<style scoped>
.run-panel {
  display: grid;
  gap: 10px;
  padding: 14px 20px;
  border-top: 1px solid var(--border);
}

.run-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}

h3 {
  margin: 0;
  color: var(--text);
  font-size: 13px;
  font-weight: 600;
}

h4 {
  margin: 0 0 6px;
  color: var(--muted);
  font-size: 11px;
  font-weight: 600;
}

.hint {
  margin: 2px 0 0;
  color: var(--muted);
  font-size: 11px;
}

.run-head-actions {
  display: flex;
  gap: 6px;
}

.run-summary {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  color: var(--muted);
  font-size: 11px;
}

.meta {
  font-variant-numeric: tabular-nums;
}

.branch {
  max-width: 100%;
  overflow: hidden;
  padding: 2px 7px;
  border: 1px solid var(--border);
  border-radius: 6px;
  color: var(--accent-strong);
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 10px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.run-error {
  margin: 0;
  padding: 8px 10px;
  border: 1px solid rgb(220 38 38 / 25%);
  border-radius: 8px;
  color: var(--danger);
  background: var(--danger-soft);
  font-size: 11px;
  line-height: 1.5;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.cancel-area {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}

.confirm-text {
  color: var(--muted);
  font-size: 11px;
}

.cancel-area button {
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 11px;
}

.cancel-area button.danger {
  border-color: rgb(220 38 38 / 35%);
  color: var(--danger);
}

.cancel-area button:disabled {
  cursor: wait;
  opacity: 0.5;
}

.history ul {
  display: grid;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.history-item {
  display: flex;
  width: 100%;
  align-items: center;
  gap: 8px;
  padding: 4px 8px;
  border: 1px solid transparent;
  border-radius: 7px;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 11px;
  text-align: left;
}

.history-item:hover,
.history-item.active {
  border-color: var(--border);
  background: var(--surface-soft);
}

.history-time {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.history-cost,
.history-error {
  margin-left: auto;
  font-variant-numeric: tabular-nums;
}

.history-error {
  color: var(--danger);
}

.empty {
  margin: 0;
  padding: 12px;
  border: 1px dashed var(--border);
  border-radius: 8px;
  color: var(--muted);
  font-size: 12px;
  text-align: center;
}
</style>
