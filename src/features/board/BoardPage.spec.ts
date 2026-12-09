import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { mount, flushPromises, type DOMWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import { createPinia } from "pinia";
import { QueryClient, VueQueryPlugin } from "@tanstack/vue-query";

import BoardPage from "./BoardPage.vue";
import type {
  Activity,
  Agent,
  Comment,
  Issue,
  Label,
  MetaResponse,
  Project,
  Run,
} from "../../api/schemas";
import type { IssueFilters } from "../../api/issues";
import { ApiError } from "../../api/errors";

const TENANT = "00000000-0000-0000-0000-000000000001";

/** Statuses whose category is `done` or `closed`, as the backend counts them. */
const COMPLETED_STATUSES = new Set(["done", "cancelled"]);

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

const PROJECT: Project = {
  id: "project-1",
  tenant_id: TENANT,
  name: "默认项目",
  color: "#64748b",
  is_default: true,
  created_at: "2026-12-09T00:00:00Z",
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
    parent_id: null,
    parent: null,
    project_id: PROJECT.id,
    project: { id: PROJECT.id, name: PROJECT.name, color: PROJECT.color },
    subtask_progress: { total: 0, completed: 0 },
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

function makeComment(
  overrides: Partial<Comment> & Pick<Comment, "id" | "issue_id" | "body">,
): Comment {
  return {
    tenant_id: TENANT,
    parent_id: null,
    author_type: "user",
    author_name: null,
    created_at: "2026-11-28T00:00:00Z",
    updated_at: "2026-11-28T00:00:00Z",
    ...overrides,
  };
}

function makeActivity(
  overrides: Partial<Activity> & Pick<Activity, "id" | "issue_id" | "kind">,
): Activity {
  return {
    tenant_id: TENANT,
    payload: {},
    created_at: "2026-11-27T00:00:00Z",
    ...overrides,
  };
}

function makeAgent(overrides: Partial<Agent> = {}): Agent {
  return {
    id: "agent-1",
    tenant_id: TENANT,
    name: "Coder",
    runtime: "claude-code",
    model: null,
    repo_path: "/repo",
    permission_mode: "acceptEdits",
    max_turns: null,
    timeout_secs: 1800,
    concurrency: 1,
    max_budget_usd: null,
    cli_path: "/usr/local/bin/claude",
    enabled: true,
    created_at: "2026-11-28T00:00:00Z",
    updated_at: "2026-11-28T00:00:00Z",
    ...overrides,
  };
}

function makeRun(overrides: Partial<Run> & Pick<Run, "id" | "issue_id">): Run {
  return {
    tenant_id: TENANT,
    parent_run_id: null,
    agent_id: "agent-1",
    status: "running",
    queue_position: null,
    prompt: "prompt",
    previous_status: "todo",
    issue_revision: 1,
    session_id: null,
    worktree_path: "/tmp/worktree",
    branch: "agent/TASK-1-run",
    exit_code: null,
    error_code: null,
    error_message: null,
    cost_usd: null,
    cancel_requested_at: null,
    started_at: "2026-11-29T00:00:00Z",
    ended_at: null,
    created_at: "2026-11-29T00:00:00Z",
    updated_at: "2026-11-29T00:00:00Z",
    ...overrides,
  };
}

type ApiModule = typeof import("../../api/issues");

const apiMock = vi.hoisted(() => ({
  listIssues: vi.fn(),
  createIssue: vi.fn(),
  updateIssue: vi.fn(),
  archiveIssue: vi.fn(),
  moveIssue: vi.fn(),
  batchUpdateIssues: vi.fn(),
  listIssueChildren: vi.fn(),
  listComments: vi.fn(),
  createComment: vi.fn(),
  updateComment: vi.fn(),
  deleteComment: vi.fn(),
  listIssueActivity: vi.fn(),
  getMeta: vi.fn(),
  getHealth: vi.fn(),
  resolveApiConfig: vi.fn(),
  resetApiConfig: vi.fn(),
  listLabels: vi.fn(),
  createLabel: vi.fn(),
  updateLabel: vi.fn(),
  deleteLabel: vi.fn(),
  listProjects: vi.fn(),
  createProject: vi.fn(),
  updateProject: vi.fn(),
  deleteProject: vi.fn(),
  searchIssues: vi.fn(),
  listRuns: vi.fn(),
  listRunEvents: vi.fn(),
  triggerRun: vi.fn(),
  cancelRun: vi.fn(),
  listAgents: vi.fn(),
  streamEvents: vi.fn(),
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
    batchUpdateIssues: apiMock.batchUpdateIssues,
    listIssueChildren: apiMock.listIssueChildren,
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

vi.mock("../../api/projects", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/projects")>();
  return {
    ...actual,
    listProjects: apiMock.listProjects,
    createProject: apiMock.createProject,
    updateProject: apiMock.updateProject,
    deleteProject: apiMock.deleteProject,
  };
});

vi.mock("../../api/comments", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/comments")>();
  return {
    ...actual,
    listComments: apiMock.listComments,
    createComment: apiMock.createComment,
    updateComment: apiMock.updateComment,
    deleteComment: apiMock.deleteComment,
  };
});

vi.mock("../../api/activity", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/activity")>();
  return {
    ...actual,
    listIssueActivity: apiMock.listIssueActivity,
  };
});

vi.mock("../../api/search", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/search")>();
  return {
    ...actual,
    searchIssues: apiMock.searchIssues,
  };
});

vi.mock("../../api/runs", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/runs")>();
  return {
    ...actual,
    listRuns: apiMock.listRuns,
    listRunEvents: apiMock.listRunEvents,
    triggerRun: apiMock.triggerRun,
    cancelRun: apiMock.cancelRun,
  };
});

vi.mock("../../api/agents", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/agents")>();
  return {
    ...actual,
    listAgents: apiMock.listAgents,
  };
});

