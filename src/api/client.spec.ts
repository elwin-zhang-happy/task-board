import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";

import { apiFetch } from "./client";
import { resetApiConfig } from "./config";
import { ApiError } from "./errors";
import { statusDefinitionSchema } from "./schemas";

const TENANT = "00000000-0000-0000-0000-000000000001";

function stubConfig(): void {
  vi.stubEnv("VITE_API_URL", "http://127.0.0.1:17820");
  vi.stubEnv("VITE_API_TOKEN", "secret-token");
  vi.stubEnv("VITE_TENANT_ID", TENANT);
  resetApiConfig();
}

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

/** Reads the `(url, init)` pair from the first `fetch` call. */
function firstFetchCall(fetchMock: ReturnType<typeof vi.fn>): [string, RequestInit] {
  const call = fetchMock.mock.calls[0];
  if (!call) {
    throw new Error("fetch was not called");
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

describe("apiFetch", () => {
  it("injects authorization, tenant, and request id headers", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ ok: true }));
    vi.stubGlobal("fetch", fetchMock);

    await apiFetch("/api/meta", { schema: statusDefinitionSchema.passthrough() });

    const [url, init] = firstFetchCall(fetchMock);
    expect(url).toBe("http://127.0.0.1:17820/api/meta");
    expect(init.method).toBe("GET");

    const headers = init.headers as Record<string, string>;
    expect(headers["Authorization"]).toBe("Bearer secret-token");
    expect(headers["X-Tenant-ID"]).toBe(TENANT);
    expect(headers["X-Request-Id"]).toMatch(/^[0-9a-f-]{16,}$/);
    expect(headers["Accept"]).toBe("application/json");
    expect(headers["Content-Type"]).toBeUndefined();
  });

  it("serializes a JSON body only when one is given", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ id: "1" }));
    vi.stubGlobal("fetch", fetchMock);

    await apiFetch("/api/issues", {
      method: "POST",
      body: { title: "A" },
      schema: statusDefinitionSchema.passthrough(),
    });

    const [, init] = firstFetchCall(fetchMock);
    expect(init.method).toBe("POST");
    expect(init.body).toBe(JSON.stringify({ title: "A" }));
    expect((init.headers as Record<string, string>)["Content-Type"]).toBe("application/json");
  });

  it("throws ApiError with the backend code, field errors, and request id", async () => {
    const fetchMock = vi.fn(async () =>
      jsonResponse(
        {
          error: {
            code: "validation_failed",
            message: "Validation failed",
            fields: { title: "required" },
            request_id: "req-123",
          },
        },
        422,
        { "x-request-id": "req-123" },
      ),
    );
    vi.stubGlobal("fetch", fetchMock);

    const failure = await apiFetch("/api/issues", { schema: statusDefinitionSchema }).catch(
      (error: unknown) => error,
    );

    expect(failure).toBeInstanceOf(ApiError);
    const apiError = failure as ApiError;
    expect(apiError.status).toBe(422);
    expect(apiError.code).toBe("validation_failed");
    expect(apiError.fields).toEqual({ title: "required" });
    expect(apiError.requestId).toBe("req-123");
    expect(apiError.fieldError("title")).toBe("required");
  });

  it("degrades an invalid 2xx body instead of throwing", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const fetchMock = vi.fn(async () => jsonResponse({ unexpected: true }));
    vi.stubGlobal("fetch", fetchMock);

    const result = await apiFetch("/api/issues", {
      schema: statusDefinitionSchema,
      recover: () => ({ key: "fallback" }),
    });

    expect(result).toEqual({ key: "fallback" });
    expect(warn).toHaveBeenCalledOnce();
  });

  it("rejects when API configuration is missing", async () => {
    vi.unstubAllEnvs();
    resetApiConfig();

    await expect(apiFetch("/api/health", { schema: statusDefinitionSchema })).rejects.toThrow(
      /VITE_API_URL/,
    );
  });
});
