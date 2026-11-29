// Streaming client for `GET /api/events/stream`.
//
// The browser's `EventSource` cannot attach the bearer token, so the board
// reads the SSE body through `fetch` and parses frames itself. Reconnection and
// backoff live in the run store; this module only exposes one connection.

import { resolveApiConfig } from "./config";

/** One parsed server event. */
export interface StreamEvent {
  /** SSE event name (`snapshot`, `run.log`, `run.updated`, `issue.updated`,
   * `comment.updated`, `board.changed`, `resync`). */
  event: string;
  /** Parsed JSON payload, or the raw string when it is not valid JSON. */
  data: unknown;
}

/**
 * Opens one SSE connection and calls `onEvent` for each frame.
 *
 * Resolves when the server closes the stream; rejects on network errors or
 * when the signal aborts. Callers are responsible for reconnecting.
 */
export async function streamEvents(
  onEvent: (event: StreamEvent) => void,
  signal: AbortSignal,
): Promise<void> {
  const config = await resolveApiConfig();
  const response = await fetch(`${config.baseUrl}/api/events/stream`, {
    headers: {
      Authorization: `Bearer ${config.token}`,
      "X-Tenant-ID": config.tenantId,
      Accept: "text/event-stream",
    },
    signal,
  });

  if (!response.ok) {
    throw new Error(`事件流连接失败（HTTP ${response.status}）`);
  }
  if (!response.body) {
    throw new Error("事件流没有响应内容");
  }

  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";

  while (true) {
    const { done, value } = await reader.read();
    if (done) {
      return;
    }
    buffer += decoder.decode(value, { stream: true });
    buffer = buffer.replace(/\r\n/g, "\n");

    let boundary = buffer.indexOf("\n\n");
    while (boundary >= 0) {
      const block = buffer.slice(0, boundary);
      buffer = buffer.slice(boundary + 2);
      const event = parseEventBlock(block);
      if (event) {
        onEvent(event);
      }
      boundary = buffer.indexOf("\n\n");
    }
  }
}

/** Parses one SSE block; comments and empty blocks are ignored. */
export function parseEventBlock(block: string): StreamEvent | null {
  let name = "message";
  const data: string[] = [];

  for (const rawLine of block.split("\n")) {
    if (rawLine.startsWith(":")) {
      continue;
    }
    const separator = rawLine.indexOf(":");
    if (separator < 0) {
      continue;
    }
    const field = rawLine.slice(0, separator);
    const value = rawLine.slice(separator + 1).replace(/^ /, "");
    if (field === "event") {
      name = value;
    } else if (field === "data") {
      data.push(value);
    }
  }

  if (data.length === 0) {
    return null;
  }
  const text = data.join("\n");
  let payload: unknown = text;
  try {
    payload = JSON.parse(text);
  } catch {
    // A malformed frame is still surfaced so the timeline can show it.
  }
  return { event: name, data: payload };
}
