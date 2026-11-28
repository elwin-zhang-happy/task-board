/// <reference types="vite/client" />

declare module "*.vue" {
  import type { DefineComponent } from "vue";
  const component: DefineComponent<{}, {}, any>;
  export default component;
}

interface ImportMetaEnv {
  /** Base URL of the local API, used when the app runs in a plain browser. */
  readonly VITE_API_URL?: string;
  /** Bearer token paired with `VITE_API_URL`. */
  readonly VITE_API_TOKEN?: string;
  /** Tenant UUID paired with `VITE_API_URL`. */
  readonly VITE_TENANT_ID?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
