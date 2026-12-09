import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";

import type { Issue, Label, StatusDefinition } from "../../api/schemas";
import IssueTable from "./IssueTable.vue";
import { DEFAULT_TABLE_COLUMNS, defaultTableSort } from "../../shared/issueTable";

const STATUSES: StatusDefinition[] = [
  { key: "backlog", name: "待办池", color: "#94a3b8", category: "unstarted", position: 1, is_system: true },
  { key: "todo", name: "待开始", color: "#64748b", category: "unstarted", position: 2, is_system: true },
  { key: "done", name: "已完成", color: "#22c55e", category: "done", position: 5, is_system: true },
];

const PRIORITIES = ["urgent", "high", "medium", "low", "none"];

const LABELS: Label[] = [
  {
    id: "label-1",
    tenant_id: "tenant",
    name: "bug",
    color: "#ef4444",
    created_at: "2026-11-27T00:00:00Z",
  },
];

function makeIssue(
  id: string,
  status: string,
  overrides: Partial<Issue> = {},
): Issue {
  return {
    id,
    tenant_id: "tenant",
    number: 1,
    title: `任务 ${id}`,
    description: "",
    status,
    priority: "none",
    due_date: null,
    position: 1024,
    parent_id: null,
    parent: null,
    project_id: "project-1",
    project: { id: "project-1", name: "项目", color: "#3b82f6" },
    subtask_progress: { total: 0, completed: 0 },
    revision: 0,
    labels: [],
    archived_at: null,
    created_at: "2026-11-27T00:00:00Z",
    updated_at: "2026-11-27T00:00:00Z",
    ...overrides,
  };
}

const ISSUES = [
  makeIssue("a", "todo", { labels: [{ id: "label-1", name: "bug", color: "#ef4444" }] }),
  makeIssue("b", "backlog", { priority: "urgent", due_date: "2026-12-01" }),
  makeIssue("c", "done", { priority: "high" }),
];

function mountTable(overrides: Record<string, unknown> = {}) {
  return mount(IssueTable, {
    props: {
      issues: ISSUES,
      statuses: STATUSES,
      priorities: PRIORITIES,
      labels: LABELS,
      projects: [],
      columns: DEFAULT_TABLE_COLUMNS,
      sort: defaultTableSort(),
      grouping: "none",
      selectedIds: [],
      readOnly: false,
      busy: false,
      ...overrides,
    },
  });
}

/** Returns the last emitted payload; the test target predates `Array#at`. */
function last<T>(events: T[] | undefined): T | undefined {
  return events && events.length > 0 ? events[events.length - 1] : undefined;
}

describe("IssueTable", () => {
  it("renders the visible columns and hides the rest", () => {
    const wrapper = mountTable({ columns: ["title", "priority"] });
    const headers = wrapper.findAll("thead th").map((header) => header.text());
    expect(headers).toEqual(["", "标题", "优先级"]);
    expect(wrapper.findAll("thead th").some((header) => header.text() === "状态")).toBe(
      false,
    );
    expect(
      wrapper.findAll("thead th").some((header) => header.text() === "截止日期"),
    ).toBe(false);
  });

  it("emits the sort key from a header and ignores non-sortable columns", async () => {
    const wrapper = mountTable();
    const title = wrapper
      .findAll(".sort-button")
      .find((button) => button.text().includes("标题"));
    await title?.trigger("click");
    expect(wrapper.emitted("sort")).toEqual([["title"]]);

    const labelHeader = wrapper
      .findAll("thead th")
      .find((header) => header.text() === "标签");
    expect(labelHeader?.find(".sort-button").exists()).toBe(false);
  });

  it("shows the active sort direction", () => {
    const wrapper = mountTable({ sort: { key: "title", order: "desc" } });
    const header = wrapper
      .findAll("thead th")
      .find((candidate) => candidate.text().includes("标题"));
    expect(header?.attributes("aria-sort")).toBe("descending");
    expect(header?.text()).toContain("▼");
  });

  it("emits grouping and column-visibility changes", async () => {
    const wrapper = mountTable();
    await wrapper.find(".table-toolbar select").setValue("status");
    expect(wrapper.emitted("grouping")).toEqual([["status"]]);

    const firstColumn = wrapper.find(".column-option input");
    await firstColumn.trigger("change");
    expect(wrapper.emitted("toggleColumn")).toEqual([["title"]]);
  });

  it("renders group rows in status order", () => {
    const wrapper = mountTable({ grouping: "status" });
    const labels = wrapper.findAll(".group-label").map((label) => label.text());
    expect(labels).toEqual(["待办池", "待开始", "已完成"]);
  });

  it("opens the issue from a row click", async () => {
    const wrapper = mountTable();
    await wrapper.find(".issue-row").trigger("click");
    expect(wrapper.emitted("open")?.[0]?.[0]).toMatchObject({ id: "a" });
  });

  it("toggles a row and extends the selection with Shift", async () => {
    const wrapper = mountTable();
    const rows = wrapper.findAll(".issue-row");

    await rows[0].find("input[type=checkbox]").trigger("click");
    expect(last(wrapper.emitted("selection"))).toEqual([["a"], "a"]);

    await wrapper.setProps({ selectedIds: ["a"] });
    await rows[2].find("input[type=checkbox]").trigger("click", { shiftKey: true });
    expect(last(wrapper.emitted("selection"))).toEqual([["a", "b", "c"], "c"]);
  });

  it("selects all rendered rows from the header checkbox", async () => {
    const wrapper = mountTable();
    await wrapper.find("thead input[type=checkbox]").trigger("change");
    expect(last(wrapper.emitted("selection"))).toEqual([["a", "b", "c"], "c"]);
  });

  it("emits status, priority, label, and archive batches", async () => {
    const wrapper = mountTable({ selectedIds: ["a", "b"] });

    await wrapper.findAll(".batch-select")[0].setValue("done");
    expect(last(wrapper.emitted("batch"))).toEqual([["a", "b"], { status: "done" }]);

    await wrapper.findAll(".batch-select")[1].setValue("high");
    expect(last(wrapper.emitted("batch"))).toEqual([["a", "b"], { priority: "high" }]);

    await wrapper.find(".label-menu input[type=checkbox]").setValue(true);
    await wrapper.find(".label-menu .apply").trigger("click");
    expect(last(wrapper.emitted("batch"))).toEqual([["a", "b"], { label_ids: ["label-1"] }]);

    const beforeArchive = wrapper.emitted("batch")?.length ?? 0;
    const archive = wrapper
      .findAll(".batch-bar button")
      .find((button) => button.text() === "归档");
    await archive?.trigger("click");
    // The first click only arms the confirmation.
    expect(wrapper.emitted("batch")?.length ?? 0).toBe(beforeArchive);
    const confirm = wrapper
      .findAll(".batch-bar button")
      .find((button) => button.text() === "确认归档");
    await confirm?.trigger("click");
    expect(last(wrapper.emitted("batch"))).toEqual([["a", "b"], { archive: true }]);
  });

  it("clears the selection from the batch bar", async () => {
    const wrapper = mountTable({ selectedIds: ["a"] });
    const clear = wrapper
      .findAll(".batch-bar button")
      .find((button) => button.text() === "清除选择");
    await clear?.trigger("click");
    expect(last(wrapper.emitted("selection"))).toEqual([[], null]);
  });
});
