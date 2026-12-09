import { describe, expect, it } from "vitest";

import type { BatchResult, Issue, StatusDefinition } from "../api/schemas";
import {
  DEFAULT_TABLE_COLUMNS,
  batchCodeLabel,
  batchSummary,
  defaultTableSort,
  flattenGroups,
  groupIssues,
  nextSort,
  parseLayout,
  parseTableGrouping,
  parseTableSort,
  sanitizeTableColumns,
  selectionRange,
  toggleTableColumn,
} from "./issueTable";

const STATUSES: StatusDefinition[] = [
  { key: "backlog", name: "待办池", color: "#94a3b8", category: "unstarted", position: 1, is_system: true },
  { key: "todo", name: "待开始", color: "#64748b", category: "unstarted", position: 2, is_system: true },
  { key: "done", name: "已完成", color: "#22c55e", category: "done", position: 5, is_system: true },
];

const PRIORITIES = ["urgent", "high", "medium", "low", "none"];

function makeIssue(id: string, status: string, priority = "none"): Issue {
  return {
    id,
    tenant_id: "tenant",
    number: 1,
    title: id,
    description: "",
    status,
    priority,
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
  };
}

describe("table preferences", () => {
  it("normalizes stored columns in header order and drops unknown keys", () => {
    expect(sanitizeTableColumns(["labels", "title", "nope", "title"])).toEqual([
      "title",
      "labels",
    ]);
    expect(sanitizeTableColumns(undefined)).toEqual(DEFAULT_TABLE_COLUMNS);
    expect(sanitizeTableColumns([])).toEqual(DEFAULT_TABLE_COLUMNS);
  });

  it("adds columns in canonical order and refuses hiding the last one", () => {
    expect(toggleTableColumn(["title"], "due_date")).toEqual(["title", "due_date"]);
    expect(toggleTableColumn(["title", "status"], "title")).toEqual(["status"]);
    expect(toggleTableColumn(["title"], "title")).toBeNull();
  });

  it("cycles a header between ascending and descending", () => {
    const first = nextSort(defaultTableSort(), "title");
    expect(first).toEqual({ key: "title", order: "asc" });
    expect(nextSort(first, "title")).toEqual({ key: "title", order: "desc" });
    expect(nextSort(first, "priority")).toEqual({ key: "priority", order: "asc" });
  });

  it("falls back safely on malformed stored values", () => {
    expect(parseTableSort({ key: "labels", order: "desc" })).toEqual(defaultTableSort());
    expect(parseTableSort({ key: "title", order: "desc" })).toEqual({
      key: "title",
      order: "desc",
    });
    expect(parseTableGrouping("status")).toBe("status");
    expect(parseTableGrouping("project")).toBe("project");
    expect(parseTableGrouping("nope")).toBe("none");
    expect(parseLayout("table")).toBe("table");
    expect(parseLayout("gantt")).toBe("board");
  });
});

describe("grouping and selection", () => {
  const issues = [
    makeIssue("a", "todo", "high"),
    makeIssue("b", "backlog", "urgent"),
    makeIssue("c", "todo", "low"),
    makeIssue("d", "unknown", "none"),
  ];

  it("groups by metadata order and keeps unknown keys at the end", () => {
    const groups = groupIssues(issues, "status", STATUSES, PRIORITIES);
    expect(groups.map((group) => group.key)).toEqual([
      "backlog",
      "todo",
      "unknown",
    ]);
    expect(groups[0].label).toBe("待办池");
    expect(groups[1].issues.map((issue) => issue.id)).toEqual(["a", "c"]);
    expect(groups[2].label).toBe("unknown");
  });

  it("groups by priority order and flattens back to row order", () => {
    const groups = groupIssues(issues, "priority", STATUSES, PRIORITIES);
    expect(groups.map((group) => group.key)).toEqual(["urgent", "high", "low", "none"]);
    expect(flattenGroups(groups).map((issue) => issue.id)).toEqual([
      "b",
      "a",
      "c",
      "d",
    ]);
  });

  it("groups by project in project order", () => {
    const projects = [
      {
        id: "project-1",
        tenant_id: "tenant",
        name: "Alpha",
        color: "#123456",
        is_default: true,
        created_at: "2026-12-09T00:00:00Z",
      },
      {
        id: "project-2",
        tenant_id: "tenant",
        name: "Beta",
        color: "#654321",
        is_default: false,
        created_at: "2026-12-09T00:00:00Z",
      },
    ];
    const mixed = [
      makeIssue("a", "todo"),
      { ...makeIssue("b", "backlog"), project_id: "project-2" },
    ];

    const groups = groupIssues(mixed, "project", STATUSES, PRIORITIES, projects);
    expect(groups.map((group) => group.key)).toEqual(["project-1", "project-2"]);
    expect(groups.map((group) => group.label)).toEqual(["Alpha", "Beta"]);
    expect(groups[1].issues.map((issue) => issue.id)).toEqual(["b"]);
  });

  it("returns no groups for an empty table", () => {
    expect(groupIssues([], "status", STATUSES, PRIORITIES)).toEqual([]);
  });

  it("selects the range between the anchor and the target in either direction", () => {
    const ids = ["a", "b", "c", "d"];
    expect(selectionRange(ids, "b", "d")).toEqual(["b", "c", "d"]);
    expect(selectionRange(ids, "d", "b")).toEqual(["b", "c", "d"]);
    expect(selectionRange(ids, null, "c")).toEqual(["c"]);
    expect(selectionRange(ids, "missing", "c")).toEqual(["c"]);
  });
});

describe("batch summary", () => {
  const result = (overrides: Partial<BatchResult>): BatchResult => ({
    updated: 0,
    unchanged: 0,
    skipped: 0,
    results: [],
    ...overrides,
  });

  it("explains every skip reason with counts", () => {
    const summary = batchSummary(
      result({
        updated: 1,
        unchanged: 1,
        skipped: 3,
        results: [
          { issue_id: "a", outcome: "updated" },
          { issue_id: "b", outcome: "unchanged" },
          { issue_id: "c", outcome: "skipped", code: "archived" },
          { issue_id: "d", outcome: "skipped", code: "not_found" },
          { issue_id: "e", outcome: "skipped", code: "archived" },
        ],
      }),
    );
    expect(summary).toBe(
      "批量操作：已更新 1 项，1 项无变化，3 项跳过（2 项任务已归档、1 项任务不存在或不可见）。",
    );
  });

  it("falls back to the raw code for unknown reasons", () => {
    expect(batchCodeLabel("weird_code")).toBe("weird_code");
    expect(batchCodeLabel(undefined)).toBe("操作失败");
  });

  it("summarizes a fully successful batch", () => {
    expect(
      batchSummary(result({ updated: 2, results: [{ issue_id: "a", outcome: "updated" }] })),
    ).toBe("批量操作：已更新 2 项。");
  });
});
