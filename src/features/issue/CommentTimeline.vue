<script setup lang="ts">
// Timeline of the issue detail panel: comments and backend-recorded activity,
// merged by timestamp. One level of replies nests under its parent comment;
// activity rows are rendered as plain text so the backend stays the audit
// source and no server string becomes markup.

import { computed, ref } from "vue";

import { errorMessage } from "../../api/errors";
import type {
  Activity,
  ActivityChange,
  Comment,
  StatusDefinition,
} from "../../api/schemas";
import { priorityDisplay } from "../../shared/priority";
import CommentCard from "./CommentCard.vue";

const props = defineProps<{
  /** Every comment of the issue, replies included. */
  comments: readonly Comment[];
  /** Whether the comment query is still loading. */
  commentsPending?: boolean;
  /** Comment query failure, if any. */
  commentsError?: string;
  /** Backend-recorded activity of the issue. */
  activity: readonly Activity[];
  /** Whether the activity query is still loading. */
  activityPending?: boolean;
  /** Activity query failure, if any. */
  activityError?: string;
  /** Workflow statuses, used to translate status keys in activity text. */
  statuses: readonly StatusDefinition[];
  /** Disables writes when the local API is unavailable. */
  readOnly?: boolean;
  /** Adds a top-level comment or a reply. */
  addComment: (body: string, parentId?: string | null) => Promise<void>;
  /** Replaces a comment body. */
  editComment: (commentId: string, body: string) => Promise<void>;
  /** Deletes a comment and its direct replies. */
  deleteComment: (commentId: string) => Promise<void>;
}>();

const body = ref("");
const submitting = ref(false);
const composerError = ref("");
/** Parents whose replies are hidden; replies start expanded. */
const collapsed = ref<ReadonlySet<string>>(new Set());

interface TimelineEntry {
  key: string;
  id: string;
  at: string;
  kind: "comment" | "activity";
  comment: Comment | null;
  activity: Activity | null;
}

/** Groups replies by parent id, oldest first. */
const repliesByParent = computed(() => {
  const groups = new Map<string, Comment[]>();
  for (const comment of props.comments) {
    if (comment.parent_id === null) {
      continue;
    }
    const list = groups.get(comment.parent_id) ?? [];
    list.push(comment);
    groups.set(comment.parent_id, list);
  }
  for (const list of groups.values()) {
    list.sort(compareComments);
  }
  return groups;
});

/** Top-level comments and activity, merged and ordered by timestamp. */
const entries = computed<TimelineEntry[]>(() => {
  const merged: TimelineEntry[] = [];

  for (const comment of props.comments) {
    if (comment.parent_id !== null) {
      continue;
    }
    merged.push({
      key: `comment-${comment.id}`,
      id: comment.id,
      at: comment.created_at,
      kind: "comment",
      comment,
      activity: null,
    });
  }
  for (const activity of props.activity) {
    merged.push({
      key: `activity-${activity.id}`,
      id: activity.id,
      at: activity.created_at,
      kind: "activity",
      comment: null,
      activity,
    });
  }

  return merged.sort((left, right) => {
    if (left.at !== right.at) {
      return left.at < right.at ? -1 : 1;
    }
    return left.id.localeCompare(right.id);
  });
});

function compareComments(left: Comment, right: Comment): number {
  if (left.created_at !== right.created_at) {
    return left.created_at < right.created_at ? -1 : 1;
  }
  return left.id.localeCompare(right.id);
}

function repliesOf(commentId: string): Comment[] {
  return repliesByParent.value.get(commentId) ?? [];
}

function toggleReplies(commentId: string): void {
  const next = new Set(collapsed.value);
  if (next.has(commentId)) {
    next.delete(commentId);
  } else {
    next.add(commentId);
  }
  collapsed.value = next;
}

/** Template helpers that narrow the optional entry payloads. */
function commentOf(entry: TimelineEntry): Comment {
  return entry.comment as Comment;
}

function activityOf(entry: TimelineEntry): Activity {
  return entry.activity as Activity;
}

/** Curried reply action for one top-level comment. */
function replyTo(commentId: string): (text: string) => Promise<void> {
  return (text) => props.addComment(text, commentId);
}

