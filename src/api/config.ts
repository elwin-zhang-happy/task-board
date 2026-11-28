import { getApiConfig, isTauriRuntime } from "../platform/tauri";

/** Address and credentials used by every API request. */
export interface ResolvedApiConfig {
  baseUrl: string;
  token: string;
  tenantId: string;
}

let resolved: Promise<ResolvedApiConfig> | undefined;

/**
 * Returns the API configuration for the current host.
 *
 * Inside Tauri the address and credentials come from `api_config`, which the
 * Rust side answers once the local HTTP server is listening. In a plain browser
 * (Vite dev server, tests) they come from `VITE_API_URL`, `VITE_API_TOKEN`, and
 * `VITE_TENANT_ID`. The result is memoized, so the IPC round trip happens once
 * per page load.
 */
export function resolveApiConfig(): Promise<ResolvedApiConfig> {
  resolved ??= loadApiConfig();
  return resolved;
}

/** Clears the memoized configuration; used by tests and manual retry paths. */
export function resetApiConfig(): void {
  resolved = undefined;
}

async function loadApiConfig(): Promise<ResolvedApiConfig> {
  if (isTauriRuntime()) {
    const config = await getApiConfig();
    return {
      baseUrl: trimTrailingSlash(config.base_url),
      token: config.token,
      tenantId: config.tenant_id,
    };
  }

  const env = import.meta.env;
  const baseUrl = env.VITE_API_URL;
  if (!baseUrl) {
    throw new Error(
      "无法获取 API 配置：Tauri 中请通过 api_config，浏览器调试请设置 VITE_API_URL",
    );
  }

  // Fail fast with an actionable message: an empty token would come back as an
  // opaque 401, and an empty tenant as a 400 that reads like a client bug.
  if (!env.VITE_API_TOKEN) {
    throw new Error("浏览器调试缺少 VITE_API_TOKEN");
  }
  if (!env.VITE_TENANT_ID) {
    throw new Error("浏览器调试缺少 VITE_TENANT_ID");
  }

  return {
    baseUrl: trimTrailingSlash(baseUrl),
    token: env.VITE_API_TOKEN,
    tenantId: env.VITE_TENANT_ID,
  };
}

function trimTrailingSlash(value: string): string {
  return value.endsWith("/") ? value.slice(0, -1) : value;
}
