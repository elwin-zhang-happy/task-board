//! Runtime schemas for backend payloads.
//!
//! Every response is validated with `safeParse` in the API client. A mismatch
//! is logged and degraded instead of failing the whole page, because the local
//! backend and this client ship together and a stale build should still render.

import { z } from "zod";

/** Tenant identity returned by `/api/meta`. */
export const tenantInfoSchema = z.object({
  id: z.string(),
  name: z.string(),
});

/** One fixed workflow status. */
export const statusDefinitionSchema = z.object({
  key: z.string(),
  name: z.string(),
  color: z.string(),
  category: z.string(),
  position: z.number(),
  is_system: z.boolean(),
});

/** Response body of `GET /api/meta`. */
export const metaResponseSchema = z.object({
  tenant: tenantInfoSchema,
  statuses: z.array(statusDefinitionSchema),
  priorities: z.array(z.string()),
});

/** Label summary embedded in an issue. */
export const labelRefSchema = z.object({
  id: z.string(),
  name: z.string(),
  color: z.string(),
});

/** Parent summary embedded in a nested issue. */
export const parentRefSchema = z.object({
  id: z.string(),
  number: z.number(),
  title: z.string(),
  archived_at: z.string().nullable(),
});

/** Project summary embedded in an issue. */
export const projectRefSchema = z.object({
  id: z.string(),
  name: z.string(),
  color: z.string(),
});

/** Completion of an issue's direct subtasks. */
export const subtaskProgressSchema = z.object({
  total: z.number(),
  completed: z.number(),
});

/** Full label returned by `/api/labels`. */
export const labelSchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  name: z.string(),
  color: z.string(),
  created_at: z.string(),
});

/** Label list response. */
export const labelListSchema = z.object({
  items: z.array(labelSchema),
  total: z.number(),
});

/** Full project returned by `/api/projects`. */
export const projectSchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  name: z.string(),
  color: z.string(),
  is_default: z.boolean(),
  created_at: z.string(),
});

/** Project list response. */
export const projectListSchema = z.object({
  items: z.array(projectSchema),
  total: z.number(),
});

/** Full issue representation returned by the API. */
export const issueSchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  number: z.number(),
  title: z.string(),
  description: z.string(),
  status: z.string(),
  priority: z.string(),
  due_date: z.string().nullable(),
  position: z.number(),
  // The subtask fields default so a response from an older backend still
  // renders as a flat issue instead of blanking the panel.
  parent_id: z.string().nullable().default(null),
  parent: parentRefSchema.nullable().default(null),
  project_id: z.string(),
  project: projectRefSchema,
  subtask_progress: subtaskProgressSchema.default({ total: 0, completed: 0 }),
  revision: z.number(),
  labels: z.array(labelRefSchema),
  archived_at: z.string().nullable(),
  created_at: z.string(),
  updated_at: z.string(),
});

/** Paged issue list response. */
export const issueListSchema = z.object({
  items: z.array(issueSchema),
  total: z.number(),
});

/** One sibling whose stored position changed during a column rebalance. */
export const siblingUpdateSchema = z.object({
  id: z.string(),
  position: z.number(),
});

/** Response body of `POST /api/issues/{id}/move`. */
export const moveResultSchema = z.object({
  issue: issueSchema,
  sibling_updates: z.array(siblingUpdateSchema),
});

/** One comment on an issue, including one-level replies. */
export const commentSchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  issue_id: z.string(),
  parent_id: z.string().nullable(),
  author_type: z.string(),
  author_name: z.string().nullable(),
  body: z.string(),
  created_at: z.string(),
  updated_at: z.string(),
});

/** Comment list response. */
export const commentListSchema = z.object({
  items: z.array(commentSchema),
  total: z.number(),
});

/** One changed field inside an `updated` activity payload. */
export const activityChangeSchema = z.object({
  field: z.string(),
  from: z.unknown().optional(),
  to: z.unknown().optional(),
});

