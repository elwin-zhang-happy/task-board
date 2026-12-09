<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";

import { errorMessage } from "../../api/errors";
import type { CreateLabelInput, UpdateLabelInput } from "../../api/labels";
import type {
  Activity,
  Agent,
  Comment,
  Issue,
  Label,
  Project,
  Run,
  RunEvent,
  StatusDefinition,
} from "../../api/schemas";
import RunPanel from "../runs/RunPanel.vue";
import CommentTimeline from "./CommentTimeline.vue";
import IssueFields from "./IssueFields.vue";
import SubtaskSection from "./SubtaskSection.vue";
import { useIssueDraft, type DraftPatch, type IssueDraft } from "./useIssueDraft";

const props = defineProps<{
  /** Issue shown in the panel; always read from the list cache. */
  issue: Issue;
  /** Workflow statuses, in board order. */
  statuses: readonly StatusDefinition[];
  /** Accepted priority keys. */
  priorities: readonly string[];
  /** Every label of the tenant. */
  labels: readonly Label[];
  /** Every project of the tenant. */
  projects: readonly Project[];
  /** Active direct subtasks of this issue. */
  subtasks: readonly Issue[];
  /** Whether the subtask query is still loading. */
  subtasksPending?: boolean;
  /** Subtask query failure, if any. */
  subtasksError?: string;
  /** Comments of this issue, replies included. */
  comments: readonly Comment[];
  /** Whether the comment query is still loading. */
  commentsPending?: boolean;
  /** Comment query failure, if any. */
  commentsError?: string;
  /** Backend-recorded activity of this issue. */
  activity: readonly Activity[];
  /** Whether the activity query is still loading. */
  activityPending?: boolean;
  /** Activity query failure, if any. */
  activityError?: string;
  /** Adds a comment or a one-level reply. */
  addComment: (body: string, parentId?: string | null) => Promise<void>;
  /** Replaces a comment body. */
  editComment: (commentId: string, body: string) => Promise<void>;
  /** Deletes a comment and its replies. */
  deleteComment: (commentId: string) => Promise<void>;
  /** Disables writes while the local API is unavailable. */
  readOnly?: boolean;
  /** Whether an archive request is in flight. */
  archiving?: boolean;
  /** Saves the editable fields and resolves with the server copy. */
  save: (issueId: string, patch: DraftPatch) => Promise<Issue>;
  /** Moves the issue to a status and rejects when the move fails. */
  move: (issueId: string, status: string) => Promise<void>;
  /** Archives the issue. */
  archive: (issue: Issue) => Promise<void>;
  /** Creates a direct subtask under this issue. */
  createSubtask: (title: string) => Promise<void>;
  /** Creates a label for the tenant. */
  createLabel: (input: CreateLabelInput) => Promise<Label>;
  /** Renames or recolors a label. */
  renameLabel: (id: string, input: UpdateLabelInput) => Promise<Label>;
  /** Deletes a label and its associations. */
  deleteLabel: (id: string) => Promise<void>;
  /** Enabled agents that may run this issue. */
  runAgents: readonly Agent[];
  /** Run history for this issue, newest first. */
  runs: readonly Run[];
  /** The issue's active run, if any. */
  currentRun?: Run;
  /** Events already received for one run. */
  eventsFor: (runId: string) => readonly RunEvent[];
  /** Loads any missing replayed events for one run. */
  loadRunEvents: (runId: string) => Promise<void>;
  /** Starts a run with the chosen agent. */
  startRun: (agentId: string) => void;
  /** Cancels one active run. */
  cancelRun: (runId: string) => Promise<void>;
  /** Queues a follow-up message on a finished run's session. */
  followUpRun: (runId: string, message: string) => Promise<void>;
  /** Opens the settings page from the run dialog. */
  openSettings?: () => void;
  /** Closes the panel after saving anything still pending. */
  requestClose: () => void;
}>();

