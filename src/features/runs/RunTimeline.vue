<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from "vue";

import type { RunEvent } from "../../api/schemas";
import { MAX_RUN_EVENTS } from "./runStore";

const props = defineProps<{
  events: readonly RunEvent[];
}>();

interface TimelineEntry {
  key: string;
  seq: number;
  kind: string;
  label: string;
  text: string;
  tool: boolean;
}

/** Fixed row height makes the window cheap to compute. */
const ROW_HEIGHT = 22;
const VIEWPORT_HEIGHT = 240;
const OVERSCAN = 8;

const viewport = ref<HTMLElement | null>(null);
const scrollTop = ref(0);
const follow = ref(true);

const entries = computed(() => buildEntries(props.events));
const truncated = computed(
  () =>
    props.events.length > MAX_RUN_EVENTS ||
    (props.events.length > 0 && props.events[0].seq > 1),
);

const visible = computed(() => {
  const start = Math.max(0, Math.floor(scrollTop.value / ROW_HEIGHT) - OVERSCAN);
  const count = Math.ceil(VIEWPORT_HEIGHT / ROW_HEIGHT) + OVERSCAN * 2;
  return entries.value
    .slice(start, start + count)
    .map((entry, offset) => ({ ...entry, index: start + offset }));
});

function onScroll(): void {
  const element = viewport.value;
  if (!element) {
    return;
  }
  scrollTop.value = element.scrollTop;
  follow.value =
    element.scrollTop + element.clientHeight >= element.scrollHeight - 12;
}

function scrollToBottom(): void {
  follow.value = true;
  void nextTick(() => {
    const element = viewport.value;
    if (element) {
      element.scrollTop = element.scrollHeight;
      scrollTop.value = element.scrollTop;
    }
  });
}

watch(
  () => entries.value.length,
  () => {
    if (follow.value) {
      scrollToBottom();
    }
  },
);

onMounted(scrollToBottom);

function buildEntries(events: readonly RunEvent[]): TimelineEntry[] {
  const limited = events.slice(-MAX_RUN_EVENTS);
  const entries: TimelineEntry[] = [];

  for (const event of limited) {
    const payload = asRecord(event.payload);
    switch (event.kind) {
      case "assistant": {
        const content = asRecord(payload?.message)?.content;
        if (Array.isArray(content)) {
          for (const [index, block] of content.entries()) {
            const item = asRecord(block);
            if (item?.type === "text" && typeof item.text === "string") {
              push(entries, event, index, "助手", item.text, false);
            } else if (item?.type === "tool_use") {
              push(
                entries,
                event,
                index,
                "工具",
                toolSummary(item.name, item.input),
                true,
              );
            }
          }
        } else if (typeof payload?.text === "string") {
          push(entries, event, 0, "助手", payload.text, false);
        }
        break;
      }
      case "tool_result": {
        const text = contentText(payload);
        if (text) {
          push(entries, event, 0, "结果", text, true);
        }
        break;
      }
      case "delta": {
        const eventPayload = asRecord(payload?.event);
        const delta = asRecord(eventPayload?.delta) ?? asRecord(payload?.delta);
        const text =
          (typeof delta?.text === "string" ? delta.text : undefined) ??
          (typeof payload?.text === "string" ? payload.text : undefined);
        if (text) {
          push(entries, event, 0, "助手", text, false);
        }
        break;
      }
      case "result": {
        const failed = payload?.is_error === true;
        const text =
          typeof payload?.result === "string"
            ? payload.result
            : failed
              ? "运行失败"
              : "运行完成";
        push(
          entries,
          event,
          0,
          failed ? "失败" : "完成",
          text,
          false,
          failed ? "failed" : "succeeded",
        );
        break;
      }
      case "init": {
        const session =
          typeof payload?.session_id === "string" ? payload.session_id : "";
        const model = typeof payload?.model === "string" ? payload.model : "";
        push(
          entries,
          event,
          0,
          "会话",
          [session ? `会话 ${session}` : "运行已启动", model].filter(Boolean).join(" · "),
          false,
        );
        break;
      }
      case "stderr": {
        const line = typeof payload?.line === "string" ? payload.line : "";
        if (line) {
          push(entries, event, 0, "错误输出", line, false);
        }
        break;
      }
      case "raw": {
        const line = typeof payload?.line === "string" ? payload.line : "";
        if (line) {
          push(entries, event, 0, "原始", line, false);
        }
        break;
      }
      case "warning": {
        const message =
          typeof payload?.message === "string" ? payload.message : "运行事件过多";
        push(entries, event, 0, "警告", message, false);
        break;
      }
      default: {
        push(entries, event, 0, event.kind, JSON.stringify(payload ?? event.payload), false);
      }
    }
  }

  return entries;
}