function valueString(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function statusName(key: string): string {
  if (!key) {
    return "未知状态";
  }
  return props.statuses.find((status) => status.key === key)?.name ?? key;
}

function changesOf(activity: Activity): ActivityChange[] {
  const raw = activity.payload.changes;
  return Array.isArray(raw) ? (raw as ActivityChange[]) : [];
}

function describeChange(change: ActivityChange): string {
  switch (change.field) {
    case "title":
      return `标题（${valueString(change.from) || "空"} → ${valueString(change.to) || "空"}）`;
    case "description":
      return "描述";
    case "priority":
      return `优先级（${priorityDisplay(valueString(change.from)).label} → ${
        priorityDisplay(valueString(change.to)).label
      }）`;
    case "due_date":
      return `截止日期（${valueString(change.from) || "未设置"} → ${
        valueString(change.to) || "未设置"
      }）`;
    case "parent_id":
      return "父任务";
    case "labels":
      return "标签";
    default:
      return change.field;
  }
}

/** Human-readable text for one activity row. */
function activityText(activity: Activity): string {
  switch (activity.kind) {
    case "created":
      return "创建了任务";
    case "archived":
      return "归档了任务";
    case "moved": {
      const from = statusName(valueString(activity.payload.from));
      const to = statusName(valueString(activity.payload.to));
      return `状态从「${from}」改为「${to}」`;
    }
    case "updated": {
      const changes = changesOf(activity);
      if (changes.length === 0) {
        return "更新了任务";
      }
      return `更新了${changes.map(describeChange).join("、")}`;
    }
    default:
      return `活动：${activity.kind}`;
  }
}

function formatTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return value;
  }
  return date.toLocaleString("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

async function submit(): Promise<void> {
  const trimmed = body.value.trim();
  if (!trimmed || submitting.value || props.readOnly) {
    return;
  }
  submitting.value = true;
  composerError.value = "";
  try {
    await props.addComment(trimmed, null);
    body.value = "";
  } catch (failure) {
    composerError.value = `发表评论失败：${errorMessage(failure)}`;
  } finally {
    submitting.value = false;
  }
}
</script>

<template>
  <section class="timeline" aria-label="评论与活动">
    <div class="timeline-head">
      <span class="row-label">评论与活动</span>
      <span class="timeline-count">{{ comments.length }} 条评论 · {{ activity.length }} 条活动</span>
    </div>

    <p v-if="commentsError || activityError" class="timeline-note error" role="alert">
      {{ commentsError || activityError }}
    </p>
    <p v-if="commentsPending || activityPending" class="timeline-note">正在加载评论与活动…</p>
    <p v-else-if="entries.length === 0" class="timeline-note">暂无评论与活动</p>

    <ol v-else class="timeline-list">
      <li v-for="entry in entries" :key="entry.key" class="timeline-item">
        <div v-if="entry.kind === 'activity'" class="timeline-activity">
          <span class="activity-text">{{ activityText(activityOf(entry)) }}</span>
          <time class="activity-time" :datetime="entry.at">{{ formatTime(entry.at) }}</time>
        </div>

        <template v-else>
          <CommentCard
            :comment="commentOf(entry)"
            :read-only="readOnly"
            :edit="editComment"
            :remove="deleteComment"
            :reply="replyTo(commentOf(entry).id)"
          />

          <div v-if="repliesOf(commentOf(entry).id).length > 0" class="replies">
            <button
              type="button"
              class="reply-toggle"
              @click="toggleReplies(commentOf(entry).id)"
            >
              {{ collapsed.has(commentOf(entry).id) ? "展开回复" : "收起回复" }}（{{
                repliesOf(commentOf(entry).id).length
              }}）
            </button>
            <div v-if="!collapsed.has(commentOf(entry).id)" class="reply-list">
              <CommentCard
                v-for="reply in repliesOf(commentOf(entry).id)"
                :key="reply.id"
                :comment="reply"
                :read-only="readOnly"
                compact
                :edit="editComment"
                :remove="deleteComment"
              />
            </div>
          </div>
        </template>
      </li>
    </ol>

    <div class="timeline-composer">
      <textarea
        v-model="body"
        aria-label="新增评论"
        maxlength="20000"
        placeholder="写下评论…"
        :disabled="submitting || readOnly"
      />
      <p v-if="composerError" class="timeline-note error" role="alert">{{ composerError }}</p>
      <div class="composer-actions">
        <button
          type="button"
          :disabled="!body.trim() || submitting || readOnly"
          @click="submit"
        >
          {{ submitting ? "发表中…" : "发表评论" }}
        </button>
      </div>
    </div>
  </section>
</template>

<style scoped>
.timeline {
  display: grid;
  gap: 8px;
  padding: 0 20px 16px;
}

.timeline-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
}

.row-label {
  color: var(--muted);
  font-size: 12px;
}

.timeline-count {
  color: var(--muted);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}

.timeline-list {
  display: grid;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.timeline-item {
  display: grid;
  gap: 6px;
}

.timeline-activity {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 8px;
  padding: 6px 10px;
  border-left: 3px solid var(--border);
  color: var(--muted);
  font-size: 12px;
}

.activity-text {
  color: var(--text);
  overflow-wrap: anywhere;
}

.activity-time {
  font-size: 11px;
}

.replies {
  display: grid;
  gap: 6px;
  margin-left: 18px;
  padding-left: 10px;
  border-left: 1px dashed var(--border);
}

.reply-toggle {
  justify-self: start;
  padding: 2px 8px;
  border: 1px solid var(--border);
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 11px;
}

.reply-list {
  display: grid;
  gap: 6px;
}

.timeline-note {
  margin: 0;
  color: var(--muted);
  font-size: 12px;
}

.timeline-note.error {
  color: var(--danger);
}

.timeline-composer {
  display: grid;
  gap: 6px;
}

.timeline-composer textarea {
  min-height: 72px;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
  resize: vertical;
}

.timeline-composer textarea:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.composer-actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
}

.composer-actions button {
  padding: 6px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}

.composer-actions button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}
</style>