const confirmingArchive = ref(false);
const moveError = ref("");
const archiveError = ref("");
const panel = ref<HTMLElement | null>(null);

const draftState = useIssueDraft({
  issue: () => props.issue,
  save: (issueId, patch) => props.save(issueId, patch),
});

const draft = draftState.draft;
const busy = computed(() => draftState.saving.value);

// Keep the draft in step with edits that arrive from elsewhere (a board drop
// changing status, or a refetch with a newer copy). Unsaved edits are never
// overwritten, which `syncFrom` enforces.
watch(
  () => props.issue,
  (next) => {
    void draftState.syncFrom(next);
  },
);

function updateDraft(next: IssueDraft): void {
  draft.value = next;
}

async function changeStatus(status: string): Promise<void> {
  if (status === props.issue.status) {
    return;
  }
  moveError.value = "";
  // A pending field edit must land before the move, or the move's response
  // could carry an older revision than the save the user just made.
  await draftState.flush();
  // A failed save aborts the move: the fields are back on their confirmed
  // values (or still carry an unaccepted edit), and moving now would race the
  // save the user believes happened. Both failure kinds set one of these.
  if (draftState.error.value !== "" || draftState.dirty.value) {
    moveError.value = "字段尚未保存成功，未执行状态变更；请先修正字段后重试。";
    return;
  }
  try {
    await props.move(props.issue.id, status);
  } catch (error) {
    moveError.value = `状态变更失败：${errorMessage(error)}`;
  }
}

async function confirmArchive(): Promise<void> {
  // Archive the latest text first so nothing typed is lost with the card.
  await draftState.flush();
  confirmingArchive.value = false;
  archiveError.value = "";
  try {
    await props.archive(props.issue);
  } catch (error) {
    // The board restores the card; the panel stays open and says why.
    archiveError.value = `归档失败：${errorMessage(error)}`;
  }
}

/** Esc closes the panel; the parent flushes and closes. */
function onKeydown(event: KeyboardEvent): void {
  if (event.key !== "Escape" || event.defaultPrevented) {
    return;
  }
  event.preventDefault();
  props.requestClose();
}

onMounted(() => {
  document.addEventListener("keydown", onKeydown);
  panel.value?.focus();
});

onBeforeUnmount(() => {
  // The last edits must reach the server even when the panel is torn down by a
  // click on the backdrop rather than the close button.
  void draftState.flush();
  document.removeEventListener("keydown", onKeydown);
});
</script>