vi.mock("../../api/events", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/events")>();
  return {
    ...actual,
    streamEvents: apiMock.streamEvents,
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
      stubs: { teleport: true },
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
  comments: Comment[] = [];
  activity: Activity[] = [];
  createError: unknown;
  archiveError: unknown;
  moveError: unknown;
  commentError: unknown;
  private nextNumber = 1;
  private nextLabel = 1;
  private nextComment = 1;
  private nextActivity = 1;

  list(filters: IssueFilters = {}): { items: Issue[]; total: number } {
    const items = this.items.filter((issue) => {
      if (
        filters.status &&
        filters.status.length > 0 &&
        !filters.status.includes(issue.status)
      ) {
        return false;
      }
      if (
        filters.priority &&
        filters.priority.length > 0 &&
        !filters.priority.includes(issue.priority)
      ) {
        return false;
      }
      if (
        filters.label_id &&
        filters.label_id.length > 0 &&
        !issue.labels.some((label) => filters.label_id?.includes(label.id))
      ) {
        return false;
      }
      if (
        filters.project_id &&
        filters.project_id.length > 0 &&
        !filters.project_id.includes(issue.project_id)
      ) {
        return false;
      }
      if (filters.q) {
        const q = filters.q.toLowerCase();
        if (
          !issue.title.toLowerCase().includes(q) &&
          !issue.description.toLowerCase().includes(q)
        ) {
          return false;
        }
      }
      return true;
    });
    return { items: items.map((issue) => this.withProgress(issue)), total: items.length };
  }

  /** Mirrors the backend's direct-child completion counts. */
  private withProgress(issue: Issue): Issue {
    const children = this.items.filter(
      (candidate) => candidate.parent_id === issue.id && candidate.archived_at === null,
    );
    return {
      ...issue,
      subtask_progress: {
        total: children.length,
        completed: children.filter((candidate) => COMPLETED_STATUSES.has(candidate.status))
          .length,
      },
    };
  }

  async create(input: {
    title: string;
    status?: string;
    label_ids?: string[];
    parent_id?: string | null;
    project_id?: string | null;
  }): Promise<Issue> {
    if (this.createError) {
      throw this.createError;
    }
    const parent = input.parent_id
      ? this.items.find((item) => item.id === input.parent_id)
      : undefined;
    const projectId = input.project_id ?? PROJECT.id;
    const project = projectId === PROJECT.id
      ? { id: PROJECT.id, name: PROJECT.name, color: PROJECT.color }
      : { id: projectId, name: projectId, color: "#3b82f6" };
    const status = input.status ?? "backlog";
    const columnPositions = this.items
      .filter((item) => item.status === status)
      .map((item) => item.position);
    const position =
      columnPositions.length === 0 ? 1024 : Math.min(...columnPositions) - 1024;
    const created = makeIssue({
      id: `created-${this.nextNumber}`,
      status,
      title: input.title,
      number: this.nextNumber,
      position,
      labels: this.labelRefs(input.label_ids ?? []),
      project_id: projectId,
      project,
      parent_id: parent?.id ?? null,
      parent: parent
        ? {
            id: parent.id,
            number: parent.number,
            title: parent.title,
            archived_at: parent.archived_at,
          }
        : null,
    });
    this.nextNumber += 1;
    this.items.push(created);
    this.recordActivity(created.id, "created", {
      status: created.status,
      priority: created.priority,
    });
    return created;
  }

  /** Active direct children of one issue, as the children endpoint returns them. */
  children(parentId: string): { items: Issue[]; total: number } {
    const items = this.items.filter(
      (issue) => issue.parent_id === parentId && issue.archived_at === null,
    );
    return { items: items.map((issue) => this.withProgress(issue)), total: items.length };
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

    const changes: { field: string; from?: unknown; to?: unknown }[] = [];
    for (const field of ["title", "description", "priority", "due_date"] as const) {
      if (fields[field] !== undefined && fields[field] !== existing[field]) {
        changes.push({ field, from: existing[field], to: fields[field] });
      }
    }
    if (label_ids !== undefined) {
      const before = existing.labels.map((label) => label.id).sort().join(",");
      const after = [...(label_ids ?? [])].sort().join(",");
      if (before !== after) {
        changes.push({ field: "labels" });
      }
    }

    this.items = this.items.map((item) => (item.id === id ? saved : item));
    if (changes.length > 0) {
      this.recordActivity(id, "updated", { changes });
    }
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
    this.recordActivity(id, "archived", {});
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

  /** Full-text hits, ranked in list order; the real endpoint uses bm25. */
  search(q: string, limit = 20): {
    items: { issue: Issue; snippet: string }[];
  } {
    const needle = q.toLowerCase();
    const items = this.items
      .filter(
        (issue) =>
          issue.title.toLowerCase().includes(needle) ||
          issue.description.toLowerCase().includes(needle),
      )
      .slice(0, limit);
    return {
      items: items.map((issue) => ({
        issue: this.withProgress(issue),
        snippet: `…<mark>${q}</mark>…`,
      })),
    };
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
    const beforeIndex = input.before_id
      ? column.findIndex((item) => item.id === input.before_id)
      : -1;
    const afterIndex = input.after_id
      ? column.findIndex((item) => item.id === input.after_id)
      : column.length;
    // The real endpoint only accepts neighbours adjacent in the full column;
    // a filtered drop must expand its anchors before posting.
    if (
      (input.before_id !== null && beforeIndex < 0) ||
      (input.after_id !== null && afterIndex < 0) ||
      afterIndex !== beforeIndex + 1
    ) {
      throw new Error("position conflict");
    }
    const before = beforeIndex >= 0 ? column[beforeIndex] : undefined;
    const after = afterIndex < column.length ? column[afterIndex] : undefined;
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
    if (existing.status !== moved.status) {
      this.recordActivity(id, "moved", {
        from: existing.status,
        to: moved.status,
      });
    }
    return { issue: moved, sibling_updates: [] };
  }

  /** Mirrors the backend's per-item batch outcomes. */
  async batch(
    ids: readonly string[],
    patch: {
      status?: string;
      priority?: string;
      label_ids?: string[];
      archive?: boolean;
    },
  ): Promise<{
    updated: number;
    unchanged: number;
    skipped: number;
    results: {
      issue_id: string;
      outcome: string;
      code?: string;
      issue?: Issue;
    }[];
  }> {
    const results: {
      issue_id: string;
      outcome: string;
      code?: string;
      issue?: Issue;
    }[] = [];

    for (const id of ids) {
      const existing = this.items.find((item) => item.id === id);
      if (!existing) {
        results.push({ issue_id: id, outcome: "skipped", code: "not_found" });
        continue;
      }
      if (patch.archive) {
        this.items = this.items.filter((item) => item.id !== id);
        this.recordActivity(id, "archived", {});
        results.push({
          issue_id: id,
          outcome: "updated",
          issue: { ...existing, archived_at: "2026-11-28T00:00:00Z" },
        });
        continue;
      }

      let saved = existing;
      if (patch.priority !== undefined) {
        saved = await this.update(id, { priority: patch.priority });
      }
      if (patch.label_ids !== undefined) {
        saved = await this.update(id, { label_ids: patch.label_ids });
      }
      if (patch.status !== undefined && patch.status !== saved.status) {
        const column = this.items
          .filter((item) => item.status === patch.status && item.id !== id)
          .sort((left, right) => left.position - right.position);
        const moved = await this.move(id, {
          status: patch.status,
          before_id: null,
          after_id: column[0]?.id ?? null,
        });
        saved = moved.issue;
      }
      results.push({ issue_id: id, outcome: "updated", issue: saved });
    }

    const updated = results.filter((item) => item.outcome === "updated").length;
    const skipped = results.filter((item) => item.outcome === "skipped").length;
    return { updated, unchanged: 0, skipped, results };
  }

  /** Records one backend-style activity row. */
  private recordActivity(
    issueId: string,
    kind: string,
    payload: Record<string, unknown>,
  ): void {
    const index = this.nextActivity++;
    this.activity.push({
      id: `activity-${index}`,
      tenant_id: TENANT,
      issue_id: issueId,
      kind,
      payload,
      created_at: new Date(Date.UTC(2026, 10, 27, 0, 0, index)).toISOString(),
    });
  }

  listComments(issueId: string): { items: Comment[]; total: number } {
    const items = this.comments
      .filter((comment) => comment.issue_id === issueId)
      .sort((left, right) =>
        left.created_at === right.created_at
          ? left.id.localeCompare(right.id)
          : left.created_at.localeCompare(right.created_at),
      );
    return { items, total: items.length };
  }

  async createComment(
    issueId: string,
    input: { body: string; parent_id?: string | null },
  ): Promise<Comment> {
    if (this.commentError) {
      throw this.commentError;
    }
    const index = this.nextComment++;
    const at = new Date(Date.UTC(2026, 10, 28, 0, 0, index)).toISOString();
    const comment = makeComment({
      id: `comment-${index}`,
      issue_id: issueId,
      body: input.body.trim(),
      parent_id: input.parent_id ?? null,
      created_at: at,
      updated_at: at,
    });
    this.comments.push(comment);
    return comment;
  }

  async updateComment(id: string, input: { body: string }): Promise<Comment> {
    if (this.commentError) {
      throw this.commentError;
    }
    const existing = this.comments.find((comment) => comment.id === id);
    if (!existing) {
      throw new Error(`missing comment ${id}`);
    }
    const saved: Comment = {
      ...existing,
      body: input.body.trim(),
      updated_at: "2026-11-28T00:00:59Z",
    };
    this.comments = this.comments.map((comment) =>
      comment.id === id ? saved : comment,
    );
    return saved;
  }

  async deleteComment(id: string): Promise<Comment> {
    if (this.commentError) {
      throw this.commentError;
    }
    const existing = this.comments.find((comment) => comment.id === id);
    if (!existing) {
      throw new Error(`missing comment ${id}`);
    }
    this.comments = this.comments.filter(
      (comment) => comment.id !== id && comment.parent_id !== id,
    );
    return existing;
  }

  listActivity(issueId: string): { items: Activity[]; total: number } {
    const items = this.activity
      .filter((activity) => activity.issue_id === issueId)
      .sort((left, right) =>
        left.created_at === right.created_at
          ? left.id.localeCompare(right.id)
          : left.created_at.localeCompare(right.created_at),
      );
    return { items, total: items.length };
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
  backend.comments = [];
  backend.activity = [];
  backend.createError = undefined;
  backend.archiveError = undefined;
  backend.moveError = undefined;
  backend.commentError = undefined;
}

beforeEach(() => {
  // Filter state comes from the URL and preferences from localStorage, so each
  // test starts from a fresh session.
  window.localStorage.clear();
  window.history.replaceState(null, "", "/");
  seed([]);
  apiMock.resolveApiConfig.mockResolvedValue({
    baseUrl: "http://127.0.0.1:17820",
    token: "secret",
    tenantId: TENANT,
  });
  apiMock.getHealth.mockResolvedValue({ status: "ok" });
  apiMock.getMeta.mockResolvedValue(META);
  apiMock.listIssues.mockImplementation(async (filters?: IssueFilters) =>
    backend.list(filters),
  );
  apiMock.createIssue.mockImplementation(
    (input: { title: string; status?: string; parent_id?: string | null }) =>
      backend.create(input),
  );
  apiMock.listIssueChildren.mockImplementation(async (id: string) => backend.children(id));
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
  apiMock.batchUpdateIssues.mockImplementation(
    (ids: string[], patch: Record<string, unknown>) => backend.batch(ids, patch),
  );
  apiMock.listLabels.mockImplementation(async () => backend.listLabels());
  apiMock.listProjects.mockResolvedValue({ items: [PROJECT], total: 1 });
  apiMock.createLabel.mockImplementation((input: { name: string; color: string }) =>
    backend.createLabel(input),
  );
  apiMock.updateLabel.mockImplementation((id: string, patch: { name?: string; color?: string }) =>
    backend.updateLabel(id, patch),
  );
  apiMock.deleteLabel.mockImplementation((id: string) => backend.deleteLabel(id));
  apiMock.listComments.mockImplementation(async (id: string) => backend.listComments(id));
  apiMock.createComment.mockImplementation(
    (id: string, input: { body: string; parent_id?: string | null }) =>
      backend.createComment(id, input),
  );
  apiMock.updateComment.mockImplementation((id: string, input: { body: string }) =>
    backend.updateComment(id, input),
  );
  apiMock.deleteComment.mockImplementation((id: string) => backend.deleteComment(id));
  apiMock.listIssueActivity.mockImplementation(async (id: string) =>
    backend.listActivity(id),
  );
  apiMock.searchIssues.mockImplementation(async (q: string, options?: { limit?: number }) =>
    backend.search(q, options?.limit),
  );
  apiMock.listRuns.mockResolvedValue({ items: [], total: 0 });
  apiMock.listRunEvents.mockResolvedValue({ items: [], total: 0 });
  apiMock.listAgents.mockResolvedValue({ items: [], total: 0 });
  apiMock.streamEvents.mockImplementation(
    (_onEvent: (event: unknown) => void, signal: AbortSignal) =>
      new Promise<void>((resolve) => {
        signal.addEventListener("abort", () => resolve(), { once: true });
      }),
  );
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
  apiMock.batchUpdateIssues.mockReset();
  apiMock.listIssueChildren.mockReset();
  apiMock.getMeta.mockReset();
  apiMock.getHealth.mockReset();
  apiMock.resolveApiConfig.mockReset();
  apiMock.resetApiConfig.mockReset();
  apiMock.listLabels.mockReset();
  apiMock.createLabel.mockReset();
  apiMock.updateLabel.mockReset();
  apiMock.deleteLabel.mockReset();
  apiMock.listComments.mockReset();
  apiMock.createComment.mockReset();
  apiMock.updateComment.mockReset();
  apiMock.deleteComment.mockReset();
  apiMock.listIssueActivity.mockReset();
  apiMock.listRuns.mockReset();
  apiMock.listRunEvents.mockReset();
  apiMock.triggerRun.mockReset();
  apiMock.cancelRun.mockReset();
  apiMock.listAgents.mockReset();
  apiMock.streamEvents.mockReset();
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
    apiMock.listIssues.mockImplementation(async (filters?: IssueFilters) =>
    backend.list(filters),
  );
    apiMock.getMeta.mockResolvedValue(META);
    await wrapper.find(".banner button").trigger("click");
    await flushPromises();
    await new Promise((resolve) => setTimeout(resolve, 50));
    await flushPromises();

    expect(wrapper.find(".banner").exists()).toBe(false);
  });

  it("disables write actions when the API configuration cannot be loaded", async () => {
    apiMock.resolveApiConfig.mockRejectedValue(
      new Error("无法获取 API 配置：Tauri 中请通过 api_config"),
    );

    const wrapper = mountBoard();
    await flushPromises();

    expect(wrapper.find(".banner").text()).toContain("无法获取本地 API 配置");
    const createButton = wrapper
      .findAll("button")
      .find((button) => button.text() === "新建任务");
    expect(createButton).toBeDefined();
    expect(createButton?.attributes("disabled")).toBeDefined();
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

    expect(apiMock.createIssue).toHaveBeenCalledWith({
      title: "新任务",
      status: "todo",
      project_id: PROJECT.id,
    });
    const after = wrapper.find('section[aria-label="待开始"]');
    expect(after.findAll("article.card")).toHaveLength(1);
    expect(after.text()).toContain("新任务");
    expect(after.find("form.creator").exists()).toBe(false);
  });

  it("inserts a newly created issue at the top of its column", async () => {
    seed([makeIssue({ id: "old", status: "todo", number: 1, title: "旧任务", position: 1024 })]);

    const wrapper = mountBoard();
    await flushPromises();
    const todo = wrapper.find('section[aria-label="待开始"]');
    await todo.find("button.add").trigger("click");
    await todo.find("input[aria-label='新任务标题']").setValue("新任务");
    await todo.find("form.creator").trigger("submit");
    await flushPromises();
    await flushPromises();

    const titles = wrapper
      .find('section[aria-label="待开始"]')
      .findAll("article.card .title")
      .map((title) => title.text());
    expect(titles).toEqual(["新任务", "旧任务"]);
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

  it("expands drag anchors to the full column when a filter hides cards", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, position: 1024, priority: "high" }),
      makeIssue({ id: "hidden", status: "todo", number: 2, position: 2048, priority: "low" }),
      makeIssue({ id: "c", status: "todo", number: 3, position: 3072, priority: "high" }),
      makeIssue({ id: "d", status: "todo", number: 4, position: 4096, priority: "high" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='优先级：high']").setValue(true);
    await flushPromises();

    const todo = () =>
      wrapper
        .find('section[aria-label="待开始"]')
        .findAll("article.card")
        .map((card) => card.attributes("data-issue-id"));
    expect(todo()).toEqual(["a", "c", "d"]);

    // Drop "d" between the visible "a" and "c". "hidden" sits between them in
    // the full column, so the request has to anchor on it instead.
    await drag(wrapper, { issueId: "d", fromLabel: "待开始", toLabel: "待开始", newIndex: 1 });

    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "d",
      expect.objectContaining({
        status: "todo",
        before_id: "hidden",
        after_id: "c",
      }),
    );
    expect(todo()).toEqual(["a", "d", "c"]);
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

  it("drags from anywhere on the card except its controls", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    const sortable = sortableFor(wrapper, "待开始") as unknown as {
      options: { filter: string; handle?: string };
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

    const section = wrapper.find('section[aria-label="待开始"]').element;
    const card = wrapper.find("article.card").element;
    const title = wrapper.find("article.card .title").element;
    const grip = wrapper.find(".drag-handle").element;
    const editButton = wrapper.find('section[aria-label="待开始"] button.edit').element;

    // No handle selector: the card itself, its text, and the grip all drag.
    // SortableJS normalizes an absent handle to `null`.
    expect(handle ?? "").toBe("");
    expect(filtered(card, section)).toBe(false);
    expect(filtered(title, section)).toBe(false);
    expect(filtered(grip, section)).toBe(false);
    // A press on 编辑 stays a click and never starts a drag.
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

  it("approves an in-review issue with the 通过 button", async () => {
    seed([makeIssue({ id: "a", status: "in_review", number: 1, title: "待验收" })]);

    const wrapper = mountBoard();
    await flushPromises();
    await wrapper.find("article.card").trigger("click");
    await flushPromises();
    await flushPromises();
    const panel = wrapper.find("aside.issue-panel");

    await panel.get('[data-test="issue-approve"]').trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ status: "done" }),
    );
    expect(backend.items.find((item) => item.id === "a")?.status).toBe("done");
  });
});

describe("BoardPage search and keyboard navigation", () => {
  /** Types into the search box and waits out the 200ms debounce. */
  async function search(wrapper: ReturnType<typeof mountBoard>, text: string) {
    const input = wrapper.find("input[aria-label='搜索任务']");
    await input.setValue(text);
    await new Promise((resolve) => setTimeout(resolve, 250));
    await flushPromises();
    await flushPromises();
    return input;
  }

  it("focuses the search box with / and debounces the request", async () => {
    seed([makeIssue({ id: "a", status: "todo", title: "login fails" })]);

    const wrapper = mountBoard();
    await flushPromises();

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "/" }));
    await flushPromises();

    const input = wrapper.find("input[aria-label='搜索任务']");
    expect(document.activeElement).toBe(input.element);

    await input.setValue("login");
    expect(apiMock.searchIssues).not.toHaveBeenCalled();

    await new Promise((resolve) => setTimeout(resolve, 250));
    await flushPromises();
    await flushPromises();

    expect(apiMock.searchIssues).toHaveBeenCalledWith(
      "login",
      expect.objectContaining({ limit: 20 }),
    );
    expect(wrapper.findAll("#search-results .result")).toHaveLength(1);
    expect(wrapper.find("#search-results .result-snippet mark").text()).toBe("login");
  });

  it("selects results with the arrow keys and opens the active one", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, title: "login alpha" }),
      makeIssue({ id: "b", status: "backlog", number: 2, title: "login beta" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "/" }));
    const input = await search(wrapper, "login");

    // The first hit is preselected.
    expect(
      wrapper.findAll("#search-results .result")[0].find("button").classes(),
    ).toContain("active");

    await input.trigger("keydown", { key: "ArrowDown" });
    expect(
      wrapper.findAll("#search-results .result")[1].find("button").classes(),
    ).toContain("active");

    await input.trigger("keydown", { key: "Enter" });
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);
    expect(
      (wrapper.find("aside.issue-panel input[aria-label='标题']").element as HTMLInputElement)
        .value,
    ).toBe("login beta");
  });

  it("closes search with Escape and ignores C while it is focused", async () => {
    seed([makeIssue({ id: "a", status: "todo", title: "login fails" })]);

    const wrapper = mountBoard();
    await flushPromises();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "/" }));
    const input = await search(wrapper, "login");
    expect(wrapper.find("#search-results").exists()).toBe(true);

    input.element.dispatchEvent(new KeyboardEvent("keydown", { key: "c", bubbles: true }));
    await flushPromises();
    expect(wrapper.findAll("form.creator")).toHaveLength(0);

    await input.trigger("keydown", { key: "Escape" });
    await flushPromises();

    expect((input.element as HTMLInputElement).value).toBe("");
    expect(wrapper.find("#search-results").exists()).toBe(false);
  });

  it("walks the board with J/K and opens the selected card with Enter", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, title: "任务甲" }),
      makeIssue({ id: "b", status: "done", number: 2, title: "任务乙" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j" }));
    await flushPromises();
    expect(
      wrapper.find("article.card.selected").attributes("data-issue-id"),
    ).toBe("a");

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j" }));
    await flushPromises();
    expect(
      wrapper.find("article.card.selected").attributes("data-issue-id"),
    ).toBe("b");

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "k" }));
    await flushPromises();
    expect(
      wrapper.find("article.card.selected").attributes("data-issue-id"),
    ).toBe("a");

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);
    expect(
      (wrapper.find("aside.issue-panel input[aria-label='标题']").element as HTMLInputElement)
        .value,
    ).toBe("任务甲");
  });

  it("opens a search hit hidden by the active filter and can edit and move it", async () => {
    seed([makeIssue({ id: "a", status: "todo", title: "login hidden" })]);
    // The board filter hides the issue, so the panel cannot read it from the list.
    window.history.replaceState(null, "", "/?status=done");

    const wrapper = mountBoard();
    await flushPromises();
    expect(wrapper.findAll("article.card")).toHaveLength(0);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "/" }));
    await search(wrapper, "login");
    await wrapper.find("#search-results .result button").trigger("click");
    await flushPromises();

    expect(wrapper.find("aside.issue-panel").exists()).toBe(true);

    // Editing flushes on a status change, which also exercises the move path
    // for an issue the cached list does not contain.
    await wrapper.find("aside.issue-panel input[aria-label='标题']").setValue("login renamed");
    await wrapper.find("aside.issue-panel select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();

    expect(apiMock.updateIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ title: "login renamed" }),
    );
    expect(apiMock.moveIssue).toHaveBeenCalledWith(
      "a",
      expect.objectContaining({ status: "done", before_id: null, after_id: null }),
    );
  });
});

