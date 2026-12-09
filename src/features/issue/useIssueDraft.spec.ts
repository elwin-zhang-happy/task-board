import { describe, expect, it, vi } from "vitest";
import { effectScope, nextTick, ref } from "vue";

import { ApiError } from "../../api/errors";
import type { Issue } from "../../api/schemas";
import { useIssueDraft, type DraftPatch } from "./useIssueDraft";

const DEBOUNCE = 500;

function makeIssue(overrides: Partial<Issue> = {}): Issue {
  return {
    id: "issue-1",
    tenant_id: "tenant",
    number: 1,
    title: "原标题",
    description: "原描述",
    status: "todo",
    priority: "none",
    due_date: null,
    position: 1024,
    parent_id: null,
    parent: null,
    project_id: "project-1",
    project: { id: "project-1", name: "项目", color: "#3b82f6" },
    subtask_progress: { total: 0, completed: 0 },
    revision: 3,
    labels: [],
    archived_at: null,
    created_at: "2026-11-28T00:00:00Z",
    updated_at: "2026-11-28T00:00:00Z",
    ...overrides,
  };
}

/** Mounts the composable inside a scope so `onScopeDispose` runs. */
function setup(options: {
  save: (issueId: string, patch: DraftPatch) => Promise<Issue>;
  initial?: Issue;
}) {
  const scope = effectScope();
  const issue = ref<Issue | undefined>(options.initial ?? makeIssue());
  let draft!: ReturnType<typeof useIssueDraft>;
  scope.run(() => {
    draft = useIssueDraft({ issue: () => issue.value, save: options.save });
  });
  return { draft, issue, stop: () => scope.stop() };
}

/** Advances fake timers past the debounce window and flushes microtasks. */
async function passDebounce(): Promise<void> {
  vi.advanceTimersByTime(DEBOUNCE);
  await nextTick();
  await Promise.resolve();
}

