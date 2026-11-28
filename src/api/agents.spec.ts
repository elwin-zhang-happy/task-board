import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  createAgent,
  deleteAgent,
  listAgents,
  probeAgent,
  testAgent,
  updateAgent,
} from "./agents";
import { resetApiConfig } from "./config";

const TENANT = "00000000-0000-0000-0000-000000000001";
const BASE = "http://127.0.0.1:17820";

function stubConfig(): void {
  vi.stubEnv("VITE_API_URL", BASE);
  vi.stubEnv("VITE_API_TOKEN", "secret-token");
  vi.stubEnv("VITE_TENANT_ID", TENANT);
  resetApiConfig();
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function agentPayload(overrides: Record<string, unknown> = {}): Record<string, unknown> {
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

function fetchCall(fetchMock: ReturnType<typeof vi.fn>, index: number): [string, RequestInit] {
  const call = fetchMock.mock.calls[index];
  if (!call) {
    throw new Error(`fetch call ${index} was not made`);
  }
  return call as [string, RequestInit];
}

beforeEach(() => {
  stubConfig();
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  resetApiConfig();
});

describe("agent endpoints", () => {
  it("lists agents through GET /api/agents", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ items: [agentPayload()], total: 1 }));
    vi.stubGlobal("fetch", fetchMock);

    const list = await listAgents();

    expect(list.total).toBe(1);
    expect(list.items[0]?.name).toBe("Coder");
    const [url, init] = fetchCall(fetchMock, 0);
    expect(url).toBe(`${BASE}/api/agents`);
    expect(init.method).toBe("GET");
  });

  it("creates, updates, and deletes an agent", async () => {
    const fetchMock = vi.fn(async () => jsonResponse(agentPayload()));
    vi.stubGlobal("fetch", fetchMock);

    await createAgent({ name: "Coder", repo_path: "/repo", max_budget_usd: null });
    let [url, init] = fetchCall(fetchMock, 0);
    expect(url).toBe(`${BASE}/api/agents`);
    expect(init.method).toBe("POST");
    expect(init.body).toBe(
      JSON.stringify({ name: "Coder", repo_path: "/repo", max_budget_usd: null }),
    );

    await updateAgent("agent-1", { name: "Reviewer" });
    [url, init] = fetchCall(fetchMock, 1);
    expect(url).toBe(`${BASE}/api/agents/agent-1`);
    expect(init.method).toBe("PATCH");
    expect(init.body).toBe(JSON.stringify({ name: "Reviewer" }));

    await deleteAgent("agent-1");
    [url, init] = fetchCall(fetchMock, 2);
    expect(url).toBe(`${BASE}/api/agents/agent-1`);
    expect(init.method).toBe("DELETE");
  });

  it("probes and tests through their dedicated endpoints", async () => {
    const fetchMock = vi.fn(async (url: string) => {
      if (url.endsWith("/probe")) {
        return jsonResponse({
          installed: true,
          path: "/usr/local/bin/claude",
          version: "2.1.332",
          error: null,
        });
      }
      return jsonResponse({
        ok: true,
        output: "ok",
        cost_usd: 0.0021,
        duration_ms: 42,
        error: null,
      });
    });
    vi.stubGlobal("fetch", fetchMock);

    const probe = await probeAgent("agent-1");
    expect(probe.installed).toBe(true);
    expect(probe.version).toBe("2.1.332");
    let [url, init] = fetchCall(fetchMock, 0);
    expect(url).toBe(`${BASE}/api/agents/agent-1/probe`);
    expect(init.method).toBe("POST");
    expect(init.body).toBeUndefined();

    const result = await testAgent("agent-1");
    expect(result.ok).toBe(true);
    expect(result.output).toBe("ok");
    [url, init] = fetchCall(fetchMock, 1);
    expect(url).toBe(`${BASE}/api/agents/agent-1/test`);
    expect(init.method).toBe("POST");
  });

  it("surfaces the 409 conflict for an agent with active runs", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        jsonResponse(
          {
            error: {
              code: "agent_has_active_runs",
              message: "Agent still has queued or running runs",
            },
          },
          409,
        ),
      ),
    );

    await expect(deleteAgent("agent-1")).rejects.toMatchObject({
      status: 409,
      code: "agent_has_active_runs",
    });
  });
});
