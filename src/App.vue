<script setup lang="ts">
import { onMounted, ref } from "vue";

import { getApiConfig, type ApiConfig } from "./platform/tauri";

const config = ref<ApiConfig | null>(null);
const health = ref("检测中");
const error = ref("");
const loading = ref(true);

async function refresh() {
  loading.value = true;
  error.value = "";

  try {
    config.value = await getApiConfig();
    const response = await fetch(`${config.value.base_url}/api/health`, {
      headers: {
        Authorization: `Bearer ${config.value.token}`,
        "X-Tenant-ID": config.value.tenant_id,
        "X-Request-Id": crypto.randomUUID(),
      },
    });

    if (!response.ok) {
      throw new Error(`健康检查失败（HTTP ${response.status}）`);
    }

    const payload = (await response.json()) as { status?: string };
    health.value = payload.status === "ok" ? "API 正常" : "API 响应异常";
  } catch (cause) {
    health.value = "不可用";
    error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    loading.value = false;
  }
}

onMounted(refresh);
</script>

<template>
  <main class="shell">
    <section class="card">
      <p class="eyebrow">Task Board · M0</p>
      <h1>本地 API</h1>
      <p class="description">
        Vue 已通过 <code>api_config</code> 获取本地地址，并使用 HTTP 访问后端。
      </p>

      <dl v-if="config" class="details">
        <dt>Base URL</dt>
        <dd>{{ config.base_url }}</dd>
        <dt>Tenant</dt>
        <dd>{{ config.tenant_id }}</dd>
        <dt>Health</dt>
        <dd :class="{ healthy: health === 'API 正常' }">{{ health }}</dd>
      </dl>

      <p v-if="error" class="error">{{ error }}</p>
      <button type="button" :disabled="loading" @click="refresh">
        {{ loading ? "检测中…" : "重新检测" }}
      </button>
    </section>
  </main>
</template>

<style scoped>
.shell {
  min-height: 100vh;
  display: grid;
  place-items: center;
  padding: 32px;
}

.card {
  width: min(620px, 100%);
  padding: 40px;
  border: 1px solid #d8dee9;
  border-radius: 20px;
  background: rgba(255, 255, 255, 0.9);
  box-shadow: 0 24px 70px rgb(15 23 42 / 10%);
}

.eyebrow {
  margin: 0 0 12px;
  color: #64748b;
  font-size: 13px;
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
}

h1 {
  margin: 0;
  color: #0f172a;
  font-size: clamp(36px, 8vw, 58px);
  letter-spacing: -0.04em;
}

.description {
  margin: 18px 0 28px;
  color: #475569;
  line-height: 1.7;
}

.details {
  display: grid;
  grid-template-columns: minmax(90px, auto) 1fr;
  gap: 12px 18px;
  margin: 0;
  padding: 22px;
  border-radius: 14px;
  background: #f8fafc;
}

dt {
  color: #64748b;
  font-weight: 700;
}

dd {
  margin: 0;
  overflow-wrap: anywhere;
  color: #0f172a;
}

.healthy {
  color: #15803d;
}

.error {
  margin: 18px 0 0;
  padding: 12px 14px;
  border-radius: 10px;
  color: #991b1b;
  background: #fef2f2;
}

button {
  margin-top: 24px;
  padding: 11px 18px;
  border: 0;
  border-radius: 10px;
  color: #fff;
  background: #2563eb;
  cursor: pointer;
  font: inherit;
  font-weight: 700;
}

button:disabled {
  cursor: wait;
  opacity: 0.6;
}
</style>

<style>
:root {
  font-family: Inter, Avenir, Helvetica, Arial, sans-serif;
  color: #0f172a;
  background:
    radial-gradient(circle at top left, rgb(219 234 254 / 72%), transparent 40%),
    #f1f5f9;
  font-synthesis: none;
  text-rendering: optimizeLegibility;
  -webkit-font-smoothing: antialiased;
  -moz-osx-font-smoothing: grayscale;
}

body {
  margin: 0;
}

code {
  padding: 2px 6px;
  border-radius: 6px;
  background: #e2e8f0;
}

@media (prefers-color-scheme: dark) {
  :root {
    color: #e2e8f0;
    background: #0f172a;
  }

  .card {
    border-color: #334155;
    background: rgb(15 23 42 / 88%);
    box-shadow: 0 24px 70px rgb(0 0 0 / 35%);
  }

  h1,
  dd {
    color: #f8fafc;
  }

  .details {
    background: #1e293b;
  }

  code {
    background: #334155;
  }
}
</style>
