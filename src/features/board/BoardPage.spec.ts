import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { mount, flushPromises, type DOMWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import BoardPage from "./BoardPage.vue";
import type { Issue, Label, MetaResponse } from "../../api/schemas";
import { ApiError } from "../../api/errors";

const TENANT = "00000000-0000-0000-0000-000000000001";

const META: MetaResponse = {
  tenant: { id: TENANT, name: "Local" },
  statuses: [
    { key: "backlog", name: "待办池", color: "#94a3b8", category: "unstarted", position: 1, is_system: true },
    { key: "todo", name: "待开始", color: "#64748b", category: "unstarted", position: 2, is_system: true },
    { key: "in_progress", name: "进行中", color: "#3b82f6", category: "started", position: 3, is_system: true },
    { key: "done", name: "已完成", color: "#22c55e", category: "done", position: 5, is_system: true },
  ],
  priorities: ["urgent", "high", "medium", "low", "none"],
};

function makeIssue(overrides: Partial<Issue> & Pick<Issue, "id" | "status">): Issue {
  return {
    tenant_id: TENANT,
    number: 1,
    title: `Issue ${overrides.id}`,
    description: "",
    priority: "none",
    due_date: null,
    position: 1024,
    revision: 0,
    labels: [],
    archived_at: null,
    created_at: "2026-11-27T00:00:00Z",
    updated_at: "2026-11-27T00:00:00Z",
    ...overrides,
  };
}

function makeLabel(id: string, name: string, color = "#ef4444"): Label {
  return {
    id,
    tenant_id: TENANT,
    name,
    color,
    created_at: "2026-11-28T00:00:00Z",
  };
}

type ApiModule = typeof import("../../api/issues");

const apiMock = vi.hoisted(() => ({
  listIssues: vi.fn(),
  createIssue: vi.fn(),
  updateIssue: vi.fn(),
  archiveIssue: vi.fn(),
  moveIssue: vi.fn(),
  getMeta: vi.fn(),
  getHealth: vi.fn(),
  resolveApiConfig: vi.fn(),
  resetApiConfig: vi.fn(),
  listLabels: vi.fn(),
  createLabel: vi.fn(),
  updateLabel: vi.fn(),
  deleteLabel: vi.fn(),
}));

vi.mock("../../api/issues", async (importOriginal) => {
  const actual = await importOriginal<ApiModule>();
  return {
    ...actual,
    listIssues: apiMock.listIssues,
    createIssue: apiMock.createIssue,
    updateIssue: apiMock.updateIssue,
    archiveIssue: apiMock.archiveIssue,
    moveIssue: apiMock.moveIssue,
  };
});

vi.mock("../../api/meta", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/meta")>();
  return {
    ...actual,
    getMeta: apiMock.getMeta,
    getHealth: apiMock.getHealth,
  };
});

vi.mock("../../api/labels", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/labels")>();
  return {
    ...actual,
    listLabels: apiMock.listLabels,
    createLabel: apiMock.createLabel,
    updateLabel: apiMock.updateLabel,
    deleteLabel: apiMock.deleteLabel,
  };
});

vi.mock("../../api/config", () => ({
  resolveApiConfig: apiMock.resolveApiConfig,
  resetApiConfig: apiMock.resetApiConfig,
}));

/** The wrapper mounted by the current test, unmounted in `afterEach`. */
let activeWrapper: ReturnType<typeof mountBoard> | undefined;

function mountBoard() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0, gcTime: Infinity } },
  });
  const wrapper = mount(BoardPage, {
    global: {
      plugins: [createPinia(), [VueQueryPlugin, { queryClient }]],
    },
    attachTo: document.body,
  });
  activeWrapper = wrapper;
  return wrapper;
}

/**
 * In-memory stand-in for the backend.
 *
 * The board refetches the list after every successful write, so a static
 * `mockResolvedValue` would immediately erase the optimistic update. Keeping
 * rows here makes the double behave like the real API instead.
 */
class FakeBackend {
  items: Issue[] = [];
  labels: Label[] = [];
  createError: unknown;
  archiveError: unknown;
  moveError: unknown;
  private nextNumber = 1;
  private nextLabel = 1;

  list(): { items: Issue[]; total: number } {
    return { items: [...this.items], total: this.items.length };
  }

  async create(input: { title: string; status?: string; label_ids?: string[] }): Promise<Issue> {
    if (this.createError) {
      throw this.createError;
    }
    const created = makeIssue({
      id: `created-${this.nextNumber}`,
      status: input.status ?? "backlog",
      title: input.title,
      number: this.nextNumber,
      position: 1024 + this.items.length * 1024,
      labels: this.labelRefs(input.label_ids ?? []),
    });
    this.nextNumber += 1;
    this.items.push(created);
    return created;
  }

  async update(
    id: string,
    patch: Partial<Issue> & { label_ids?: string[] | null },
  ): Promise<Issue> {
    const existing = this.items.find((item) => item.id === id);
    if (!existing) {
      throw new Error(`missing issue ${id}`);
    }
    const { label_ids, ...fields } = patch;
    const saved: Issue = { ...existing, ...fields, revision: existing.revision + 1 };
    if (label_ids !== undefined) {
      saved.labels = this.labelRefs(label_ids ?? []);
    }
    this.items = this.items.map((item) => (item.id === id ? saved : item));
    return saved;
  }

  async archive(id: string): Promise<Issue> {
    if (this.archiveError) {
      throw this.archiveError;
    }
    const existing = this.items.find((item) => item.id === id);
    if (!existing) {
      throw new Error(`missing issue ${id}`);
    }
    this.items = this.items.filter((item) => item.id !== id);
    return { ...existing, archived_at: "2026-11-28T00:00:00Z" };
  }

