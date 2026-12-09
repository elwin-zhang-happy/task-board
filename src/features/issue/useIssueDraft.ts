// Draft state and autosave for the issue detail panel.
//
// The panel edits a local draft; nothing reaches the server until the debounce
// window closes. Saves are serialized per panel — one chain — so the last edit
// always wins and a flush on close cannot race a pending timer. A rejected
// save restores the last value the server confirmed, except for a `422`, where
// the user's input is kept so it can be corrected in place.

import { nextTick, onScopeDispose, ref, shallowRef, watch } from "vue";

import { errorMessage, isApiError } from "../../api/errors";
import type { Issue } from "../../api/schemas";

/** Milliseconds a field must stay untouched before it is saved. */
export const SAVE_DEBOUNCE_MS = 500;

/** Fields the panel can edit; `status` goes through move instead. */
export interface IssueDraft {
  title: string;
  description: string;
  priority: string;
  due_date: string | null;
  /** Assigned project id; every card belongs to one. */
  project_id: string;
  /** Assigned label ids; the order is irrelevant and never triggers a save. */
  label_ids: string[];
}

/** Body sent for a debounced save; `expected_revision` guards against stale writes. */
export interface DraftPatch extends IssueDraft {
  expected_revision: number;
}

/** Creates a draft from a server issue. */
export function toDraft(issue: Issue): IssueDraft {
  return {
    title: issue.title,
    description: issue.description,
    priority: issue.priority,
    due_date: issue.due_date,
    project_id: issue.project_id,
    // A fresh array: the draft never aliases a cached issue.
    label_ids: issue.labels.map((label) => label.id),
  };
}

/** Compares two label sets; the stored order is not part of the draft. */
function labelSetsEqual(left: readonly string[], right: readonly string[]): boolean {
  if (left.length !== right.length) {
    return false;
  }
  const sortedLeft = [...left].sort();
  const sortedRight = [...right].sort();
  return sortedLeft.every((id, index) => id === sortedRight[index]);
}

/** Compares two drafts field by field. */
export function draftsEqual(left: IssueDraft, right: IssueDraft): boolean {
  return (
    left.title === right.title &&
    left.description === right.description &&
    left.priority === right.priority &&
    left.due_date === right.due_date &&
    left.project_id === right.project_id &&
    labelSetsEqual(left.label_ids, right.label_ids)
  );
}

export interface UseIssueDraftOptions {
  /** Latest server copy of the issue, or `undefined` while it is not cached. */
  issue: () => Issue | undefined;
  /** Sends a patch and resolves with the saved issue. */
  save: (issueId: string, patch: DraftPatch) => Promise<Issue>;
  /** Called after every confirmed save. */
  onSaved?: (issue: Issue) => void;
  /** Called with the raw error after a rejected save. */
  onFailed?: (error: unknown) => void;
  /** Debounce window; tests shorten it. */
  delayMs?: number;
}

