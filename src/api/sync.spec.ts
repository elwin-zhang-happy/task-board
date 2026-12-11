import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { resetApiConfig } from "./config";
import { ApiError } from "./errors";
import { deleteSyncSettings, getSyncSettings, runSync, updateSyncSettings } from "./sync";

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

const SETTINGS = {
  enabled: true,
  server_url: "https://sync.example.com",
  device_name: "Desk",
  key_prefix: "lstb_01932f",
  device_id: "01932f7c-0000-7000-8000-000000000001",
  configured: true,
};

beforeEach(() => {
  stubConfig();
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  resetApiConfig();
});

describe("sync API wire format", () => {
  it("reads settings with GET and validates the masked response", async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => jsonResponse(SETTINGS));
    vi.stubGlobal("fetch", fetchMock);

    const result = await getSyncSettings();

    expect(fetchMock.mock.calls[0][0]).toBe(`${BASE}/api/sync/settings`);
    expect(fetchMock.mock.calls[0][1]?.method).toBe("GET");
    expect(result).toEqual(SETTINGS);
  });

  it("saves settings with PUT and sends the key only on write", async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => jsonResponse(SETTINGS));
    vi.stubGlobal("fetch", fetchMock);

    await updateSyncSettings({
      enabled: true,
      server_url: "https://sync.example.com",
      device_name: "Desk",
      key: "lstb_secret",
    });

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe(`${BASE}/api/sync/settings`);
    expect(init?.method).toBe("PUT");
    expect(JSON.parse(init?.body as string)).toEqual({
      enabled: true,
      server_url: "https://sync.example.com",
      device_name: "Desk",
      key: "lstb_secret",
    });
  });

  it("deletes the configuration with DELETE and passes force for a pending outbox", async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      jsonResponse({
        enabled: false,
        server_url: "",
        device_name: "",
        key_prefix: null,
        device_id: null,
        configured: false,
      }),
    );
    vi.stubGlobal("fetch", fetchMock);

    const result = await deleteSyncSettings(true);

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe(`${BASE}/api/sync/settings?force=true`);
    expect(init?.method).toBe("DELETE");
    expect(result.enabled).toBe(false);
    expect(result.configured).toBe(false);
  });

  it("runs capture with POST and no body", async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      jsonResponse({ status: "captured", captured: 2, message: "ok" }),
    );
    vi.stubGlobal("fetch", fetchMock);

    const result = await runSync();

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe(`${BASE}/api/sync/run`);
    expect(init?.method).toBe("POST");
    expect(init?.body).toBeUndefined();
    expect(result.captured).toBe(2);
  });

  it("maps field errors to ApiError", async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      jsonResponse(
        {
          error: {
            code: "validation_failed",
            message: "Validation failed",
            fields: { server_url: "key_required" },
          },
        },
        422,
      ),
    );
    vi.stubGlobal("fetch", fetchMock);

    await expect(
      updateSyncSettings({ server_url: "https://other.example.com" }),
    ).rejects.toMatchObject({
      status: 422,
      fields: { server_url: "key_required" },
    });
    await expect(
      updateSyncSettings({ server_url: "https://other.example.com" }),
    ).rejects.toBeInstanceOf(ApiError);
  });
});
