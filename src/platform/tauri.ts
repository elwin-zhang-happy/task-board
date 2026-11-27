import { invoke } from "@tauri-apps/api/core";

export interface ApiConfig {
  base_url: string;
  token: string;
  tenant_id: string;
}

export function getApiConfig(): Promise<ApiConfig> {
  return invoke<ApiConfig>("api_config");
}
