<script setup lang="ts">
import IssueCard from "./IssueCard.vue";
import IssueCreator from "./IssueCreator.vue";
import type { BoardColumn } from "./boardGroups";
import type { Issue } from "../../api/schemas";

defineProps<{
  column: BoardColumn;
  /** Accepted priority keys, passed through to the card editor. */
  priorities: readonly string[];
  /** Whether this column's inline creator is open. */
  creating: boolean;
  /** Issue id currently being edited inline, or `null`. */
  editingId: string | null;
  /** Issue id awaiting archive confirmation. */
  archivingId: string | null;
  /** Whether a create request is in flight. */
  creatingBusy: boolean;
  /** Whether a save request is in flight. */
  saving: boolean;
  /** Whether an archive request is in flight. */
  archiving: boolean;
  /** Field errors from the last rejected create in this column. */
  createErrors: Record<string, string>;
  /** Field errors from the last rejected save in this column. */
  editErrors: Record<string, string>;
}>();

const emit = defineEmits<{
  startCreate: [columnKey: string];
  cancelCreate: [];
  create: [columnKey: string, title: string];
  edit: [issue: Issue];
  cancelEdit: [];
  save: [
    issue: Issue,
    patch: { title: string; priority: string; due_date: string | null },
  ];
  archive: [issue: Issue];
  confirmArchive: [issue: Issue];
  cancelArchive: [];
}>();
</script>

<template>
  <section class="column" :aria-label="column.name">
    <header class="column-head" :style="{ borderTopColor: column.color }">
      <span class="column-name">{{ column.name }}</span>
      <span class="count" :aria-label="`${column.count} 个任务`">{{ column.count }}</span>
      <button
        type="button"
        class="add"
        :aria-label="`在${column.name}新建任务`"
        title="新建任务"
        :disabled="creating || creatingBusy"
        @click="emit('startCreate', column.key)"
      >
        +
      </button>
    </header>

    <IssueCreator
      v-if="creating"
      :status="column.key"
      :saving="creatingBusy"
      :server-errors="createErrors"
      @create="(title) => emit('create', column.key, title)"
      @cancel="emit('cancelCreate')"
    />

    <div class="column-body">
      <div v-if="column.count === 0 && !creating" class="empty">暂无任务</div>

      <template v-for="issue in column.issues" :key="issue.id">
        <IssueCard
          :issue="issue"
          :priorities="priorities"
          :editing="editingId === issue.id"
          :busy="archiving && archivingId === issue.id"
          :saving="saving && editingId === issue.id"
          :server-errors="editErrors"
          @edit="(target) => emit('edit', target)"
          @cancel-edit="emit('cancelEdit')"
          @save="(target, patch) => emit('save', target, patch)"
          @archive="(target) => emit('archive', target)"
        />

        <div
          v-if="archivingId === issue.id"
          class="confirm"
          role="alertdialog"
          :aria-label="`确认归档 ${issue.title}`"
        >
          <p>归档「{{ issue.title }}」？归档后不再出现在看板。</p>
          <div class="confirm-actions">
            <button type="button" class="danger" :disabled="archiving" @click="emit('confirmArchive', issue)">
              {{ archiving ? "归档中…" : "确认归档" }}
            </button>
            <button type="button" :disabled="archiving" @click="emit('cancelArchive')">取消</button>
          </div>
        </div>
      </template>
    </div>
  </section>
</template>

<style scoped>
.column {
  display: flex;
  flex-direction: column;
  min-width: 280px;
  max-height: 100%;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface-soft);
  overflow: hidden;
}

.column-head {
  display: flex;
  flex: none;
  align-items: center;
  gap: 8px;
  padding: 10px 12px;
  border-top: 3px solid;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
}

.column-name {
  flex: 1;
  color: var(--text);
  font-size: 13px;
  font-weight: 700;
}

.count {
  min-width: 22px;
  padding: 1px 7px;
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  text-align: center;
}

.add {
  width: 24px;
  height: 24px;
  padding: 0;
  border: 1px solid var(--border);
  border-radius: 6px;
  color: var(--muted);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 15px;
  line-height: 1;
}

.add:hover:not(:disabled) {
  border-color: var(--accent);
  color: var(--accent);
}

.add:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}

.column-body {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 8px;
  padding: 10px;
  overflow-y: auto;
}

.column-body > :deep(.creator) {
  flex: none;
}

.empty {
  padding: 18px 8px;
  border: 1px dashed var(--border);
  border-radius: 10px;
  color: var(--muted);
  font-size: 12px;
  text-align: center;
}

.confirm {
  padding: 10px;
  border: 1px solid var(--danger);
  border-radius: 10px;
  background: var(--danger-soft);
}

.confirm p {
  margin: 0 0 8px;
  color: var(--text);
  font-size: 12px;
  line-height: 1.5;
}

.confirm-actions {
  display: flex;
  gap: 8px;
}

.confirm-actions button {
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 6px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.confirm-actions .danger {
  border-color: var(--danger);
  color: #fff;
  background: var(--danger);
  font-weight: 600;
}

.confirm-actions button:disabled {
  cursor: wait;
  opacity: 0.6;
}
</style>
