import { describe, expect, it } from "vitest";

import type { Issue, StatusDefinition } from "../../api/schemas";
import { buildColumns, isOverdue, sortByPosition, todayIsoDate } from "./boardGroups";

const STATUSES: StatusDefinition[] = [
  { key: "backlog", name: "待办池", color: "#94a3b8", category: "unstarted", position: 1, is_system: true },
  { key: "todo", name: "待开始", color: "#64748b", category: "unstarted", position: 2, is_system: true },
  { key: "in_progress", name: "进行中", color: "#3b82f6", category: "started", position: 3, is_system: true },
];

function issue(overrides: Partial<Issue> & Pick<Issue, "id" | "status" | "position">): Issue {
  return {
    tenant_id: "tenant-1",
    number: 1,
    title: `Issue ${overrides.id}`,
    description: "",
    priority: "none",
    due_date: null,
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

describe("buildColumns", () => {
  it("renders every known status in metadata order, including empty ones", () => {
    const columns = buildColumns(STATUSES, []);

    expect(columns.map((column) => column.key)).toEqual(["backlog", "todo", "in_progress"]);
    expect(columns.every((column) => column.count === 0)).toBe(true);
    expect(columns.map((column) => column.name)).toEqual(["待办池", "待开始", "进行中"]);
  });

  it("groups issues by status and orders them by position", () => {
    const issues = [
      issue({ id: "c", status: "todo", position: 3072 }),
      issue({ id: "a", status: "backlog", position: 1024 }),
      issue({ id: "b", status: "todo", position: 1024 }),
    ];

    const columns = buildColumns(STATUSES, issues);

    expect(columns[0]?.issues.map((item) => item.id)).toEqual(["a"]);
    expect(columns[1]?.issues.map((item) => item.id)).toEqual(["b", "c"]);
    expect(columns[1]?.count).toBe(2);
  });

  it("keeps issues whose status is missing from meta visible in trailing columns", () => {
    const columns = buildColumns(STATUSES, [
      issue({ id: "x", status: "custom", position: 1024 }),
    ]);

    expect(columns).toHaveLength(4);
    expect(columns[3]?.key).toBe("custom");
    expect(columns[3]?.count).toBe(1);
    expect(columns[3]?.color).toBe("#94a3b8");
  });

  it("derives columns from issues when meta returned no statuses", () => {
    const columns = buildColumns([], [
      issue({ id: "a", status: "done", position: 1024 }),
      issue({ id: "b", status: "backlog", position: 1024 }),
    ]);

    expect(columns.map((column) => column.key)).toEqual(["done", "backlog"]);
    expect(columns.every((column) => column.count === 1)).toBe(true);
  });
});

describe("sortByPosition", () => {
  it("uses the id to break position ties deterministically", () => {
    const sorted = sortByPosition([
      issue({ id: "b", status: "todo", position: 1024 }),
      issue({ id: "a", status: "todo", position: 1024 }),
    ]);

    expect(sorted.map((item) => item.id)).toEqual(["a", "b"]);
  });

  it("does not mutate the input array", () => {
    const input = [
      issue({ id: "b", status: "todo", position: 2048 }),
      issue({ id: "a", status: "todo", position: 1024 }),
    ];
    sortByPosition(input);

    expect(input.map((item) => item.id)).toEqual(["b", "a"]);
  });
});

describe("isOverdue", () => {
  it("treats dates before today as overdue", () => {
    expect(isOverdue("2026-11-27", "2026-11-28")).toBe(true);
  });

  it("does not flag today or future dates", () => {
    expect(isOverdue("2026-11-28", "2026-11-28")).toBe(false);
    expect(isOverdue("2026-12-01", "2026-11-28")).toBe(false);
  });

  it("never flags a missing due date", () => {
    expect(isOverdue(null, "2026-11-28")).toBe(false);
  });

  it("formats today as YYYY-MM-DD in local time", () => {
    expect(todayIsoDate(new Date(2026, 10, 28))).toBe("2026-11-28");
  });
});