describe("BoardPage filters and views", () => {
  /** Titles of the cards currently rendered, in board order. */
  function cardTitles(wrapper: ReturnType<typeof mountBoard>): string[] {
    return wrapper.findAll("article.card .title").map((title) => title.text());
  }

  function buttonWithText(wrapper: ReturnType<typeof mountBoard>, text: string) {
    const button = wrapper.findAll("button").find((candidate) => candidate.text() === text);
    if (!button) {
      throw new Error(`no button labelled ${text}`);
    }
    return button;
  }

  /** Filters passed to the most recent list request. */
  function lastListFilters(): IssueFilters {
    const calls = apiMock.listIssues.mock.calls;
    return calls[calls.length - 1]?.[0] as IssueFilters;
  }

  function searchParams(): URLSearchParams {
    return new URLSearchParams(window.location.search);
  }

  it("combines status and priority filters with AND", async () => {
    seed([
      makeIssue({ id: "login", status: "todo", number: 1, title: "Login", priority: "high" }),
      makeIssue({
        id: "polish",
        status: "todo",
        number: 2,
        title: "Login polish",
        priority: "low",
      }),
      makeIssue({ id: "docs", status: "done", number: 3, title: "Docs", priority: "high" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='状态：待开始']").setValue(true);
    await flushPromises();

    expect(lastListFilters()).toEqual({ status: ["todo"] });
    expect(cardTitles(wrapper)).toEqual(["Login", "Login polish"]);

    await wrapper.find("input[aria-label='优先级：high']").setValue(true);
    await flushPromises();

    expect(lastListFilters()).toEqual({ status: ["todo"], priority: ["high"] });
    expect(cardTitles(wrapper)).toEqual(["Login"]);
    expect(wrapper.find("footer").text()).toContain("1 个任务");
  });

  it("restores the filter from the URL on startup", async () => {
    window.history.replaceState(null, "", "/?status=todo&priority=high&q=login");
    seed([
      makeIssue({ id: "login", status: "todo", number: 1, title: "Login", priority: "high" }),
      makeIssue({ id: "docs", status: "done", number: 2, title: "Docs", priority: "high" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    expect(apiMock.listIssues).toHaveBeenCalledWith(
      { status: ["todo"], priority: ["high"], q: "login" },
      expect.anything(),
    );
    expect(cardTitles(wrapper)).toEqual(["Login"]);
    expect(
      (wrapper.find("input[aria-label='状态：待开始']").element as HTMLInputElement).checked,
    ).toBe(true);
    expect((wrapper.find("input[aria-label='关键词']").element as HTMLInputElement).value).toBe(
      "login",
    );
  });

  it("writes filter changes to the URL and clears them", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1 }),
      makeIssue({ id: "b", status: "done", number: 2 }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='状态：待开始']").setValue(true);
    await flushPromises();
    expect(searchParams().get("status")).toBe("todo");

    await wrapper.find("input[aria-label='关键词']").setValue("Issue");
    await flushPromises();
    expect(searchParams().get("status")).toBe("todo");
    expect(searchParams().get("q")).toBe("Issue");

    await buttonWithText(wrapper, "清除筛选").trigger("click");
    await flushPromises();

    expect(window.location.search).toBe("");
    expect(cardTitles(wrapper)).toHaveLength(2);
  });

  it("shows the no-match notice instead of the empty-board guidance", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "Login" })]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='关键词']").setValue("不存在的任务");
    await flushPromises();

    expect(wrapper.find(".no-matches").exists()).toBe(true);
    expect(wrapper.find(".no-matches").text()).toContain("无匹配任务");
    expect(wrapper.find(".empty-board").exists()).toBe(false);

    await wrapper.find(".no-matches button").trigger("click");
    await flushPromises();

    expect(wrapper.find(".no-matches").exists()).toBe(false);
    expect(cardTitles(wrapper)).toEqual(["Login"]);
  });

  it("filters by label across the embedded label reference", async () => {
    const bug = makeLabel("label-1", "bug");
    const feature = makeLabel("label-2", "feature", "#3b82f6");
    seed(
      [
        makeIssue({
          id: "a",
          status: "todo",
          number: 1,
          title: "Bug",
          labels: [{ id: bug.id, name: bug.name, color: bug.color }],
        }),
        makeIssue({
          id: "b",
          status: "todo",
          number: 2,
          title: "Feature",
          labels: [{ id: feature.id, name: feature.name, color: feature.color }],
        }),
      ],
      [bug, feature],
    );

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='标签：bug']").setValue(true);
    await flushPromises();

    expect(lastListFilters()).toEqual({ label_id: ["label-1"] });
    expect(cardTitles(wrapper)).toEqual(["Bug"]);
  });

  it("saves a view locally and restores it after a restart", async () => {
    seed([
      makeIssue({ id: "login", status: "todo", number: 1, title: "Login", priority: "high" }),
      makeIssue({ id: "docs", status: "done", number: 2, title: "Docs", priority: "high" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='状态：待开始']").setValue(true);
    await flushPromises();

    await buttonWithText(wrapper, "保存视图").trigger("click");
    await wrapper.find("input[aria-label='视图名称']").setValue("我的进行中");
    await wrapper.find("form.save-form").trigger("submit");
    await flushPromises();

    const stored = JSON.parse(localStorage.getItem("lighthouse-task-board.views") ?? "[]") as unknown[];
    expect(stored).toEqual([
      {
        name: "我的进行中",
        layout: "board",
        filter: { status: ["todo"], priority: [], label_id: [], project_id: [], q: "" },
        display: { grouping: "status", showEmpty: true, hiddenColumns: [] },
      },
    ]);

    // A restart loses the URL but not the saved view.
    wrapper.unmount();
    window.history.replaceState(null, "", "/");
    const restarted = mountBoard();
    await flushPromises();

    expect(lastListFilters()).toEqual({});
    expect(cardTitles(restarted)).toHaveLength(2);

    await restarted.find("select[aria-label='视图']").setValue("我的进行中");
    await flushPromises();

    expect(lastListFilters()).toEqual({ status: ["todo"] });
    expect(cardTitles(restarted)).toEqual(["Login"]);
    expect(searchParams().get("status")).toBe("todo");
  });

  it("applies a saved view's hidden columns", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.find("input[aria-label='显示列：进行中']").setValue(false);
    await flushPromises();
    expect(wrapper.find('section[aria-label="进行中"]').exists()).toBe(false);

    await buttonWithText(wrapper, "保存视图").trigger("click");
    await wrapper.find("input[aria-label='视图名称']").setValue("只看三列");
    await wrapper.find("form.save-form").trigger("submit");
    await flushPromises();

    // Reveal the column, then let the view hide it again.
    await wrapper.find("input[aria-label='显示列：进行中']").setValue(true);
    await flushPromises();
    expect(wrapper.find('section[aria-label="进行中"]').exists()).toBe(true);

    await wrapper.find("select[aria-label='视图']").setValue("只看三列");
    await flushPromises();

    expect(wrapper.find('section[aria-label="进行中"]').exists()).toBe(false);
    expect(JSON.parse(localStorage.getItem("lighthouse-task-board.hiddenColumns") ?? "[]")).toEqual([
      "in_progress",
    ]);
  });

  it("deletes a saved view but never a built-in one", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    await buttonWithText(wrapper, "保存视图").trigger("click");
    await wrapper.find("input[aria-label='视图名称']").setValue("临时视图");
    await wrapper.find("form.save-form").trigger("submit");
    await flushPromises();

    await buttonWithText(wrapper, "删除视图").trigger("click");
    await flushPromises();

    expect(JSON.parse(localStorage.getItem("lighthouse-task-board.views") ?? "[]")).toEqual([]);
    expect(wrapper.find("select[aria-label='视图'] option[value='临时视图']").exists()).toBe(
      false,
    );

    // Built-in names are reserved and cannot be overwritten.
    await buttonWithText(wrapper, "保存视图").trigger("click");
    await wrapper.find("input[aria-label='视图名称']").setValue("全部");
    await wrapper.find("form.save-form").trigger("submit");
    await flushPromises();

    expect(wrapper.find(".save-error").text()).toContain("内置视图");
    expect(JSON.parse(localStorage.getItem("lighthouse-task-board.views") ?? "[]")).toEqual([]);
  });

  it("hides a column, persists it, and keeps three visible", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1 })]);

    const wrapper = mountBoard();
    await flushPromises();

    const inProgress = wrapper.find("input[aria-label='显示列：进行中']");
    expect((inProgress.element as HTMLInputElement).checked).toBe(true);

    await inProgress.setValue(false);
    await flushPromises();

    expect(wrapper.find('section[aria-label="进行中"]').exists()).toBe(false);
    expect(JSON.parse(localStorage.getItem("lighthouse-task-board.hiddenColumns") ?? "[]")).toEqual([
      "in_progress",
    ]);

    // Only three columns remain visible, so no other column can be hidden.
    expect(
      (wrapper.find("input[aria-label='显示列：待办池']").element as HTMLInputElement).disabled,
    ).toBe(true);
    expect(
      (wrapper.find("input[aria-label='显示列：进行中']").element as HTMLInputElement).checked,
    ).toBe(false);

    // A reload restores the hidden set.
    wrapper.unmount();
    const reloaded = mountBoard();
    await flushPromises();

    expect(reloaded.find('section[aria-label="进行中"]').exists()).toBe(false);
    expect(reloaded.findAll("section.column")).toHaveLength(3);
  });
});