/** One activity entry recorded by the backend. */
export const activitySchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  issue_id: z.string(),
  kind: z.string(),
  payload: z.record(z.string(), z.unknown()).default({}),
  created_at: z.string(),
});

/** Activity list response. */
export const activityListSchema = z.object({
  items: z.array(activitySchema),
  total: z.number(),
});

/** One full-text search result: the issue plus its highlighted excerpt. */
export const searchHitSchema = z.object({
  issue: issueSchema,
  snippet: z.string(),
});

/** Response body of `GET /api/search`. */
export const searchResponseSchema = z.object({
  items: z.array(searchHitSchema),
});

/** One issue's outcome inside a batch response. */
export const batchItemResultSchema = z.object({
  issue_id: z.string(),
  outcome: z.string(),
  code: z.string().optional(),
  issue: issueSchema.optional(),
});

/** Response body of `POST /api/issues/batch`. */
export const batchResultSchema = z.object({
  updated: z.number(),
  unchanged: z.number().default(0),
  skipped: z.number().default(0),
  results: z.array(batchItemResultSchema),
});

/** Agent configuration returned by `/api/agents`. */
export const agentSchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  name: z.string(),
  runtime: z.string(),
  model: z.string().nullable(),
  repo_path: z.string(),
  permission_mode: z.string(),
  max_turns: z.number().nullable(),
  timeout_secs: z.number(),
  concurrency: z.number(),
  max_budget_usd: z.number().nullable(),
  cli_path: z.string().nullable(),
  cli_available: z.boolean().optional(),
  enabled: z.boolean(),
  created_at: z.string(),
  updated_at: z.string(),
});

/** Agent list response. */
export const agentListSchema = z.object({
  items: z.array(agentSchema),
  total: z.number(),
});

/** Result of probing the local CLI. */
export const probeResultSchema = z.object({
  installed: z.boolean(),
  path: z.string().nullable().default(null),
  version: z.string().nullable().default(null),
  error: z.string().nullable().default(null),
});

/** Result of the user-triggered minimal CLI call. */
export const testResultSchema = z.object({
  ok: z.boolean(),
  output: z.string().nullable().default(null),
  cost_usd: z.number().nullable().default(null),
  duration_ms: z.number().nullable().default(null),
  error: z.string().nullable().default(null),
});

/** One agent run of an issue. */
export const runSchema = z.object({
  id: z.string(),
  tenant_id: z.string(),
  issue_id: z.string(),
  parent_run_id: z.string().nullable(),
  agent_id: z.string(),
  status: z.string(),
  queue_position: z.number().nullable().optional(),
  prompt: z.string(),
  previous_status: z.string().nullable(),
  issue_revision: z.number(),
  session_id: z.string().nullable(),
  worktree_path: z.string().nullable(),
  branch: z.string().nullable(),
  exit_code: z.number().nullable(),
  error_code: z.string().nullable(),
  error_message: z.string().nullable(),
  cost_usd: z.number().nullable(),
  cancel_requested_at: z.string().nullable(),
  started_at: z.string().nullable(),
  ended_at: z.string().nullable(),
  created_at: z.string(),
  updated_at: z.string(),
});

/** Run list response. */
export const runListSchema = z.object({
  items: z.array(runSchema),
  total: z.number(),
});

/** One persisted run event used by the replay endpoint. */
export const runEventSchema = z.object({
  run_id: z.string(),
  seq: z.number(),
  kind: z.string(),
  payload: z.unknown(),
  created_at: z.string(),
});

/** Run event replay response. */
export const runEventListSchema = z.object({
  items: z.array(runEventSchema),
  total: z.number(),
});

/** Local sync configuration; the key itself is never returned. */
export const syncSettingsSchema = z.object({
  enabled: z.boolean(),
  server_url: z.string(),
  device_name: z.string(),
  key_prefix: z.string().nullable(),
  device_id: z.string().nullable(),
  configured: z.boolean(),
});