  listLabels(): { items: Label[]; total: number } {
    return { items: [...this.labels], total: this.labels.length };
  }

  async createLabel(input: { name: string; color: string }): Promise<Label> {
    if (this.labels.some((label) => label.name === input.name)) {
      throw new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { name: "duplicate" },
      });
    }
    const label: Label = {
      id: `label-${this.nextLabel}`,
      tenant_id: TENANT,
      name: input.name,
      color: input.color,
      created_at: "2026-11-28T00:00:00Z",
    };
    this.nextLabel += 1;
    this.labels.push(label);
    return label;
  }

  async updateLabel(id: string, patch: { name?: string; color?: string }): Promise<Label> {
    const existing = this.labels.find((label) => label.id === id);
    if (!existing) {
      throw new Error(`missing label ${id}`);
    }
    if (
      patch.name &&
      this.labels.some((label) => label.id !== id && label.name === patch.name)
    ) {
      throw new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { name: "duplicate" },
      });
    }
    const saved: Label = { ...existing, ...patch };
    this.labels = this.labels.map((label) => (label.id === id ? saved : label));
    this.items = this.items.map((item) => ({
      ...item,
      labels: item.labels.map((label) =>
        label.id === id ? { id: saved.id, name: saved.name, color: saved.color } : label,
      ),
    }));
    return saved;
  }

  async deleteLabel(id: string): Promise<Label> {
    const existing = this.labels.find((label) => label.id === id);
    if (!existing) {
      throw new Error(`missing label ${id}`);
    }
    this.labels = this.labels.filter((label) => label.id !== id);
    this.items = this.items.map((item) => ({
      ...item,
      labels: item.labels.filter((label) => label.id !== id),
    }));
    return existing;
  }

  /** Resolves ids into embedded label refs, as the backend would return them. */
  private labelRefs(ids: readonly string[]): Issue["labels"] {
    return ids
      .map((id) => this.labels.find((label) => label.id === id))
      .filter((label): label is Label => label !== undefined)
      .map((label) => ({ id: label.id, name: label.name, color: label.color }))
      .sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
  }

  /** Mirrors the backend: the moved card lands between its anchors. */
  async move(
    id: string,
    input: {
      status: string;
      before_id: string | null;
      after_id: string | null;
      expected_status?: string;
      expected_revision?: number;
    },
  ): Promise<{ issue: Issue; sibling_updates: { id: string; position: number }[] }> {
    if (this.moveError) {
      throw this.moveError;
    }
    const existing = this.items.find((item) => item.id === id);
    if (!existing) {
      throw new Error(`missing issue ${id}`);
    }
    const column = this.items
      .filter((item) => item.status === input.status && item.id !== id)
      .sort((left, right) => left.position - right.position);
    const before = column.find((item) => item.id === input.before_id);
    const after = column.find((item) => item.id === input.after_id);
    let position: number;
    if (before && after) {
      position = (before.position + after.position) / 2;
    } else if (before) {
      position = before.position + 1024;
    } else if (after) {
      position = after.position - 1024;
    } else {
      position = 1024;
    }
    const moved = {
      ...existing,
      status: input.status,
      position,
      revision: existing.revision + 1,
    };
    this.items = this.items.map((item) => (item.id === id ? moved : item));
    return { issue: moved, sibling_updates: [] };
  }
}

const backend = new FakeBackend();

/**
 * Finds the mounted Sortable instance for a column's card list.
 *
 * Drag gestures are simulated at the Sortable level rather than through
 * pointer events: happy-dom has no layout, so SortableJS's hit-testing cannot
 * run, but its `onEnd` contract — item, from/to containers, target index —
 * is exactly what the component consumes.
 *
 * SortableJS stashes itself on the list element under a timestamped key
 * (`"Sortable" + Date.now()`), so the instance is found by that prefix.
 */
function sortableFor(wrapper: ReturnType<typeof mountBoard>, columnLabel: string) {
  const body = wrapper.find(`section[aria-label="${columnLabel}"] .column-body`);
  const element = body.element as unknown as Record<string, unknown>;
  const key = Object.keys(element).find((name) => name.startsWith("Sortable"));
  const sortable = key ? (element[key] as { options: { onEnd?: (event: Record<string, unknown>) => void } }) : undefined;
  if (!sortable) {
    throw new Error(`no Sortable found for column ${columnLabel}`);
  }
  return sortable;
}

/**
 * Simulates a drop by handing Sortable its `end` event.
 *
 * The shape mirrors what SortableJS really dispatches: `item` is the dragged
 * card element (read back through `data-issue-id`), and `from`/`to` are the
 * list containers, which carry `data-status`. The gesture's settle is the
 * caller's job: a test that holds a request open must not settle, or the next
 * gesture would race the response.
 */
async function gesture(
  wrapper: ReturnType<typeof mountBoard>,
  options: {
    issueId: string;
    fromLabel: string;
    toLabel: string;
    newIndex: number;
  },
): Promise<void> {
  const from = wrapper.find(`section[aria-label="${options.fromLabel}"] .column-body`);
  const to = wrapper.find(`section[aria-label="${options.toLabel}"] .column-body`);
  // A real drag moves the card node into the target list and the library then
  // restores it into the source list before `onEnd`, so `item` is a live
  // element that really sits in the source list at callback time.
  const card = wrapper
    .find(`section[aria-label="${options.fromLabel}"]`)
    .findAll("article.card")
    .find((element) => element.attributes("data-issue-id") === options.issueId);
  sortableFor(wrapper, options.fromLabel).options.onEnd?.({
    item: card?.element ?? null,
    from: from.element,
    to: to.element,
    newDraggableIndex: options.newIndex,
  });
  // The dev server flushes microtasks between pointer events too; one tick
  // applies the optimistic update without waiting for a request.
  await nextTick();
}

