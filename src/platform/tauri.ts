import { invoke, isTauri } from "@tauri-apps/api/core";

/** Configuration returned by the Tauri host's `api_config` command. */
export interface ApiConfig {
  base_url: string;
  token: string;
  tenant_id: string;
}

/**
 * Loads the local API address and credentials from the Tauri host.
 *
 * This is the only place in `src/` allowed to call `invoke`; every business
 * request goes through `apiFetch` instead.
 */
export function getApiConfig(): Promise<ApiConfig> {
  return invoke<ApiConfig>("api_config");
}

/** Reports whether the app is running inside a Tauri WebView. */
export function isTauriRuntime(): boolean {
  return isTauri();
}