/** Sync runtime status returned by `GET /api/sync/status`. */
export const syncStatusSchema = z.object({
  state: z.string(),
  enabled: z.boolean(),
  lease_owner: z.boolean(),
  sse_connected: z.boolean().default(false),
  device_id: z.string().nullable(),
  pending_outbox: z.number(),
  pending_dirty: z.number(),
  conflicts: z.number(),
  cursor: z.number(),
  number_balance: z.number(),
  last_capture_at: z.string().nullable(),
  last_sync_at: z.string().nullable().default(null),
  last_error: z.string().nullable(),
});

/** One locally recorded conflict. */
export const syncConflictSchema = z.object({
  id: z.string(),
  entity_type: z.string(),
  entity_id: z.string(),
  field: z.string().nullable(),
  local_value: z.string().nullable(),
  remote_value: z.string().nullable(),
  winner: z.string(),
  remote_device: z.string().nullable(),
  detected_at: z.string(),
});

/** Conflict list response. */
export const syncConflictListSchema = z.object({
  items: z.array(syncConflictSchema),
  total: z.number(),
});

/** Result of a capture-only sync run or a network endpoint placeholder. */
export const syncRunResultSchema = z.object({
  status: z.string(),
  captured: z.number(),
  pushed: z.number().default(0),
  pulled: z.number().default(0),
  applied: z.number().default(0),
  message: z.string().nullable(),
});

/** Result of dismissing one conflict. */
export const dismissSyncConflictSchema = z.object({
  dismissed: z.boolean(),
});

/** Inferred response types used across the client. */
export type TenantInfo = z.infer<typeof tenantInfoSchema>;
export type StatusDefinition = z.infer<typeof statusDefinitionSchema>;
export type MetaResponse = z.infer<typeof metaResponseSchema>;
export type LabelRef = z.infer<typeof labelRefSchema>;
export type ParentRef = z.infer<typeof parentRefSchema>;
export type SubtaskProgress = z.infer<typeof subtaskProgressSchema>;
export type Label = z.infer<typeof labelSchema>;
export type LabelList = z.infer<typeof labelListSchema>;
export type ProjectRef = z.infer<typeof projectRefSchema>;
export type Project = z.infer<typeof projectSchema>;
export type ProjectList = z.infer<typeof projectListSchema>;
export type Issue = z.infer<typeof issueSchema>;
export type IssueList = z.infer<typeof issueListSchema>;
export type SiblingUpdate = z.infer<typeof siblingUpdateSchema>;
export type MoveResult = z.infer<typeof moveResultSchema>;
export type Comment = z.infer<typeof commentSchema>;
export type CommentList = z.infer<typeof commentListSchema>;
export type ActivityChange = z.infer<typeof activityChangeSchema>;
export type Activity = z.infer<typeof activitySchema>;
export type ActivityList = z.infer<typeof activityListSchema>;
export type SearchHit = z.infer<typeof searchHitSchema>;
export type SearchResponse = z.infer<typeof searchResponseSchema>;
export type BatchItemResult = z.infer<typeof batchItemResultSchema>;
export type BatchResult = z.infer<typeof batchResultSchema>;
export type Agent = z.infer<typeof agentSchema>;
export type AgentList = z.infer<typeof agentListSchema>;
export type ProbeResult = z.infer<typeof probeResultSchema>;
export type TestResult = z.infer<typeof testResultSchema>;
export type Run = z.infer<typeof runSchema>;
export type RunList = z.infer<typeof runListSchema>;
export type RunEvent = z.infer<typeof runEventSchema>;
export type RunEventList = z.infer<typeof runEventListSchema>;
export type SyncSettings = z.infer<typeof syncSettingsSchema>;
export type SyncStatus = z.infer<typeof syncStatusSchema>;
export type SyncConflict = z.infer<typeof syncConflictSchema>;
export type SyncConflictList = z.infer<typeof syncConflictListSchema>;
export type SyncRunResult = z.infer<typeof syncRunResultSchema>;