/** Simulates a drop and waits for the resulting request and refetch to settle. */
async function drag(
  wrapper: ReturnType<typeof mountBoard>,
  options: {
    issueId: string;
    fromLabel: string;
    toLabel: string;
    newIndex: number;
  },
): Promise<void> {
  await gesture(wrapper, options);
  await flushPromises();
  await flushPromises();
}

function seed(items: Issue[], labels: Label[] = []): void {
  backend.items = items;
  backend.labels = labels;
  backend.createError = undefined;
  backend.archiveError = undefined;
  backend.moveError = undefined;
}

beforeEach(() => {
  seed([]);
  apiMock.resolveApiConfig.mockResolvedValue({
    baseUrl: "http://127.0.0.1:17820",
    token: "secret",
    tenantId: TENANT,
  });
  apiMock.getHealth.mockResolvedValue({ status: "ok" });
  apiMock.getMeta.mockResolvedValue(META);
  apiMock.listIssues.mockImplementation(async () => backend.list());
  apiMock.createIssue.mockImplementation((input: { title: string; status?: string }) =>
    backend.create(input),
  );
  apiMock.updateIssue.mockImplementation((id: string, patch: Partial<Issue>) =>
    backend.update(id, patch),
  );
  apiMock.archiveIssue.mockImplementation((id: string) => backend.archive(id));
  apiMock.moveIssue.mockImplementation(
    (
      id: string,
      input: {
        status: string;
        before_id: string | null;
        after_id: string | null;
        expected_status?: string;
        expected_revision?: number;
      },
    ) => backend.move(id, input),
  );
  apiMock.listLabels.mockImplementation(async () => backend.listLabels());
  apiMock.createLabel.mockImplementation((input: { name: string; color: string }) =>
    backend.createLabel(input),
  );
  apiMock.updateLabel.mockImplementation((id: string, patch: { name?: string; color?: string }) =>
    backend.updateLabel(id, patch),
  );
  apiMock.deleteLabel.mockImplementation((id: string) => backend.deleteLabel(id));
});

afterEach(() => {
  // A test that froze the clock must hand back real timers, or the next one
  // mounts a board whose queries never settle.
  vi.useRealTimers();
  // Unmount first: each mounted board owns a live Sortable per column, and
  // leaving them attached would leak document-level listeners into later tests.
  activeWrapper?.unmount();
  activeWrapper = undefined;
  apiMock.listIssues.mockReset();
  apiMock.createIssue.mockReset();
  apiMock.updateIssue.mockReset();
  apiMock.archiveIssue.mockReset();
  apiMock.moveIssue.mockReset();
  apiMock.getMeta.mockReset();
  apiMock.getHealth.mockReset();
  apiMock.resolveApiConfig.mockReset();
  apiMock.resetApiConfig.mockReset();
  apiMock.listLabels.mockReset();
  apiMock.createLabel.mockReset();
  apiMock.updateLabel.mockReset();
  apiMock.deleteLabel.mockReset();
  document.body.innerHTML = "";
});