describe("useIssueDraft", () => {
  it("does not save until the debounce window closes", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async (id: string, patch: DraftPatch) =>
      makeIssue({ id, ...patch, revision: 4 }),
    );
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "新标题";
    await nextTick();

    expect(save).not.toHaveBeenCalled();
    expect(draft.dirty.value).toBe(true);

    await passDebounce();

    expect(save).toHaveBeenCalledTimes(1);
    expect(save.mock.calls[0]?.[1]).toMatchObject({ title: "新标题", expected_revision: 3 });
    expect(draft.dirty.value).toBe(false);
    stop();
  });

  it("collapses several keystrokes into a single request", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async (id: string, patch: DraftPatch) =>
      makeIssue({ id, ...patch, revision: 4 }),
    );
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "新";
    await nextTick();
    vi.advanceTimersByTime(200);
    draft.draft.value.title = "新标";
    await nextTick();
    vi.advanceTimersByTime(200);
    draft.draft.value.title = "新标题";
    await nextTick();

    expect(save).not.toHaveBeenCalled();

    await passDebounce();

    expect(save).toHaveBeenCalledTimes(1);
    expect(save.mock.calls[0]?.[1]?.title).toBe("新标题");
    stop();
  });

  it("rolls back to the last saved value when the backend rejects the save", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async () => {
      throw new ApiError({ status: 500, code: "internal", message: "服务器错误" });
    });
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "改坏了";
    await nextTick();
    await passDebounce();

    expect(draft.draft.value.title).toBe("原标题");
    expect(draft.error.value).toContain("保存失败");
    expect(draft.dirty.value).toBe(false);
    stop();
  });

  it("keeps the user's input and field errors on a 422", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async () => {
      throw new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { title: "too_long" },
      });
    });
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "超出长度的标题";
    await nextTick();
    await passDebounce();

    expect(draft.draft.value.title).toBe("超出长度的标题");
    expect(draft.fieldErrors.value).toEqual({ title: "too_long" });
    stop();
  });

  it("flush saves a pending edit immediately", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async (id: string, patch: DraftPatch) =>
      makeIssue({ id, ...patch, revision: 4 }),
    );
    const { draft, stop } = setup({ save });

    draft.draft.value.description = "关闭前写下的描述";
    await nextTick();
    expect(save).not.toHaveBeenCalled();

    await draft.flush();

    expect(save).toHaveBeenCalledTimes(1);
    expect(save.mock.calls[0]?.[1]?.description).toBe("关闭前写下的描述");

    // A later timer must not send the same edit twice.
    await passDebounce();
    expect(save).toHaveBeenCalledTimes(1);
    stop();
  });

  it("flush waits for an in-flight save instead of starting another", async () => {
    vi.useFakeTimers();
    let release: (issue: Issue) => void = () => {};
    const save = vi.fn(
      () =>
        new Promise<Issue>((resolve) => {
          release = resolve;
        }),
    );
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "第一条";
    await nextTick();
    vi.advanceTimersByTime(DEBOUNCE);
    await nextTick();
    expect(save).toHaveBeenCalledTimes(1);

    const closing = draft.flush();
    expect(save).toHaveBeenCalledTimes(1);

    release(makeIssue({ title: "第一条", revision: 4 }));
    await closing;

    expect(save).toHaveBeenCalledTimes(1);
    expect(draft.saving.value).toBe(false);
    stop();
  });

  it("serializes saves so the latest edit is the one that lands", async () => {
    vi.useFakeTimers();
    let releaseFirst: (issue: Issue) => void = () => {};
    const save = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<Issue>((resolve) => {
            releaseFirst = resolve;
          }),
      )
      .mockImplementation(async (id: string, patch: DraftPatch) =>
        makeIssue({ id, ...patch, revision: 5 }),
      );
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "第一次";
    await nextTick();
    vi.advanceTimersByTime(DEBOUNCE);
    await nextTick();
    expect(save).toHaveBeenCalledTimes(1);

    // A second edit while the first request is still open.
    draft.draft.value.title = "第二次";
    await nextTick();
    vi.advanceTimersByTime(DEBOUNCE);
    await nextTick();

    // The second request waits for the first, so there is never a race.
    expect(save).toHaveBeenCalledTimes(1);

    releaseFirst(makeIssue({ title: "第一次", revision: 4 }));
    await nextTick();
    await Promise.resolve();
    await Promise.resolve();

    expect(save).toHaveBeenCalledTimes(2);
    expect(save.mock.calls[1]?.[1]?.title).toBe("第二次");
    stop();
  });

  it("does not save when the user undoes the edit before the timer fires", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async (id: string, patch: DraftPatch) => makeIssue({ id, ...patch }));
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "临时";
    await nextTick();
    draft.draft.value.title = "原标题";
    await nextTick();

    expect(draft.dirty.value).toBe(false);
    await passDebounce();

    expect(save).not.toHaveBeenCalled();
    stop();
  });

  it("adopts the server's normalised copy after a successful save", async () => {
    vi.useFakeTimers();
    // The backend trims titles, so the echoed issue differs from the draft.
    const save = vi.fn(async (id: string, patch: DraftPatch) =>
      makeIssue({ id, ...patch, title: patch.title.trim(), revision: 4 }),
    );
    const { draft, stop } = setup({ save });

    draft.draft.value.title = "  带空格的标题  ";
    await nextTick();
    await passDebounce();

    expect(draft.draft.value.title).toBe("带空格的标题");
    expect(draft.saved.value.title).toBe("带空格的标题");
    expect(draft.dirty.value).toBe(false);
    stop();
  });

  it("adopts a newer server copy while clean but keeps unsaved edits", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async (id: string, patch: DraftPatch) =>
      makeIssue({ id, ...patch, revision: 4 }),
    );
    const { draft, issue, stop } = setup({ save });

    issue.value = makeIssue({ title: "服务器更新", revision: 9 });
    await nextTick();
    await draft.syncFrom(issue.value);
    expect(draft.draft.value.title).toBe("服务器更新");

    draft.draft.value.title = "正在输入";
    await nextTick();
    issue.value = makeIssue({ title: "又更新了", revision: 10 });
    await draft.syncFrom(issue.value);

    // The unsaved edit wins until it is saved.
    expect(draft.draft.value.title).toBe("正在输入");
    stop();
  });

  it("saves label changes but ignores a reordered label set", async () => {
    vi.useFakeTimers();
    const save = vi.fn(async (id: string, patch: DraftPatch) =>
      makeIssue({ id, ...patch, revision: 4 }),
    );
    const initial = makeIssue({
      labels: [
        { id: "label-1", name: "bug", color: "#ef4444" },
        { id: "label-2", name: "feature", color: "#3b82f6" },
      ],
    });
    const { draft, stop } = setup({ save, initial });
    expect(draft.draft.value.label_ids).toEqual(["label-1", "label-2"]);

    // The backend sorts labels by name, so a reordered draft is not an edit.
    draft.draft.value.label_ids = ["label-2", "label-1"];
    await nextTick();
    expect(draft.dirty.value).toBe(false);
    await passDebounce();
    expect(save).not.toHaveBeenCalled();

    draft.draft.value.label_ids = ["label-2", "label-1", "label-3"];
    await nextTick();
    await passDebounce();
    expect(save).toHaveBeenCalledTimes(1);
    expect(save.mock.calls[0]?.[1]?.label_ids).toEqual(["label-2", "label-1", "label-3"]);
    stop();
  });
});