export function useIssueDraft(options: UseIssueDraftOptions) {
  const delayMs = options.delayMs ?? SAVE_DEBOUNCE_MS;

  const draft = ref<IssueDraft>(toDraft(options.issue() ?? emptyIssue()));
  /** The draft as of the last confirmed save; rollback restores this. */
  const saved = ref<IssueDraft>({ ...draft.value });
  const saving = ref(false);
  const dirty = ref(false);
  const fieldErrors = ref<Record<string, string>>({});
  const error = ref("");
  /** Tail of the save chain; debounced saves and the close-time flush queue here. */
  const saveChain = shallowRef<Promise<void>>(Promise.resolve());

  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Set while a rollback or server sync rewrites the draft, so it is not an edit. */
  let restoring = false;

  function clearTimer(): void {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  /** Records that the draft differs from the last saved value and schedules a save. */
  function scheduleSave(): void {
    dirty.value = true;
    clearTimer();
    timer = setTimeout(() => {
      timer = undefined;
      void enqueueSave();
    }, delayMs);
  }

  watch(
    draft,
    (next) => {
      if (restoring) {
        return;
      }
      if (draftsEqual(next, saved.value)) {
        // The user undid every edit; drop the pending write and any error.
        dirty.value = false;
        clearTimer();
        fieldErrors.value = {};
      } else {
        scheduleSave();
      }
    },
    { deep: true },
  );

  /** Runs one save on the chain, applying its outcome to the draft. */
  function enqueueSave(): Promise<void> {
    const next = saveChain.value.then(() => runSave());
    saveChain.value = next;
    return next;
  }

  async function runSave(): Promise<void> {
    const issue = options.issue();
    if (!issue) {
      return;
    }
    const pending = { ...draft.value };
    if (draftsEqual(pending, saved.value)) {
      dirty.value = false;
      return;
    }

    saving.value = true;
    error.value = "";
    fieldErrors.value = {};

    try {
      const updated = await options.save(issue.id, {
        ...pending,
        expected_revision: issue.revision,
      });
      // Anchor on what the server actually stored: it trims titles, so the
      // echoed copy can legitimately differ from what was typed. Rollback and
      // the next comparison must use the server's value, not the draft's.
      const confirmed = toDraft(updated);
      saved.value = confirmed;
      if (draftsEqual(draft.value, pending)) {
        // Nothing typed since the request left: adopt the server's normalised
        // copy so the field stops showing text the backend rejected as noisy.
        restoring = true;
        draft.value = { ...confirmed };
        dirty.value = false;
        restoring = false;
      } else {
        // Keystrokes arrived while the request ran; their save is still due.
        scheduleSave();
      }
      options.onSaved?.(updated);
    } catch (failure) {
      options.onFailed?.(failure);
      if (isApiError(failure) && failure.status === 422) {
        // Keep the user's input; the field errors explain why it was rejected.
        fieldErrors.value = failure.fields;
        error.value = "";
        // Re-arm so a corrected field is saved without another keystroke.
        dirty.value = true;
      } else {
        restoreSaved();
        error.value = `保存失败，已恢复上次保存的值：${errorMessage(failure)}`;
      }
    } finally {
      saving.value = false;
    }
  }

  /** Puts the draft back on the last confirmed values without rescheduling. */
  function restoreSaved(): void {
    restoring = true;
    draft.value = { ...saved.value };
    dirty.value = false;
    restoring = false;
  }

  /**
   * Saves immediately when the debounce timer is still pending.
   *
   * Called before the panel closes so the last keystrokes are not lost. When
   * nothing is pending, the in-flight chain is awaited instead, so a close
   * never abandons a running request.
   */
  function flush(): Promise<void> {
    clearTimer();
    if (!dirty.value) {
      return saveChain.value;
    }
    return enqueueSave();
  }

  /**
   * Replaces the draft with a newer server copy, keeping it clean.
   *
   * Called when the panel's issue changes underneath it — a refetch, or a
   * status change from the board — but only while the user has nothing
   * unsaved. `await nextTick()` runs the watcher before the flag clears, so
   * the programmatic write is never mistaken for a keystroke.
   */
  async function syncFrom(issue: Issue): Promise<void> {
    if (dirty.value || saving.value) {
      return;
    }
    const next = toDraft(issue);
    if (draftsEqual(next, draft.value)) {
      return;
    }
    restoring = true;
    draft.value = { ...next };
    saved.value = { ...next };
    await nextTick();
    restoring = false;
  }

  onScopeDispose(clearTimer);

  return {
    draft,
    saved,
    saving,
    dirty,
    fieldErrors,
    error,
    flush,
    syncFrom,
  };
}

/** Placeholder used before the issue is cached; never saved. */
function emptyIssue(): Issue {
  return {
    id: "",
    tenant_id: "",
    number: 0,
    title: "",
    description: "",
    status: "",
    priority: "none",
    due_date: null,
    position: 0,
    parent_id: null,
    parent: null,
    project_id: "",
    project: { id: "", name: "", color: "#94a3b8" },
    subtask_progress: { total: 0, completed: 0 },
    revision: 0,
    labels: [],
    archived_at: null,
    created_at: "",
    updated_at: "",
  };
}