describe("BoardPage", () => {
  it("groups issues into their status columns", async () => {
    seed([
      makeIssue({ id: "a", status: "backlog", number: 1 }),
      makeIssue({ id: "b", status: "todo", number: 2 }),
      makeIssue({ id: "c", status: "todo", number: 3, position: 2048 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    const columns = wrapper.findAll("section.column");
    expect(columns.map((column) => column.attributes("aria-label"))).toEqual([
      "待办池",
      "待开始",
      "进行中",
      "已完成",
    ]);

    const todo = wrapper.find('section[aria-label="待开始"]');
    expect(todo.findAll("article.card")).toHaveLength(2);
    expect(todo.find(".count").text()).toBe("2");
  });

  it("shows the empty board guidance while keeping all columns", async () => {
    const wrapper = mountBoard();
    await flushPromises();

    expect(wrapper.find(".empty-board").exists()).toBe(true);
    expect(wrapper.findAll("section.column")).toHaveLength(4);
  });

  it("shows an error banner with a retry action when the backend is down", async () => {
    apiMock.getHealth.mockRejectedValue(new ApiError({ status: 0, code: "network", message: "网络不可用" }));
    apiMock.listIssues.mockRejectedValue(new ApiError({ status: 0, code: "network", message: "网络不可用" }));
    apiMock.getMeta.mockRejectedValue(new ApiError({ status: 0, code: "network", message: "网络不可用" }));

    const wrapper = mountBoard();
    // The query layer retries once after 500ms; wait for that to settle so the
    // assertions describe the steady error state, not a mid-retry frame.
    await flushPromises();
    await new Promise((resolve) => setTimeout(resolve, 700));
    await flushPromises();

    expect(wrapper.find(".banner").exists()).toBe(true);
    expect(wrapper.find(".banner").text()).toContain("本地 API 不可用");
    expect(wrapper.find(".banner button").text()).toBe("重试");
    // The board is not blank: either the stale-data columns are shown, or the
    // failure is reported by the banner instead of a silent empty screen.
    expect(wrapper.text()).toContain("本地 API 不可用");
    expect(wrapper.find(".banner button").attributes("disabled")).toBeUndefined();

    // A successful retry clears the banner.
    apiMock.getHealth.mockResolvedValue({ status: "ok" });
    apiMock.listIssues.mockImplementation(async () => backend.list());
    apiMock.getMeta.mockResolvedValue(META);
    await wrapper.find(".banner button").trigger("click");
    await flushPromises();
    await new Promise((resolve) => setTimeout(resolve, 50));
    await flushPromises();

    expect(wrapper.find(".banner").exists()).toBe(false);
  });

  it("creates an issue from a column header and leaves it in that column", async () => {
    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    await todo.find("button.add").trigger("click");

    const input = todo.find("input[aria-label='新任务标题']");
    await input.setValue("新任务");
    await todo.find("form.creator").trigger("submit");
    await flushPromises();

    expect(apiMock.createIssue).toHaveBeenCalledWith({ title: "新任务", status: "todo" });
    const after = wrapper.find('section[aria-label="待开始"]');
    expect(after.findAll("article.card")).toHaveLength(1);
    expect(after.text()).toContain("新任务");
    expect(after.find("form.creator").exists()).toBe(false);
  });

  it("keeps the creator open and shows a field error on 422", async () => {
    backend.createError = new ApiError({
      status: 422,
      code: "validation_failed",
      message: "Validation failed",
      fields: { title: "too_long" },
    });

    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    await todo.find("button.add").trigger("click");
    await todo.find("input[aria-label='新任务标题']").setValue("超长标题");
    await todo.find("form.creator").trigger("submit");
    await flushPromises();

    const after = wrapper.find('section[aria-label="待开始"]');
    expect(after.find("form.creator").exists()).toBe(true);
    expect(after.find(".error").text()).toBe("too_long");
  });

  it("archives an issue only after confirmation and removes the card", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "待归档" })]);

    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    await todo.find("button.archive").trigger("click");

    expect(apiMock.archiveIssue).not.toHaveBeenCalled();
    const confirm = wrapper.find(".confirm");
    expect(confirm.exists()).toBe(true);
    expect(confirm.text()).toContain("待归档");

    await confirm.find("button.danger").trigger("click");
    await flushPromises();

    expect(apiMock.archiveIssue).toHaveBeenCalledWith("a");
    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(0);
  });

  it("restores the card when archiving fails", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);
    backend.archiveError = new ApiError({ status: 500, code: "internal", message: "服务器错误" });

    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    await todo.find("button.archive").trigger("click");
    await wrapper.find(".confirm button.danger").trigger("click");
    await flushPromises();

    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(1);
    expect(wrapper.find(".action-error").text()).toContain("归档失败");
  });

  it("saves an inline edit and reflects the new title", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "旧标题" })]);

    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    const editButton = todo.findAll("button").find((button) => button.text() === "编辑");
    expect(editButton).toBeDefined();
    await editButton!.trigger("click");

    const form = wrapper.find('section[aria-label="待开始"] form.editor');
    await form.find("input[aria-label='标题']").setValue("新标题");
    await form.find("select[aria-label='优先级']").setValue("high");
    await form.trigger("submit");
    await flushPromises();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ title: "新标题", priority: "high", due_date: null, expected_revision: 0 }),
    );
    expect(wrapper.find('section[aria-label="待开始"]').text()).toContain("新标题");
    expect(wrapper.find("form.editor").exists()).toBe(false);
  });

  it("focuses the title field and cancels the editor on Esc", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);

    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    const editButton = todo.findAll("button").find((button) => button.text() === "编辑");
    await editButton!.trigger("click");
    await flushPromises();

    const input = wrapper.find("input[aria-label='标题']");
    expect(document.activeElement).toBe(input.element);
    expect((input.element as HTMLInputElement).value).toBe("原标题");

    await wrapper.find("form.editor").trigger("keydown", { key: "Escape" });
    await flushPromises();

    expect(apiMock.updateIssue).not.toHaveBeenCalled();
    expect(wrapper.find("form.editor").exists()).toBe(false);
    expect(wrapper.find('section[aria-label="待开始"]').text()).toContain("原标题");
  });

  it("keeps the editor open with the user's text on a 422", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);
    apiMock.updateIssue.mockRejectedValueOnce(
      new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { title: "too_long" },
      }),
    );

    const wrapper = mountBoard();
    await flushPromises();

    const todo = wrapper.find('section[aria-label="待开始"]');
    const editButton = todo.findAll("button").find((button) => button.text() === "编辑");
    await editButton!.trigger("click");

    const form = wrapper.find("form.editor");
    await form.find("input[aria-label='标题']").setValue("用户输入的内容");
    await form.trigger("submit");
    await flushPromises();

    expect(wrapper.find("form.editor").exists()).toBe(true);
    expect((wrapper.find("input[aria-label='标题']").element as HTMLInputElement).value).toBe(
      "用户输入的内容",
    );
    expect(wrapper.find(".field-error").text()).toBe("too_long");
  });
});

