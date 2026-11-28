// Agent configuration, CLI probe, and connection test endpoints.

import { apiFetch } from "./client";
import {
  agentListSchema,
  agentSchema,
  probeResultSchema,
  testResultSchema,
  type Agent,
  type AgentList,
  type ProbeResult,
  type TestResult,
} from "./schemas";

/** Body accepted by `POST /api/agents`. */
export interface CreateAgentInput {
  name: string;
  runtime?: string;
  model?: string | null;
  repo_path: string;
  permission_mode?: string;
  max_turns?: number | null;
  timeout_secs?: number;
  concurrency?: number;
  max_budget_usd?: number | null;
  cli_path?: string | null;
  enabled?: boolean;
}

/** Body accepted by `PATCH /api/agents/{id}`; absent fields stay unchanged. */
export type UpdateAgentInput = Partial<CreateAgentInput>;

/** Lists the current tenant's agents, ordered by name. */
export function listAgents(options: { signal?: AbortSignal } = {}): Promise<AgentList> {
  return apiFetch("/api/agents", {
    schema: agentListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Agent[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}

/** Creates an agent; the backend validates the repository and CLI paths. */
export function createAgent(input: CreateAgentInput): Promise<Agent> {
  return apiFetch("/api/agents", {
    method: "POST",
    body: input,
    schema: agentSchema,
  });
}

/** Updates an agent. */
export function updateAgent(id: string, input: UpdateAgentInput): Promise<Agent> {
  return apiFetch(`/api/agents/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: input,
    schema: agentSchema,
  });
}

/** Deletes an agent; the backend returns 409 while runs are active. */
export function deleteAgent(id: string): Promise<Agent> {
  return apiFetch(`/api/agents/${encodeURIComponent(id)}`, {
    method: "DELETE",
    schema: agentSchema,
  });
}

/** Probes the CLI. Login state is never inferred. */
export function probeAgent(id: string): Promise<ProbeResult> {
  return apiFetch(`/api/agents/${encodeURIComponent(id)}/probe`, {
    method: "POST",
    schema: probeResultSchema,
  });
}

/** Runs the user-triggered minimal call; it may incur a small cost. */
export function testAgent(id: string): Promise<TestResult> {
  return apiFetch(`/api/agents/${encodeURIComponent(id)}/test`, {
    method: "POST",
    schema: testResultSchema,
  });
}