function push(
  entries: TimelineEntry[],
  event: RunEvent,
  index: number,
  label: string,
  text: string,
  tool: boolean,
  kind = event.kind,
): void {
  const oneLine = text.replace(/\s+/g, " ").trim();
  if (!oneLine) {
    return;
  }
  entries.push({
    key: `${event.seq}-${index}`,
    seq: event.seq,
    kind,
    label,
    text: oneLine.length > 500 ? `${oneLine.slice(0, 500)}…` : oneLine,
    tool,
  });
}

function contentText(payload: Record<string, unknown> | null): string {
  const content = asRecord(payload?.message)?.content ?? payload?.content;
  if (typeof content === "string") {
    return content;
  }
  if (Array.isArray(content)) {
    return content
      .map((block) => {
        const item = asRecord(block);
        if (typeof item?.text === "string") {
          return item.text;
        }
        if (typeof item?.content === "string") {
          return item.content;
        }
        return "";
      })
      .filter(Boolean)
      .join(" ");
  }
  return typeof payload?.text === "string" ? payload.text : "";
}

function toolSummary(name: unknown, input: unknown): string {
  const tool = typeof name === "string" ? name : "工具";
  const record = asRecord(input);
  const detail =
    (typeof record?.command === "string" && record.command) ||
    (typeof record?.path === "string" && record.path) ||
    (typeof record?.file_path === "string" && record.file_path) ||
    "";
  return detail ? `${tool}: ${detail}` : tool;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object"
    ? (value as Record<string, unknown>)
    : null;
}
</script>

<template>
  <div class="run-timeline">
    <p v-if="entries.length === 0" class="empty" role="status">等待运行日志…</p>

    <div
      v-else
      ref="viewport"
      class="viewport"
      data-test="run-timeline"
      :data-total="entries.length"
      @scroll.passive="onScroll"
    >
      <div class="spacer" :style="{ height: `${entries.length * ROW_HEIGHT}px` }">
        <div
          v-for="entry in visible"
          :key="entry.key"
          class="row"
          :class="[entry.kind, { tool: entry.tool }]"
          :style="{ transform: `translateY(${entry.index * ROW_HEIGHT}px)` }"
          :title="entry.text"
        >
          <span class="label">{{ entry.label }}</span>
          <span class="text">{{ entry.text }}</span>
        </div>
      </div>
    </div>

    <div class="timeline-foot">
      <span v-if="truncated">仅显示最近 {{ MAX_RUN_EVENTS }} 条</span>
      <button
        v-if="!follow && entries.length > 0"
        type="button"
        class="follow"
        @click="scrollToBottom"
      >
        回到底部
      </button>
    </div>
  </div>
</template>

<style scoped>
.run-timeline {
  display: grid;
  gap: 4px;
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

.viewport {
  height: 240px;
  overflow-y: auto;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: rgb(15 23 42 / 3%);
}

.spacer {
  position: relative;
  width: 100%;
}

.row {
  position: absolute;
  inset-inline: 0;
  top: 0;
  display: flex;
  align-items: center;
  gap: 8px;
  height: 22px;
  padding: 0 8px;
  border-bottom: 1px solid rgb(148 163 184 / 15%);
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 11px;
  line-height: 22px;
}

.label {
  flex: none;
  width: 52px;
  color: var(--muted);
  font-family: inherit;
  font-size: 10px;
  font-weight: 600;
}

.text {
  min-width: 0;
  overflow: hidden;
  color: var(--text);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.row.stderr .label,
.row.failed .label {
  color: var(--danger);
}

.row.failed .text {
  color: var(--danger);
}

.row.tool .text {
  color: var(--accent-strong);
}

.timeline-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  min-height: 16px;
  color: var(--muted);
  font-size: 10px;
}

.follow {
  border: 0;
  color: var(--accent-strong);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 10px;
}
</style>