describe("BoardPage drag and drop", () => {
  it("moves a card across columns and posts the reported neighbours", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, position: 1024 }),
      makeIssue({ id: "b", status: "todo", number: 2, position: 2048 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await drag(wrapper, { issueId: "a", fromLabel: "待开始", toLabel: "进行中", newIndex: 0 });

    expect(apiMock.moveIssue).toHaveBeenCalledTimes(1);
    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({
        status: "in_progress",
        before_id: null,
        after_id: null,
        expected_status: "todo",
      }),
    );

    const inProgress = wrapper.find('section[aria-label="进行中"]');
    expect(inProgress.findAll("article.card")).toHaveLength(1);
    expect(inProgress.find("article.card").text()).toContain("Issue a");
    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(1);
  });

  it("leaves the moved card in exactly one column after a cross-column drop", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, position: 1024 }),
      makeIssue({ id: "b", status: "todo", number: 2, position: 2048 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await drag(wrapper, { issueId: "a", fromLabel: "待开始", toLabel: "进行中", newIndex: 0 });
    await flushPromises();

    // A real drop leaves a stale node in the source list unless the column
    // removes it; the card then renders twice until a reload. happy-dom's
    // renderer happens to drop that node on its own, so this test guards the
    // invariant rather than reproducing the browser-only failure.
    const total = wrapper
      .findAll('section[aria-label] article.card')
      .filter((card) => card.attributes("data-issue-id") === "a");
    expect(total).toHaveLength(1);
    expect(total[0]!.element.closest("section")?.getAttribute("aria-label")).toBe("进行中");
  });

  it("reports the cards above and below the drop slot when reordering a column", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, position: 1024 }),
      makeIssue({ id: "b", status: "todo", number: 2, position: 2048 }),
      makeIssue({ id: "c", status: "todo", number: 3, position: 3072 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    // Drag "a" to the bottom of the same column: index 2 without "a".
    await drag(wrapper, { issueId: "a", fromLabel: "待开始", toLabel: "待开始", newIndex: 2 });

    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ status: "todo", before_id: "c", after_id: null }),
    );

    const todo = wrapper.find('section[aria-label="待开始"]');
    expect(todo.findAll("article.card").map((card) => card.attributes("aria-label"))).toEqual([
      expect.stringContaining("Issue b"),
      expect.stringContaining("Issue c"),
      expect.stringContaining("Issue a"),
    ]);
  });

  it("does not call the API when a card is dropped back where it started", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, position: 1024 }),
      makeIssue({ id: "b", status: "todo", number: 2, position: 2048 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await drag(wrapper, { issueId: "b", fromLabel: "待开始", toLabel: "待开始", newIndex: 1 });

    expect(apiMock.moveIssue).not.toHaveBeenCalled();
  });

  it("puts the card back and shows a message when the move is rejected", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, position: 1024 }),
      makeIssue({ id: "b", status: "todo", number: 2, position: 2048 }),
    ]);
    backend.moveError = new ApiError({
      status: 409,
      code: "position_conflict",
      message: "Issue position is stale",
    });

    const wrapper = mountBoard();
    await flushPromises();

    await drag(wrapper, { issueId: "a", fromLabel: "待开始", toLabel: "进行中", newIndex: 0 });
    await flushPromises();

    // Back in its original column, at its original order.
    const todo = wrapper.find('section[aria-label="待开始"]');
    expect(todo.findAll("article.card").map((card) => card.attributes("aria-label"))).toEqual([
      expect.stringContaining("Issue a"),
      expect.stringContaining("Issue b"),
    ]);
    expect(wrapper.find('section[aria-label="进行中"]').findAll("article.card")).toHaveLength(0);
    expect(wrapper.find(".action-error").text()).toContain("移动失败，请重试");
  });

  it("serializes rapid drags of the same card instead of interleaving them", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, position: 1024 })]);

    // Hold the first request open so the second drag arrives while it runs.
    let releaseFirst: () => void = () => {};
    const firstRequest = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    apiMock.moveIssue.mockImplementationOnce(async () => {
      await firstRequest;
      return backend.move("a", {
        status: "in_progress",
        before_id: null,
        after_id: null,
      });
    });

    const wrapper = mountBoard();
    await flushPromises();

    // First gesture applies its optimistic update and starts the request, but
    // does not settle: the request is held open.
    await gesture(wrapper, { issueId: "a", fromLabel: "待开始", toLabel: "进行中", newIndex: 0 });
    const cached = wrapper.find('section[aria-label="进行中"]');
    expect(cached.findAll("article.card")).toHaveLength(1);
    await nextTick();

    // The card now renders in its optimistic column, so the second drag starts
    // there — a real second drag sees the same thing.
    await gesture(wrapper, { issueId: "a", fromLabel: "进行中", toLabel: "已完成", newIndex: 0 });

    // Only the first request is in flight; the second is queued behind it.
    expect(apiMock.moveIssue).toHaveBeenCalledTimes(1);

    releaseFirst();
    await flushPromises();
    await flushPromises();
    await flushPromises();

    expect(apiMock.moveIssue).toHaveBeenCalledTimes(2);
    expect(apiMock.moveIssue.mock.calls[1]?.[1]).toEqual(
      expect.objectContaining({ status: "done", before_id: null, after_id: null }),
    );
  });

  it("moves a card dropped on an empty column", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, position: 1024 })]);

    const wrapper = mountBoard();
    await flushPromises();

    expect(wrapper.find('section[aria-label="已完成"]').find(".empty").exists()).toBe(true);

    await drag(wrapper, { issueId: "a", fromLabel: "待开始", toLabel: "已完成", newIndex: 0 });
    await flushPromises();
    await flushPromises();

    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ status: "done", before_id: null, after_id: null }),
    );

    // The target column's derived state is what the next render reads; the DOM
    // alone cannot tell, because Sortable has already moved the card node.
    const done = wrapper.find('section[aria-label="已完成"]');
    expect(done.find(".count").text()).toBe("1");
    expect(done.find(".empty").exists()).toBe(false);
  });
});