describe("BoardPage subtasks", () => {
  /** Opens the panel of a named card and settles its subtask query. */
  async function openIssuePanel(wrapper: ReturnType<typeof mountBoard>, issueId: string) {
    const card = wrapper
      .findAll("article.card")
      .find((candidate) => candidate.attributes("data-issue-id") === issueId);
    if (!card) {
      throw new Error(`no card for issue ${issueId}`);
    }
    await card.trigger("click");
    await flushPromises();
    await flushPromises();
    return wrapper.find("aside.issue-panel");
  }

  function buttonWithText(container: DOMWrapper<Element>, text: string) {
    const button = container.findAll("button").find((candidate) => candidate.text() === text);
    if (!button) {
      throw new Error(`no button labelled ${text}`);
    }
    return button;
  }

  it("shows direct subtasks and their completion", async () => {
    const parent = makeIssue({
      id: "a",
      status: "todo",
      number: 1,
      title: "父任务",
      subtask_progress: { total: 2, completed: 1 },
    });
    const childOne = makeIssue({
      id: "c1",
      status: "done",
      number: 2,
      title: "子任务一",
      parent_id: "a",
    });
    const childTwo = makeIssue({
      id: "c2",
      status: "todo",
      number: 3,
      title: "子任务二",
      position: 2048,
      parent_id: "a",
    });
    seed([parent, childOne, childTwo]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    expect(panel.find("[data-testid='subtask-progress']").text()).toBe("1/2");
    const rows = panel.findAll(".subtask-row").map((row) => row.text());
    expect(rows).toHaveLength(2);
    expect(rows[0]).toContain("子任务一");
    expect(rows[0]).toContain("已完成");
    expect(rows[1]).toContain("子任务二");
    expect(rows[1]).toContain("待开始");
  });

  it("adds a subtask from the panel", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "父任务" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    expect(panel.find(".subtask-note").text()).toBe("暂无子任务");

    await panel.find("input[aria-label='子任务标题']").setValue("新子任务");
    await buttonWithText(panel, "添加").trigger("click");
    await flushPromises();
    await flushPromises();
    await flushPromises();

    expect(apiMock.createIssue).toHaveBeenCalledWith({
      title: "新子任务",
      parent_id: "a",
    });
    expect(panel.find(".subtask-row").text()).toContain("新子任务");
    expect(
      (panel.find("input[aria-label='子任务标题']").element as HTMLInputElement).value,
    ).toBe("");
  });

  it("refreshes the parent's completion after a subtask moves", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, title: "父任务" }),
      makeIssue({ id: "b", status: "backlog", number: 2, title: "子任务", parent_id: "a" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();
    let panel = await openIssuePanel(wrapper, "a");
    expect(panel.find("[data-testid='subtask-progress']").text()).toBe("0/1");

    await buttonWithText(panel, "关闭").trigger("click");
    await flushPromises();

    panel = await openIssuePanel(wrapper, "b");
    await panel.find("select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();
    await flushPromises();

    await buttonWithText(panel, "关闭").trigger("click");
    await flushPromises();
    panel = await openIssuePanel(wrapper, "a");
    expect(panel.find("[data-testid='subtask-progress']").text()).toBe("1/1");
  });

  it("shows the parent reference and flags an archived parent", async () => {
    seed([
      makeIssue({
        id: "a",
        status: "todo",
        number: 2,
        title: "子任务",
        parent_id: "p",
        parent: {
          id: "p",
          number: 9,
          title: "已归档父任务",
          archived_at: "2026-11-20T00:00:00Z",
        },
      }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    expect(panel.find(".parent-row").text()).toContain("#9 已归档父任务");
    expect(panel.find(".parent-row").text()).toContain("父任务已归档");
  });

  it("keeps the typed title and reports a failed subtask create", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "父任务" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    backend.createError = new ApiError({
      status: 422,
      code: "validation_failed",
      message: "标题重复",
    });

    await panel.find("input[aria-label='子任务标题']").setValue("重复子任务");
    await buttonWithText(panel, "添加").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(panel.find(".subtask-note.error").text()).toContain("新增子任务失败：标题重复");
    expect(
      (panel.find("input[aria-label='子任务标题']").element as HTMLInputElement).value,
    ).toBe("重复子任务");
  });
});

describe("BoardPage comments and activity", () => {
  /** Opens the panel of a named card and settles its timeline queries. */
  async function openIssuePanel(wrapper: ReturnType<typeof mountBoard>, issueId: string) {
    const card = wrapper
      .findAll("article.card")
      .find((candidate) => candidate.attributes("data-issue-id") === issueId);
    if (!card) {
      throw new Error(`no card for issue ${issueId}`);
    }
    await card.trigger("click");
    await flushPromises();
    await flushPromises();
    return wrapper.find("aside.issue-panel");
  }

  function buttonWithText(container: DOMWrapper<Element>, text: string) {
    const button = container.findAll("button").find((candidate) => candidate.text() === text);
    if (!button) {
      throw new Error(`no button labelled ${text}`);
    }
    return button;
  }

  function seedTimeline(): void {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "任务" })]);
    backend.comments = [
      makeComment({
        id: "c1",
        issue_id: "a",
        body: "根评论",
        created_at: "2026-11-28T00:00:01Z",
        updated_at: "2026-11-28T00:00:01Z",
      }),
      makeComment({
        id: "c2",
        issue_id: "a",
        body: "回复内容",
        parent_id: "c1",
        created_at: "2026-11-28T00:00:02Z",
        updated_at: "2026-11-28T00:00:02Z",
      }),
    ];
    backend.activity = [
      makeActivity({
        id: "act1",
        issue_id: "a",
        kind: "created",
        created_at: "2026-11-27T00:00:01Z",
      }),
      makeActivity({
        id: "act2",
        issue_id: "a",
        kind: "moved",
        payload: { from: "backlog", to: "todo" },
        created_at: "2026-11-27T00:00:02Z",
      }),
    ];
  }

  it("shows comments and activity in one timeline", async () => {
    seedTimeline();

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    const activityTexts = panel.findAll(".timeline-activity").map((row) => row.text());
    expect(activityTexts).toHaveLength(2);
    expect(activityTexts[0]).toContain("创建了任务");
    expect(activityTexts[1]).toContain("状态从「待办池」改为「待开始」");

    expect(panel.find(".comment-body").text()).toContain("根评论");
    expect(panel.find(".reply-list").text()).toContain("回复内容");
    expect(panel.find(".timeline-count").text()).toContain("2 条评论");
  });

  it("adds a comment from the panel", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "任务" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    const composer = panel.find("textarea[aria-label='新增评论']");
    await composer.setValue("新评论");
    await buttonWithText(panel, "发表评论").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.createComment).toHaveBeenCalledWith("a", {
      body: "新评论",
      parent_id: null,
    });
    expect(panel.find(".comment-body").text()).toContain("新评论");
    expect((composer.element as HTMLTextAreaElement).value).toBe("");
  });

  it("replies under a comment but does not offer a reply on replies", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "任务" })]);
    backend.comments = [
      makeComment({ id: "c1", issue_id: "a", body: "根评论" }),
    ];

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    await buttonWithText(panel, "回复").trigger("click");
    const replyBox = panel.find("textarea[aria-label='回复评论']");
    await replyBox.setValue("同意");
    await buttonWithText(panel, "发表回复").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.createComment).toHaveBeenCalledWith("a", {
      body: "同意",
      parent_id: "c1",
    });
    expect(panel.find(".reply-list").text()).toContain("同意");

    const replyCard = panel.find(".reply-list .comment");
    const replyButtons = replyCard.findAll("button").map((button) => button.text());
    expect(replyButtons).not.toContain("回复");
  });

  it("edits and deletes a comment", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "任务" })]);
    backend.comments = [
      makeComment({ id: "c1", issue_id: "a", body: "旧评论" }),
    ];

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    await buttonWithText(panel, "编辑").trigger("click");
    await panel.find("textarea[aria-label='编辑评论']").setValue("改过的评论");
    await buttonWithText(panel, "保存").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.updateComment).toHaveBeenCalledWith("c1", {
      body: "改过的评论",
    });
    expect(panel.find(".comment-body").text()).toContain("改过的评论");

    await buttonWithText(panel, "删除").trigger("click");
    await buttonWithText(panel, "确认删除").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.deleteComment).toHaveBeenCalledWith("c1");
    expect(panel.find(".comment-body").exists()).toBe(false);
  });

  it("collapses and expands replies", async () => {
    seedTimeline();

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    expect(panel.find(".reply-list").exists()).toBe(true);

    const toggle = panel.find(".reply-toggle");
    expect(toggle.text()).toContain("收起回复");
    await toggle.trigger("click");
    await nextTick();

    expect(panel.find(".reply-list").exists()).toBe(false);
    expect(panel.find(".reply-toggle").text()).toContain("展开回复");

    await panel.find(".reply-toggle").trigger("click");
    await nextTick();
    expect(panel.find(".reply-list").exists()).toBe(true);
  });

  it("adds a status change to the timeline", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "任务" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    await panel.find("select[aria-label='状态']").setValue("done");
    await flushPromises();
    await flushPromises();
    await flushPromises();

    expect(panel.find(".timeline-activity").text()).toContain(
      "状态从「待开始」改为「已完成」",
    );
  });

  it("keeps the typed comment and reports a failed create", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "任务" })]);

    const wrapper = mountBoard();
    await flushPromises();
    const panel = await openIssuePanel(wrapper, "a");

    backend.commentError = new ApiError({
      status: 422,
      code: "validation_failed",
      message: "评论太长",
      fields: { body: "too_long" },
    });

    const composer = panel.find("textarea[aria-label='新增评论']");
    await composer.setValue("保留的评论");
    await buttonWithText(panel, "发表评论").trigger("click");
    await flushPromises();
    await flushPromises();

    expect(panel.find(".timeline-note.error").text()).toContain(
      "发表评论失败：评论太长",
    );
    expect((composer.element as HTMLTextAreaElement).value).toBe("保留的评论");
  });

  it("switches to the table and applies a batch priority change", async () => {
    seed([
      makeIssue({ id: "a", status: "todo", number: 1, title: "A" }),
      makeIssue({ id: "b", status: "todo", number: 2, title: "B" }),
    ]);

    const wrapper = mountBoard();
    await flushPromises();

    const tableButton = wrapper
      .findAll(".layout-toggle button")
      .find((button) => button.text() === "表格");
    await tableButton?.trigger("click");
    await flushPromises();

    expect(wrapper.find(".table-view").exists()).toBe(true);
    const rows = wrapper.findAll(".issue-row");
    expect(rows).toHaveLength(2);

    await rows[0].find("input[type=checkbox]").trigger("click");
    expect(wrapper.text()).toContain("已选 1 项");

    await wrapper.findAll(".batch-select")[1].setValue("high");
    await flushPromises();
    await flushPromises();

    expect(apiMock.batchUpdateIssues).toHaveBeenCalledWith(["a"], {
      priority: "high",
    });
    expect(backend.items.find((item) => item.id === "a")?.priority).toBe("high");
    expect(wrapper.find(".batch-notice").text()).toContain("已更新 1 项");
    // A successful row leaves the selection, so the batch bar closes.
    expect(wrapper.find(".batch-bar").exists()).toBe(false);
  });

  it("shows a run badge on a card while the agent is working", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "A" })]);
    apiMock.listAgents.mockResolvedValue({ items: [makeAgent()], total: 1 });
    apiMock.listRuns.mockResolvedValue({
      items: [makeRun({ id: "run-1", issue_id: "a" })],
      total: 1,
    });

    const wrapper = mountBoard();
    await flushPromises();

    expect(wrapper.text()).toContain("运行中");
    expect(wrapper.find('[data-test="run-open"]').exists()).toBe(false);
  });

  it("starts a run from a card after confirming the agent", async () => {
    seed([makeIssue({ id: "a", status: "todo", number: 1, title: "A" })]);
    let active: Run[] = [];
    const queued = makeRun({
      id: "run-1",
      issue_id: "a",
      status: "queued",
      queue_position: 2,
    });
    apiMock.listAgents.mockResolvedValue({ items: [makeAgent()], total: 1 });
    apiMock.listRuns.mockImplementation(async () => ({
      items: active,
      total: active.length,
    }));
    apiMock.triggerRun.mockImplementation(async () => {
      active = [queued];
      return queued;
    });

    const wrapper = mountBoard();
    await flushPromises();

    await wrapper.get('[data-test="run-open"]').trigger("click");
    expect(wrapper.find('[data-test="run-dialog"]').exists()).toBe(true);
    await wrapper.get('[data-test="run-confirm"]').trigger("click");
    await flushPromises();
    await flushPromises();

    expect(apiMock.triggerRun).toHaveBeenCalledWith("a", "agent-1");
    expect(wrapper.text()).toContain("排队中 · 第 2 位");
  });
});