<template>
  <div class="panel-layer">
    <div class="panel-backdrop" aria-hidden="true" @click="props.requestClose()" />
    <aside
      ref="panel"
      class="issue-panel"
      role="dialog"
      aria-modal="true"
      :aria-label="`任务 #${issue.number} 详情`"
      tabindex="-1"
    >
      <header class="panel-head">
        <h2 class="panel-title">任务详情</h2>
        <button
          type="button"
          class="close"
          aria-label="关闭详情"
          title="关闭（Esc）"
          @click="props.requestClose()"
        >
          ×
        </button>
      </header>

      <div v-if="draftState.error.value" class="panel-error" role="alert">
        {{ draftState.error.value }}
      </div>
      <div v-if="moveError" class="panel-error" role="alert">{{ moveError }}</div>
      <div v-if="archiveError" class="panel-error" role="alert">{{ archiveError }}</div>

      <IssueFields
        :issue="issue"
        :draft="draft"
        :priorities="priorities"
        :statuses="statuses"
        :labels="labels"
        :projects="projects"
        :errors="draftState.fieldErrors.value"
        :busy="busy"
        :read-only="readOnly"
        :create-label="createLabel"
        :rename-label="renameLabel"
        :delete-label="deleteLabel"
        @update:draft="updateDraft"
        @change-status="changeStatus"
      />

      <RunPanel
        :issue="issue"
        :agents="runAgents"
        :runs="runs"
        :current-run="currentRun"
        :events-for="eventsFor"
        :load-events="loadRunEvents"
        :start="startRun"
        :cancel="cancelRun"
        :follow-up="followUpRun"
        :read-only="readOnly"
        :open-settings="openSettings"
      />

      <SubtaskSection
        :parent="issue.parent"
        :progress="issue.subtask_progress"
        :subtasks="subtasks"
        :pending="subtasksPending"
        :load-error="subtasksError"
        :read-only="readOnly"
        :statuses="statuses"
        :add="createSubtask"
      />

      <CommentTimeline
        :comments="comments"
        :comments-pending="commentsPending"
        :comments-error="commentsError"
        :activity="activity"
        :activity-pending="activityPending"
        :activity-error="activityError"
        :statuses="statuses"
        :read-only="readOnly"
        :add-comment="addComment"
        :edit-comment="editComment"
        :delete-comment="deleteComment"
      />

      <div class="panel-status" role="status" aria-live="polite">
        <span v-if="draftState.saving.value">保存中…</span>
        <span v-else-if="draftState.dirty.value">待保存…</span>
        <span v-else>已保存</span>
      </div>

      <footer class="panel-actions">
        <template v-if="!confirmingArchive">
          <button
            v-if="issue.status === 'in_review'"
            type="button"
            class="primary"
            data-test="issue-approve"
            :disabled="busy || archiving || readOnly"
            @click="changeStatus('done')"
          >
            通过
          </button>
          <button
            type="button"
            class="danger"
            :disabled="busy || archiving"
            @click="confirmingArchive = true"
          >
            归档
          </button>
          <button type="button" :disabled="draftState.saving.value" @click="props.requestClose()">
            关闭
          </button>
        </template>
        <template v-else>
          <span class="confirm-text">归档后任务将从看板移除，确定吗？</span>
          <button type="button" class="danger" :disabled="busy || archiving" @click="confirmArchive">
            {{ archiving ? "归档中…" : "确认归档" }}
          </button>
          <button type="button" :disabled="archiving" @click="confirmingArchive = false">取消</button>
        </template>
      </footer>
    </aside>
  </div>
</template>

<style scoped>
.panel-layer {
  position: fixed;
  inset: 0;
  z-index: 30;
  display: flex;
  justify-content: flex-end;
}

.panel-backdrop {
  position: absolute;
  inset: 0;
  background: rgb(15 23 42 / 35%);
}

.issue-panel {
  position: relative;
  display: flex;
  flex-direction: column;
  width: 420px;
  max-width: 100vw;
  height: 100%;
  border-left: 1px solid var(--border);
  background: var(--surface);
  box-shadow: -12px 0 32px rgb(15 23 42 / 12%);
  overflow-y: auto;
}

.panel-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 14px 20px;
  border-bottom: 1px solid var(--border);
}

.panel-title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.close {
  width: 28px;
  height: 28px;
  border: 1px solid transparent;
  border-radius: 8px;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font-size: 18px;
  line-height: 1;
}

.panel-error {
  margin: 12px 20px 0;
  padding: 8px 10px;
  border: 1px solid rgb(220 38 38 / 30%);
  border-radius: 8px;
  color: var(--danger);
  background: var(--danger-soft);
  font-size: 12px;
}

.panel-status {
  padding: 0 20px 8px;
  color: var(--muted);
  font-size: 12px;
}

.panel-actions {
  position: sticky;
  bottom: 0;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
  margin-top: auto;
  padding: 12px 20px;
  border-top: 1px solid var(--border);
  background: var(--surface);
}

.panel-actions button {
  padding: 6px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}

.panel-actions button.danger {
  border-color: rgb(220 38 38 / 40%);
  color: var(--danger);
}

.panel-actions button:disabled {
  cursor: wait;
  opacity: 0.5;
}

.confirm-text {
  margin-right: auto;
  color: var(--muted);
  font-size: 12px;
}

@media (max-width: 560px) {
  .issue-panel {
    width: 100vw;
  }
}
</style>