describe("BoardPage card interaction", () => {
  it("opens the detail panel when a card is clicked", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("article.card").trigger("click");
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);
  });

  it("makes cards focusable and opens them from the keyboard", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    const card = wrapper.find("article.card");
    expect(card.attributes("tabindex")).toBe("0");

    await card.trigger("keydown", { key: "Enter" });
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);

    await wrapper.find("button[aria-label='关闭详情']").trigger("click");

    await card.trigger("keydown", { key: " " });
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);
  });

  it("does not open the panel from the card's action buttons", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    const editButton = wrapper.findAll("button").find((button) => button.text() === "编辑");
    await editButton!.trigger("click");
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(false);
    expect(wrapper.find("form.editor").exists()).toBe(true);
  });

  it("starts drags from the grip and never from the card's controls", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    const sortable = sortableFor(wrapper, "待开始") as unknown as {
      options: { filter: string; handle: string };
    };
    const { filter, handle } = sortable.options;

    /** Mirrors SortableJS's filter check: walk outward from the press target. */
    function filtered(target: Element | null, container: Element): boolean {
      return filter.split(",").some((part) => {
        let node: Element | null = target;
        while (node && node !== container) {
          if (node.matches(part.trim())) {
            return true;
          }
          node = node.parentElement;
        }
        return false;
      });
    }

    /** Mirrors SortableJS's handle check. */
    function onHandle(target: Element | null, container: Element): boolean {
      let node: Element | null = target;
      while (node && node !== container) {
        if (node.matches(handle)) {
          return true;
        }
        node = node.parentElement;
      }
      return false;
    }

    const section = wrapper.find('section[aria-label="待开始"]').element;
    const card = wrapper.find("article.card").element;
    const grip = wrapper.find(".drag-handle").element;
    const editButton = wrapper.find('section[aria-label="待开始"] button.edit').element;

    // A press on the grip starts a drag; the grip itself is not filtered.
    expect(onHandle(grip, section)).toBe(true);
    expect(filtered(grip, section)).toBe(false);
    // The card body is not a drag handle, so it stays a click target.
    expect(onHandle(card, section)).toBe(false);
    // A press on 编辑 must not start a drag or become filtered into one.
    expect(onHandle(editButton, section)).toBe(false);
    expect(filtered(editButton, section)).toBe(true);
  });
});

describe("BoardPage detail panel", () => {
  /** Opens the panel and switches to fake timers for the debounce window. */
  async function openPanel(wrapper: ReturnType<typeof mountBoard>) {
    await wrapper.find("article.card").trigger("click");
    await flushPromises();
    const panel = wrapper.find("aside.issue-panel");
    // Fake timers go on only after the queries have settled: Vue Query's
    // scheduler uses timers, so freezing the clock before mount would stall it.
    vi.useFakeTimers();
    return panel;
  }

  /** Advances past the autosave debounce and settles the request. */
  async function passDebounce(): Promise<void> {
    vi.advanceTimersByTime(550);
    await vi.runOnlyPendingTimersAsync?.();
    await flushPromises();
    await flushPromises();
  }

  it("shows the issue's fields and number in the panel", async () => {
    seed([
      makeIssue({
        id: "a",
        status: "todo",
        number: 7,
        title: "写周报",
        description: "周报正文",
        priority: "high",
        due_date: "2026-12-01",
      }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    expect((panel.find("input[aria-label='标题']").element as HTMLInputElement).value).toBe(
      "写周报",
    );
    expect((panel.find("textarea[aria-label='描述']").element as HTMLTextAreaElement).value).toBe(
      "周报正文",
    );
    expect((panel.find("select[aria-label='优先级']").element as HTMLSelectElement).value).toBe(
      "high",
    );
    expect((panel.find("input[aria-label='截止日期']").element as HTMLInputElement).value).toBe(
      "2026-12-01",
    );
    expect(panel.text()).toContain("#7");
    vi.useRealTimers();
  });

  it("autosaves an edited title and reflects it on the card", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "旧标题" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("input[aria-label='标题']").setValue("新标题");
    expect(apiMock.updateIssue).not.toHaveBeenCalled();

    await passDebounce();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ title: "新标题", expected_revision: 0 }),
    );
    expect(wrapper.find("article.card").text()).toContain("新标题");
    vi.useRealTimers();
  });

  it("never sends status through PATCH", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();

    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ status: "done", before_id: null, after_id: null }),
    );
    const patchCalls = apiMock.updateIssue.mock.calls as unknown as [string, Record<string, unknown>][];
    for (const [, body] of patchCalls) {
      expect(body).not.toHaveProperty("status");
    }
    vi.useRealTimers();
  });

  it("moves the card into the target column when the status changes", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();

    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(0);
    expect(wrapper.find('section[aria-label="已完成"]').findAll("article.card")).toHaveLength(1);
    vi.useRealTimers();
  });

  it("appends to the bottom of the target column without disturbing its order", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1 }),
      makeIssue({ id: "b", status: "done", number: 2, position: 1024 }),
      makeIssue({ id: "c", status: "done", number: 3, position: 2048 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();

    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ status: "done", before_id: "c", after_id: null }),
    );
    const done = wrapper.find('section[aria-label="已完成"]');
    expect(done.findAll("article.card").map((card) => card.attributes("aria-label"))).toEqual([
      expect.stringContaining("Issue b"),
      expect.stringContaining("Issue c"),
      expect.stringContaining("Issue a"),
    ]);
    vi.useRealTimers();
  });

  it("does not move the card when the pending field save fails", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);
    vi.useRealTimers();

    apiMock.updateIssue.mockRejectedValue(
      new ApiError({ status: 500, code: "internal", message: "服务器错误" }),
    );

    await panel.find("input[aria-label='标题']").setValue("改坏了");
    await panel.find("select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();

    expect(apiMock.moveIssue).not.toHaveBeenCalled();
    // Two independent surfaces report it: the draft's save error and the
    // panel's own note that the status change was skipped.
    const errors = wrapper.findAll("aside.issue-panel .panel-error").map((node) => node.text());
    expect(errors.join(" | ")).toContain("未执行状态变更");
    expect(errors.join(" | ")).toContain("保存失败");
    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(1);
  });

  it("restores the original value and reports it when a save fails", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    apiMock.updateIssue.mockRejectedValue(
      new ApiError({ status: 500, code: "internal", message: "服务器错误" }),
    );

    await panel.find("input[aria-label='标题']").setValue("改坏了");
    await passDebounce();

    const input = wrapper.find("aside.issue-panel input[aria-label='标题']");
    expect((input.element as HTMLInputElement).value).toBe("原标题");
    expect(wrapper.find("aside.issue-panel .panel-error").text()).toContain("保存失败");
    vi.useRealTimers();
  });

  it("keeps the user's text and shows field errors on a 422", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    apiMock.updateIssue.mockRejectedValue(
      new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { title: "too_long" },
      }),
    );

    await panel.find("input[aria-label='标题']").setValue("很长的标题");
    await passDebounce();

    const input = wrapper.find("aside.issue-panel input[aria-label='标题']");
    expect((input.element as HTMLInputElement).value).toBe("很长的标题");
    expect(wrapper.find("aside.issue-panel .field-error").text()).toBe("too_long");
    vi.useRealTimers();
  });

  it("saves a pending edit when the panel is closed", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("input[aria-label='标题']").setValue("关闭前输入");
    expect(apiMock.updateIssue).not.toHaveBeenCalled();

    await wrapper.find("button[aria-label='关闭详情']").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ title: "关闭前输入" }),
    );
    expect(wrapper.find("aside.issue-panel").exists()).toBe(false);
    expect(wrapper.find("article.card").text()).toContain("关闭前输入");
    vi.useRealTimers();
  });

  it("opens the panel again with the saved value", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "原标题" })]);

    const wrapper = mountBoard();
    await flushPromises();
    let panel = await openPanel(wrapper);

    await panel.find("input[aria-label='标题']").setValue("保存过的标题");
    await passDebounce();

    await wrapper.find("button[aria-label='关闭详情']").trigger("click");
    await flushPromises();

    panel = await openPanel(wrapper);
    const input = panel.find("input[aria-label='标题']");
    expect((input.element as HTMLInputElement).value).toBe("保存过的标题");
    vi.useRealTimers();
  });

  it("closes on Esc from inside the panel", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();
    await openPanel(wrapper);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(false);
  });

  it("closes when the backdrop outside the panel is clicked", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();
    await openPanel(wrapper);
    vi.useRealTimers();
    await flushPromises();

    await wrapper.find(".panel-backdrop").trigger("click");
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(false);
  });

  it("archives only after the panel's confirmation and closes the panel", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "待归档" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);
    vi.useRealTimers();

    await panel.findAll("button").find((button) => button.text() === "归档")!.trigger("click");
    expect(apiMock.archiveIssue).not.toHaveBeenCalled();
    expect(panel.text()).toContain("确定吗");

    await panel.findAll("button").find((button) => button.text() === "确认归档")!.trigger("click");
    await flushPromises();

    expect(apiMock.archiveIssue).toHaveBeenCalledWith("a");
    expect(wrapper.find("aside.issue-panel").exists()).toBe(false);
    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(0);
  });

  it("keeps the panel open and reports it when archiving fails", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);
    backend.archiveError = new ApiError({ status: 500, code: "internal", message: "服务器错误" });

    const wrapper = mountBoard();
    await flushPromises();
    await openPanel(wrapper);
    vi.useRealTimers();
    await flushPromises();

    const panel = wrapper.find("aside.issue-panel");
    await panel.findAll("button").find((button) => button.text() === "归档")!.trigger("click");
    await panel.findAll("button").find((button) => button.text() === "确认归档")!.trigger("click");
    await flushPromises();
    await flushPromises();
    await nextTick();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);
    expect(wrapper.find("aside.issue-panel .panel-error").text()).toContain("归档失败");
    expect(wrapper.find('section[aria-label="待开始"]').findAll("article.card")).toHaveLength(1);
  });
});

