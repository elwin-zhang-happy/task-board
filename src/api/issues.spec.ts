import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { resetApiConfig } from "./config";
import { listIssues, toIssueQuery } from "./issues";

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

function fetchUrl(fetchMock: ReturnType<typeof vi.fn>, index: number): string {
  const call = fetchMock.mock.calls[index];
  if (!call) {
    throw new Error(`fetch call ${index} was not made`);
  }
  return call[0] as string;
}

beforeEach(() => {
  stubConfig();
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  resetApiConfig();
});

describe("issue list wire format", () => {
  it("sends no query string when no filter is set", () => {
    expect(toIssueQuery({})).toBe("");
  });

  it("uses the field names the backend accepts", () => {
    const query = toIssueQuery({
      includeArchived: true,
      status: ["todo", "in_progress"],
      priority: ["high"],
      label_id: ["label-1"],
      q: "登录 bug",
      sort: "updated_at",
      order: "desc",
    });

    expect(query).toBe(
      "?include_archived=true&status=todo%2Cin_progress&priority=high&label_id=label-1&q=%E7%99%BB%E5%BD%95+bug&sort=updated_at&order=desc",
    );
  });

  it("appends that query string to the list request URL", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ items: [], total: 0 }));
    vi.stubGlobal("fetch", fetchMock);

    await listIssues({ status: ["todo"], q: "login" });

    expect(fetchUrl(fetchMock, 0)).toBe(`${BASE}/api/issues?status=todo&q=login`);
  });
});
