import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { resetApiConfig } from "./config";
import { createLabel, deleteLabel, listLabels, updateLabel } from "./labels";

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

function labelPayload(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    id: "label-1",
    tenant_id: TENANT,
    name: "bug",
    color: "#ef4444",
    created_at: "2026-11-28T00:00:00Z",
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

describe("label endpoints", () => {
  it("lists labels through GET /api/labels", async () => {
    const fetchMock = vi.fn(async () =>
      jsonResponse({ items: [labelPayload()], total: 1 }),
    );
    vi.stubGlobal("fetch", fetchMock);

    const list = await listLabels();

    expect(list.total).toBe(1);
    expect(list.items[0]?.name).toBe("bug");
    const [url, init] = fetchCall(fetchMock, 0);
    expect(url).toBe(`${BASE}/api/labels`);
    expect(init.method).toBe("GET");
  });

  it("creates, updates, and deletes a label", async () => {
    const fetchMock = vi.fn(async () => jsonResponse(labelPayload()));
    vi.stubGlobal("fetch", fetchMock);

    await createLabel({ name: "bug", color: "#ef4444" });
    let [url, init] = fetchCall(fetchMock, 0);
    expect(url).toBe(`${BASE}/api/labels`);
    expect(init.method).toBe("POST");
    expect(init.body).toBe(JSON.stringify({ name: "bug", color: "#ef4444" }));

    await updateLabel("label-1", { name: "defect" });
    [url, init] = fetchCall(fetchMock, 1);
    expect(url).toBe(`${BASE}/api/labels/label-1`);
    expect(init.method).toBe("PATCH");
    expect(init.body).toBe(JSON.stringify({ name: "defect" }));

    await deleteLabel("label-1");
    [url, init] = fetchCall(fetchMock, 2);
    expect(url).toBe(`${BASE}/api/labels/label-1`);
    expect(init.method).toBe("DELETE");
  });

  it("encodes label ids in the request path", async () => {
    const fetchMock = vi.fn(async () => jsonResponse(labelPayload()));
    vi.stubGlobal("fetch", fetchMock);

    await updateLabel("label/with space", { color: "#123456" });

    const [url] = fetchCall(fetchMock, 0);
    expect(url).toBe(`${BASE}/api/labels/label%2Fwith%20space`);
  });
});
