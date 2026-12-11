import type { IssueFilters } from "./issues";

/**
 * Query keys for Vue Query.
 *
 * Every key that names tenant data includes the tenant id, so a future tenant
 * switch or a second window cannot read another tenant's cache.
 */
export const keys = {
  meta: (tenantId: string) => ["meta", tenantId] as const,
  issues: (tenantId: string, filters: IssueFilters) =>
    ["issues", tenantId, filters] as const,
  issue: (tenantId: string, id: string) => ["issue", tenantId, id] as const,
  issueChildren: (tenantId: string, id: string) =>
    ["issue-children", tenantId, id] as const,
  issueComments: (tenantId: string, id: string) =>
    ["issue-comments", tenantId, id] as const,
  issueActivity: (tenantId: string, id: string) =>
    ["issue-activity", tenantId, id] as const,
  labels: (tenantId: string) => ["labels", tenantId] as const,
  projects: (tenantId: string) => ["projects", tenantId] as const,
  agents: (tenantId: string) => ["agents", tenantId] as const,
  activeRuns: (tenantId: string) => ["runs", tenantId, "active"] as const,
  issueRuns: (tenantId: string, issueId: string) =>
    ["runs", tenantId, "issue", issueId] as const,
  search: (tenantId: string, q: string, limit: number) =>
    ["search", tenantId, q, limit] as const,
  syncSettings: (tenantId: string) => ["sync-settings", tenantId] as const,
  syncStatus: (tenantId: string) => ["sync-status", tenantId] as const,
  syncConflicts: (tenantId: string) => ["sync-conflicts", tenantId] as const,
};
