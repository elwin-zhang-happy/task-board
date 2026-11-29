import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { resetApiConfig } from "./config";
import { parseEventBlock, streamEvents, type StreamEvent } from "./events";

const TENANT = "00000000-0000-0000-0000-000000000001";
const BASE = "http://127.0.0.1:17820";

function stubConfig(): void {
  vi.stubEnv("VITE_API_URL", BASE);
  vi.stubEnv("VITE_API_TOKEN", "secret-token");
  vi.stubEnv("VITE_TENANT_ID", TENANT);
  resetApiConfig();
}

function fakeResponse(chunks: string[], status = 200): Response {
  const encoder = new TextEncoder();
  let index = 0;
  return {
    ok: status >= 200 && status < 300,
    status,
    body: {
      getReader: () => ({
        read: async () => {
          if (index >= chunks.length) {
            return { done: true, value: undefined };
          }
          return { done: false, value: encoder.encode(chunks[index++]) };
        },
      }),
    },
  } as unknown as Response;
}

beforeEach(stubConfig);

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  resetApiConfig();
});

describe("SSE parsing", () => {
  it("parses named events, multi-line data, and ignores comments", () => {
    expect(
      parseEventBlock('event: snapshot\ndata: {"issues":[],"runs":[]}'),
    ).toEqual({ event: "snapshot", data: { issues: [], runs: [] } });
    expect(parseEventBlock(': keep-alive')).toBeNull();
    expect(parseEventBlock('event: run.log\ndata: {"a":1}\ndata: ')).toEqual({
      event: "run.log",
      data: { a: 1 },
    });
  });

  it("streams frames split across chunks with auth headers", async () => {
    const fetchMock = vi.fn(async (_url: string, _init: RequestInit) =>
      fakeResponse([
        'event: snapshot\ndata: {"runs":[]}',
        "\n\n: heartbeat\n\nevent: run.log\ndata: {\"seq\":1}\n",
        "\n",
      ]),
    );
    vi.stubGlobal("fetch", fetchMock);
    const seen: StreamEvent[] = [];

    await streamEvents((event) => seen.push(event), new AbortController().signal);

    expect(seen.map((event) => event.event)).toEqual(["snapshot", "run.log"]);
    expect(seen[1]?.data).toEqual({ seq: 1 });
    const [url, init] = fetchMock.mock.calls[0]!;
    expect(url).toBe(`${BASE}/api/events/stream`);
    expect(init.headers).toMatchObject({
      Authorization: "Bearer secret-token",
      "X-Tenant-ID": TENANT,
      Accept: "text/event-stream",
    });
  });

  it("rejects a non-2xx stream response", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => fakeResponse([], 500)));

    await expect(
      streamEvents(() => undefined, new AbortController().signal),
    ).rejects.toThrow("HTTP 500");
  });
});