describe("BoardPage labels", () => {
  /** Opens the panel and switches to fake timers for the debounce window. */
  async function openPanel(wrapper: ReturnType<typeof mountBoard>) {
    await wrapper.find("article.card").trigger("click");
    await flushPromises();
    const panel = wrapper.find("aside.issue-panel");
    vi.useFakeTimers();
    return panel;
  }

  async function passDebounce(): Promise<void> {
    vi.advanceTimersByTime(550);
    await vi.runOnlyPendingTimersAsync?.();
    await flushPromises();
    await flushPromises();
  }

  /** Settles query refetches without firing a debounce timer. */
  async function settleQueries(): Promise<void> {
    await flushPromises();
    await flushPromises();
  }

  function embedded(labels: Label[]): Issue["labels"] {
    return labels.map((label) => ({ id: label.id, name: label.name, color: label.color }));
  }

  function buttonWithText(container: DOMWrapper<Element>, text: string) {
    const button = container.findAll("button").find((candidate) => candidate.text() === text);
    if (!button) {
      throw new Error(`no button labelled ${text}`);
    }
    return button;
  }

  it("renders at most three labels on the card plus a +N chip", async () => {
    const labels = [
      makeLabel("label-1", "alpha"),
      makeLabel("label-2", "beta"),
      makeLabel("label-3", "gamma"),
      makeLabel("label-4", "delta"),
    ];
    seed(
      [makeIssue({ id: "a", status: "todo", number: 1, labels: embedded(labels) })],
      labels,
    );

    const wrapper = mountBoard();
    await flushPromises();

    const chips = wrapper
      .find("article.card")
      .findAll(".labels li")
      .map((chip) => chip.text());
    expect(chips).toEqual(["alpha", "beta", "gamma", "+1"]);
  });

  it("assigns a label from the panel and reflects it on the card", async () => {
    const bug = makeLabel("label-1", "bug");
    const feature = makeLabel("label-2", "feature", "#3b82f6");
    seed(
      [makeIssue({ id: "a", status: "todo", number: 1, labels: embedded([bug]) })],
      [bug, feature],
    );

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("select[aria-label='添加标签']").setValue(feature.id);
    await passDebounce();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ label_ids: [bug.id, feature.id] }),
    );
    const chips = wrapper
      .find("article.card")
      .findAll(".labels li")
      .map((chip) => chip.text());
    expect(chips).toEqual(["bug", "feature"]);
    vi.useRealTimers();
  });

  it("removes an assigned label from the panel", async () => {
    const bug = makeLabel("label-1", "bug");
    const feature = makeLabel("label-2", "feature", "#3b82f6");
    seed(
      [makeIssue({ id: "a", status: "todo", number: 1, labels: embedded([bug, feature]) })],
      [bug, feature],
    );

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await panel.find("button[aria-label='移除标签：bug']").trigger("click");
    await passDebounce();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ label_ids: [feature.id] }),
    );
    const chips = wrapper
      .find("article.card")
      .findAll(".labels li")
      .map((chip) => chip.text());
    expect(chips).toEqual(["feature"]);
    vi.useRealTimers();
  });

  it("creates a label from the panel and assigns it to the issue", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })], []);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await buttonWithText(panel, "新建标签").trigger("click");
    await panel.find("input[aria-label='新标签名称']").setValue("urgent");
    await panel.find("form.create-form").trigger("submit");
    await settleQueries();

    expect(apiMock.createLabel).toHaveBeenCalledWith({ name: "urgent", color: "#3b82f6" });
    await passDebounce();
    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ label_ids: [expect.any(String)] }),
    );
    expect(wrapper.find("article.card").text()).toContain("urgent");
    vi.useRealTimers();
  });

  it("rejects a duplicate label name with the backend's field error", async () => {
    const bug = makeLabel("label-1", "bug");
    seed([makeIssue({ id: "a", status: "todo", number: 1 })], [bug]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await buttonWithText(panel, "新建标签").trigger("click");
    await panel.find("input[aria-label='新标签名称']").setValue("bug");
    await panel.find("form.create-form").trigger("submit");
    await settleQueries();

    expect(apiMock.updateIssue).not.toHaveBeenCalled();
    expect(panel.text()).toContain("同名标签已存在");
    vi.useRealTimers();
  });

  it("renames a label through the manager and updates the cards", async () => {
    const bug = makeLabel("label-1", "bug");
    seed(
      [makeIssue({ id: "a", status: "todo", number: 1, labels: embedded([bug]) })],
      [bug],
    );

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await buttonWithText(panel, "管理标签").trigger("click");
    await buttonWithText(panel, "编辑").trigger("click");
    await panel.find("input[aria-label='编辑名称：bug']").setValue("defect");
    await buttonWithText(panel, "保存").trigger("click");
    await settleQueries();

    expect(apiMock.updateLabel).toHaveBeenCalledWith("label-1", { name: "defect" });
    expect(wrapper.find("article.card").text()).toContain("defect");
    vi.useRealTimers();
  });

  it("deletes a label only after confirmation and removes it from the card", async () => {
    const bug = makeLabel("label-1", "bug");
    seed(
      [makeIssue({ id: "a", status: "todo", number: 1, labels: embedded([bug]) })],
      [bug],
    );

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openPanel(wrapper);

    await buttonWithText(panel, "管理标签").trigger("click");
    await buttonWithText(panel, "删除").trigger("click");
    expect(apiMock.deleteLabel).not.toHaveBeenCalled();

    await buttonWithText(panel, "确认删除").trigger("click");
    await settleQueries();

    expect(apiMock.deleteLabel).toHaveBeenCalledWith("label-1");
    expect(wrapper.find("article.card").findAll(".labels li")).toHaveLength(0);
    vi.useRealTimers();
  });
});

