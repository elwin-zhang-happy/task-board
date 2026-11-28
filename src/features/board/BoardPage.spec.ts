import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import BoardPage from "./BoardPage.vue";
import type { Issue, MetaResponse } from "../../api/schemas";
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

type ApiModule = typeof import("../../api/issues");

const apiMock = vi.hoisted(() => ({
  listIssues: vi.fn(),
  createIssue: vi.fn(),
  updateIssue: vi.fn(),
  archiveIssue: vi.fn(),
  getMeta: vi.fn(),
  getHealth: vi.fn(),
  resolveApiConfig: vi.fn(),
  resetApiConfig: vi.fn(),
}));

vi.mock("../../api/issues", async (importOriginal) => {
  const actual = await importOriginal<ApiModule>();
  return {
    ...actual,
    listIssues: apiMock.listIssues,
    createIssue: apiMock.createIssue,
    updateIssue: apiMock.updateIssue,
    archiveIssue: apiMock.archiveIssue,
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

vi.mock("../../api/config", () => ({
  resolveApiConfig: apiMock.resolveApiConfig,
  resetApiConfig: apiMock.resetApiConfig,
}));

function mountBoard() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0, gcTime: Infinity } },
  });
  return mount(BoardPage, {
    global: {
      plugins: [createPinia(), [VueQueryPlugin, { queryClient }]],
    },
    attachTo: document.body,
  });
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
  createError: unknown;
  archiveError: unknown;
  private nextNumber = 1;

  list(): { items: Issue[]; total: number } {
    return { items: [...this.items], total: this.items.length };
  }

  async create(input: { title: string; status?: string }): Promise<Issue> {
    if (this.createError) {
      throw this.createError;
    }
    const created = makeIssue({
      id: `created-${this.nextNumber}`,
      status: input.status ?? "backlog",
      title: input.title,
      number: this.nextNumber,
      position: 1024 + this.items.length * 1024,
    });
    this.nextNumber += 1;
    this.items.push(created);
    return created;
  }

  async update(id: string, patch: Partial<Issue>): Promise<Issue> {
    const existing = this.items.find((item) => item.id === id);
    if (!existing) {
      throw new Error(`missing issue ${id}`);
    }
    const saved = { ...existing, ...patch, revision: existing.revision + 1 };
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
}

const backend = new FakeBackend();

function seed(items: Issue[]): void {
  backend.items = items;
  backend.createError = undefined;
  backend.archiveError = undefined;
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
});

afterEach(() => {
  apiMock.listIssues.mockReset();
  apiMock.createIssue.mockReset();
  apiMock.updateIssue.mockReset();
  apiMock.archiveIssue.mockReset();
  apiMock.getMeta.mockReset();
  apiMock.getHealth.mockReset();
  apiMock.resolveApiConfig.mockReset();
  apiMock.resetApiConfig.mockReset();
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
