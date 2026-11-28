<script setup lang="ts">
// One comment in the issue timeline. Handles its own edit, delete, and reply
// composers so the timeline only has to order and nest the cards.

import { computed, ref } from "vue";

import { errorMessage } from "../../api/errors";
import type { Comment } from "../../api/schemas";

const props = defineProps<{
  /** Comment to render. */
  comment: Comment;
  /** Replaces the comment body. */
  edit: (commentId: string, body: string) => Promise<void>;
  /** Deletes the comment and its direct replies. */
  remove: (commentId: string) => Promise<void>;
  /** Adds a reply; only top-level comments receive this. */
  reply?: (body: string) => Promise<void>;
  /** Renders a reply with a tighter layout. */
  compact?: boolean;
  /** Disables every write while the local API is unavailable. */
  readOnly?: boolean;
}>();

const editing = ref(false);
const editBody = ref("");
const editBusy = ref(false);
const editError = ref("");

const deleting = ref(false);
const deleteBusy = ref(false);
const deleteError = ref("");

const replying = ref(false);
const replyBody = ref("");
const replyBusy = ref(false);
const replyError = ref("");

/** Only user-authored comments are editable from this client. */
const canManage = computed(
  () => props.comment.author_type === "user" && !props.readOnly,
);
const edited = computed(
  () => props.comment.updated_at !== props.comment.created_at,
);

const authorName = computed(() => {
  if (props.comment.author_name) {
    return props.comment.author_name;
  }
  switch (props.comment.author_type) {
    case "user":
      return "我";
    case "agent":
      return "Agent";
    default:
      return "系统";
  }
});

/** Short local timestamp; the exact RFC 3339 value stays in `datetime`. */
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

function startEdit(): void {
  editing.value = true;
  editBody.value = props.comment.body;
  editError.value = "";
  deleting.value = false;
}

function cancelEdit(): void {
  editing.value = false;
  editBody.value = "";
  editError.value = "";
}

async function submitEdit(): Promise<void> {
  const trimmed = editBody.value.trim();
  if (!trimmed || editBusy.value) {
    return;
  }
  editBusy.value = true;
  editError.value = "";
  try {
    await props.edit(props.comment.id, trimmed);
    editing.value = false;
    editBody.value = "";
  } catch (failure) {
    editError.value = `保存评论失败：${errorMessage(failure)}`;
  } finally {
    editBusy.value = false;
  }
}

async function confirmDelete(): Promise<void> {
  if (deleteBusy.value) {
    return;
  }
  deleteBusy.value = true;
  deleteError.value = "";
  try {
    await props.remove(props.comment.id);
  } catch (failure) {
    deleteError.value = `删除评论失败：${errorMessage(failure)}`;
    deleting.value = false;
  } finally {
    deleteBusy.value = false;
  }
}

function startReply(): void {
  replying.value = true;
  replyBody.value = "";
  replyError.value = "";
}

function cancelReply(): void {
  replying.value = false;
  replyBody.value = "";
  replyError.value = "";
}

async function submitReply(): Promise<void> {
  const trimmed = replyBody.value.trim();
  if (!trimmed || replyBusy.value || !props.reply) {
    return;
  }
  replyBusy.value = true;
  replyError.value = "";
  try {
    await props.reply(trimmed);
    replying.value = false;
    replyBody.value = "";
  } catch (failure) {
    replyError.value = `回复失败：${errorMessage(failure)}`;
  } finally {
    replyBusy.value = false;
  }
}
</script>

<template>
  <article class="comment" :class="{ compact }" :data-comment-id="comment.id">
    <header class="comment-head">
      <span class="comment-author">{{ authorName }}</span>
      <time class="comment-time" :datetime="comment.created_at">
        {{ formatTime(comment.created_at) }}
      </time>
      <span v-if="edited" class="comment-edited">已编辑</span>
    </header>

    <div v-if="editing" class="comment-editor">
      <textarea
        v-model="editBody"
        aria-label="编辑评论"
        maxlength="20000"
        :disabled="editBusy"
      />
      <p v-if="editError" class="comment-note error" role="alert">{{ editError }}</p>
      <div class="comment-actions">
        <button
          type="button"
          :disabled="!editBody.trim() || editBusy"
          @click="submitEdit"
        >
          {{ editBusy ? "保存中…" : "保存" }}
        </button>
        <button type="button" :disabled="editBusy" @click="cancelEdit">取消</button>
      </div>
    </div>

    <template v-else>
      <p class="comment-body">{{ comment.body }}</p>
      <div v-if="(reply && !readOnly) || canManage" class="comment-actions">
        <button v-if="reply && !readOnly" type="button" @click="startReply">回复</button>
        <button v-if="canManage" type="button" @click="startEdit">编辑</button>
        <button
          v-if="canManage && !deleting"
          type="button"
          class="danger"
          @click="deleting = true"
        >
          删除
        </button>
        <button
          v-if="canManage && deleting"
          type="button"
          class="danger"
          :disabled="deleteBusy"
          @click="confirmDelete"
        >
          {{ deleteBusy ? "删除中…" : "确认删除" }}
        </button>
        <button v-if="deleting" type="button" :disabled="deleteBusy" @click="deleting = false">
          取消
        </button>
      </div>
      <p v-if="deleteError" class="comment-note error" role="alert">{{ deleteError }}</p>
    </template>

    <div v-if="replying" class="reply-composer">
      <textarea
        v-model="replyBody"
        aria-label="回复评论"
        maxlength="20000"
        placeholder="回复这条评论…"
        :disabled="replyBusy"
      />
      <p v-if="replyError" class="comment-note error" role="alert">{{ replyError }}</p>
      <div class="comment-actions">
        <button
          type="button"
          :disabled="!replyBody.trim() || replyBusy"
          @click="submitReply"
        >
          {{ replyBusy ? "发表中…" : "发表回复" }}
        </button>
        <button type="button" :disabled="replyBusy" @click="cancelReply">取消</button>
      </div>
    </div>
  </article>
</template>

<style scoped>
.comment {
  display: grid;
  gap: 6px;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface);
  font-size: 12px;
}

.comment.compact {
  background: var(--surface-soft);
}

.comment-head {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 8px;
}

.comment-author {
  color: var(--text);
  font-weight: 600;
}

.comment-time,
.comment-edited {
  color: var(--muted);
  font-size: 11px;
}

.comment-edited {
  padding: 0 5px;
  border-radius: 999px;
  background: var(--border);
}

.comment-body {
  margin: 0;
  color: var(--text);
  line-height: 1.6;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}

.comment-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.comment-actions button {
  padding: 3px 9px;
  border: 1px solid var(--border);
  border-radius: 7px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.comment-actions button.danger {
  border-color: rgb(220 38 38 / 40%);
  color: var(--danger);
}

.comment-actions button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}

.comment-editor,
.reply-composer {
  display: grid;
  gap: 6px;
}

.comment-editor textarea,
.reply-composer textarea {
  min-height: 64px;
  padding: 7px 9px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
  resize: vertical;
}

.comment-editor textarea:focus-visible,
.reply-composer textarea:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.comment-note {
  margin: 0;
  color: var(--muted);
  font-size: 12px;
}

.comment-note.error {
  color: var(--danger);
}
</style>