describe("BoardPage shortcuts", () => {
  it("opens the creator with C from the board", async () => {
    const wrapper = mountBoard();
    await flushPromises();

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "c" }));
    await flushPromises();

    expect(wrapper.find('section[aria-label="待开始"] form.creator').exists()).toBe(true);
  });

  it("ignores C while the detail panel is open so the draft survives", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();
    await wrapper.find("article.card").trigger("click");
    await flushPromises();
    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "c" }));
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);
    expect(wrapper.findAll("form.creator")).toHaveLength(0);
  });

  it("does not open the creator when C is typed into a field", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();
    await wrapper.find("article.card").trigger("click");
    await flushPromises();

    const description = wrapper.find("aside.issue-panel textarea[aria-label='描述']");
    description.element.dispatchEvent(new KeyboardEvent("keydown", { key: "c", bubbles: true }));
    await flushPromises();

    expect(wrapper.findAll("form.creator")).toHaveLength(0);
  });

  it("saves through the keyboard alone: open, edit, change status, close", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "键盘任务" })]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("article.card").trigger("keydown", { key: "Enter" });
    await flushPromises();
    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);

    await wrapper.find("aside.issue-panel input[aria-label='标题']").setValue("键盘改过");
    await wrapper.find("aside.issue-panel select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ title: "键盘改过" }),
    );
    expect(apiMock.moveIssue).toHaveBeenCalled();
    expect(wrapper.find('section[aria-label="已完成"]').findAll("article.card")).toHaveLength(1);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await flushPromises();
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(false);
    expect(wrapper.find('section[aria-label="已完成"]').text()).toContain("键盘改过");
  });
});
