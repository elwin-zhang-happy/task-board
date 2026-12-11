<script setup lang="ts">
import { computed, ref, watch } from "vue";

import { errorMessage, isApiError } from "../../api/errors";
import type { UpdateSyncSettingsInput } from "../../api/sync";
import { useSync } from "./useSync";

const {
  settings,
  status,
  conflicts,
  isPending,
  banner,
  saving,
  running,
  save,
  testConnection,
  runNow,
  dismissConflict,
} = useSync();

interface Draft {
  serverUrl: string;
  deviceName: string;
  key: string;
  enabled: boolean;
}

const draft = ref<Draft>({
  serverUrl: "",
  deviceName: "",
  key: "",
  enabled: false,
});
const initialized = ref(false);
const fieldErrors = ref<Record<string, string>>({});
const actionError = ref("");
const notice = ref("");
const testMessage = ref("");
const testing = ref(false);
const dismissingId = ref("");

const STATE_LABELS: Record<string, string> = {
  disabled: "已关闭",
  connecting: "等待同步锁",
  idle: "本地捕获中",
  syncing: "同步中",
  config_error: "配置错误",
};

const FIELD_ERRORS: Record<string, string> = {
  required: "必填",
  invalid: "格式不正确",
  too_long: "过长",
  key_required: "修改服务器地址需要重新输入密钥",
  not_configured: "请先填写服务器地址和密钥",
};

const stateLabel = computed(
  () => STATE_LABELS[status.value?.state ?? "disabled"] ?? status.value?.state ?? "",
);
const conflictsCount = computed(() => status.value?.conflicts ?? conflicts.value.length);

watch(
  settings,
  (value) => {
    if (!value || initialized.value) {
      return;
    }
    draft.value = {
      serverUrl: value.server_url,
      deviceName: value.device_name,
      key: "",
      enabled: value.enabled,
    };
    initialized.value = true;
  },
  { immediate: true },
);

function fieldError(name: string): string {
  const code = fieldErrors.value[name];
  return code ? FIELD_ERRORS[code] ?? code : "";
}

function buildPayload(): UpdateSyncSettingsInput {
  const payload: UpdateSyncSettingsInput = {
    enabled: draft.value.enabled,
    server_url: draft.value.serverUrl.trim(),
    device_name: draft.value.deviceName.trim(),
  };
  const key = draft.value.key.trim();
  if (key !== "") {
    payload.key = key;
  }
  return payload;
}

async function submit(): Promise<void> {
  if (saving.value) {
    return;
  }
  fieldErrors.value = {};
  actionError.value = "";
  notice.value = "";
  try {
    const saved = await save(buildPayload());
    draft.value = {
      serverUrl: saved.server_url,
      deviceName: saved.device_name,
      key: "",
      enabled: saved.enabled,
    };
    initialized.value = true;
    notice.value = "已保存";
  } catch (error) {
    if (isApiError(error)) {
      fieldErrors.value = { ...error.fields };
      actionError.value =
        Object.keys(error.fields).length > 0 ? "请检查表单中的字段。" : error.message;
    } else {
      actionError.value = `保存失败：${errorMessage(error)}`;
    }
  }
}

async function test(): Promise<void> {
  if (testing.value) {
    return;
  }
  testing.value = true;
  actionError.value = "";
  testMessage.value = "";
  const input: { server_url?: string; key?: string } = {};
  const url = draft.value.serverUrl.trim();
  const key = draft.value.key.trim();
  if (url !== "") {
    input.server_url = url;
  }
  if (key !== "") {
    input.key = key;
  }
  try {
    const result = await testConnection(input);
    testMessage.value = result.message ?? `测试结果：${result.status}`;
  } catch (error) {
    if (isApiError(error) && error.code === "not_wired") {
      testMessage.value = "M4 只做本地捕获；连接测试将在 M5 接入。";
    } else {
      actionError.value = `测试失败：${errorMessage(error)}`;
    }
  } finally {
    testing.value = false;
  }
}

async function run(): Promise<void> {
  if (running.value) {
    return;
  }
  actionError.value = "";
  notice.value = "";
  try {
    const result = await runNow();
    notice.value =
      result.status === "disabled"
        ? "同步未启用。"
        : `已捕获 ${result.captured} 条变更到本地 outbox（尚未联网）。`;
  } catch (error) {
    actionError.value = `运行失败：${errorMessage(error)}`;
  }
}

async function dismiss(id: string): Promise<void> {
  dismissingId.value = id;
  actionError.value = "";
  try {
    await dismissConflict(id);
    notice.value = "已忽略该冲突。";
  } catch (error) {
    actionError.value = `忽略失败：${errorMessage(error)}`;
  } finally {
    dismissingId.value = "";
  }
}
</script>

<template>
  <section class="sync-card" data-test="sync-settings" aria-label="数据同步">
    <header class="card-head">
      <div>
        <h2>数据同步（开发预览）</h2>
        <p class="muted small">
          M4 只在本机捕获写入；不会发起网络请求。推送、拉取与快照在 M5 接入。
        </p>
      </div>
      <span class="state" :class="{ on: status?.enabled }">{{ stateLabel }}</span>
    </header>

    <div v-if="banner" class="banner" role="alert">{{ banner }}</div>
    <div v-if="actionError" class="action-error" role="alert">{{ actionError }}</div>
    <div v-if="notice" class="notice" role="status">{{ notice }}</div>

    <p v-if="isPending" class="muted">加载同步设置…</p>

    <form v-else class="sync-form" data-test="sync-form" @submit.prevent="submit">
      <label class="field">
        <span>服务器地址</span>
        <input
          v-model="draft.serverUrl"
          data-test="sync-url"
          type="url"
          placeholder="https://sync.example.com"
          autocomplete="off"
        />
        <span class="hint">只接受 http/https；修改地址时必须重新输入密钥。</span>
        <span v-if="fieldError('server_url')" class="field-error">
          {{ fieldError("server_url") }}
        </span>
      </label>

      <label class="field">
        <span>设备名称</span>
        <input
          v-model="draft.deviceName"
          data-test="sync-device-name"
          type="text"
          maxlength="80"
          placeholder="例如：工作笔记本"
        />
        <span v-if="fieldError('device_name')" class="field-error">
          {{ fieldError("device_name") }}
        </span>
      </label>

      <label class="field">
        <span>设备密钥</span>
        <input
          v-model="draft.key"
          data-test="sync-key"
          type="password"
          autocomplete="new-password"
          :placeholder="
            settings?.key_prefix
              ? `已保存（${settings.key_prefix}…），留空保持不变`
              : '粘贴完整设备密钥'
          "
        />
        <span v-if="settings?.key_prefix" class="hint">
          已保存密钥：{{ settings.key_prefix }}… · 设备 {{ settings.device_id ?? "未知" }}
        </span>
        <span v-if="fieldError('key')" class="field-error">{{ fieldError("key") }}</span>
      </label>

      <label class="checkbox">
        <input v-model="draft.enabled" data-test="sync-enabled" type="checkbox" />
        <span>启用同步（仅本机捕获，不联网）</span>
      </label>
      <span v-if="fieldError('enabled')" class="field-error">
        {{ fieldError("enabled") }}
      </span>

      <div class="actions">
        <button type="submit" class="primary" data-test="sync-save" :disabled="saving">
          {{ saving ? "保存中…" : "保存" }}
        </button>
        <button type="button" data-test="sync-test" :disabled="testing" @click="test">
          {{ testing ? "测试中…" : "测试连接" }}
        </button>
        <button
          type="button"
          data-test="sync-run"
          :disabled="running || !settings?.enabled"
          @click="run"
        >
          {{ running ? "捕获中…" : "立即同步" }}
        </button>
      </div>
      <p v-if="testMessage" class="hint" role="status">{{ testMessage }}</p>
    </form>

    <div v-if="status" class="status-grid" data-test="sync-status">
      <div>
        <span class="label">状态</span>
        <span class="value">{{ stateLabel }}</span>
      </div>
      <div>
        <span class="label">同步锁</span>
        <span class="value">{{ status.lease_owner ? "本进程持有" : "未持有" }}</span>
      </div>
      <div>
        <span class="label">待推送</span>
        <span class="value">{{ status.pending_outbox }}</span>
      </div>
      <div>
        <span class="label">待捕获</span>
        <span class="value">{{ status.pending_dirty }}</span>
      </div>
      <div>
        <span class="label">冲突</span>
        <span class="value">{{ conflictsCount }}</span>
      </div>
      <div>
        <span class="label">号码余额</span>
        <span class="value">{{ status.number_balance }}</span>
      </div>
      <div>
        <span class="label">最近捕获</span>
        <span class="value">{{ status.last_capture_at ?? "尚未捕获" }}</span>
      </div>
      <div>
        <span class="label">最近错误</span>
        <span class="value" :class="{ bad: status.last_error }">
          {{ status.last_error ?? "无" }}
        </span>
      </div>
    </div>

    <div v-if="conflicts.length > 0" class="conflicts">
      <h3>最近冲突</h3>
      <ul>
        <li v-for="conflict in conflicts" :key="conflict.id" data-test="sync-conflict">
          <div class="conflict-main">
            <strong>{{ conflict.entity_type }} · {{ conflict.entity_id }}</strong>
            <span class="muted small">
              {{ conflict.field ?? "整条记录" }} · {{ conflict.detected_at }}
            </span>
          </div>
          <div class="conflict-values">
            <span>本地：{{ conflict.local_value ?? "—" }}</span>
            <span>远端：{{ conflict.remote_value ?? "—" }}</span>
          </div>
          <button
            type="button"
            class="dismiss"
            :disabled="dismissingId === conflict.id"
            @click="dismiss(conflict.id)"
          >
            忽略
          </button>
        </li>
      </ul>
    </div>
  </section>
</template>

<style scoped>
.sync-card {
  max-width: 720px;
  margin-bottom: 18px;
  padding: 18px 20px;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface);
}

.card-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 12px;
}

h2 {
  margin: 0 0 4px;
  font-size: 16px;
}

h3 {
  margin: 16px 0 8px;
  font-size: 14px;
}

.muted {
  color: var(--muted);
}

.small {
  font-size: 11px;
  line-height: 1.6;
}

.state {
  flex: none;
  padding: 4px 10px;
  border-radius: 999px;
  color: var(--muted);
  background: var(--surface-soft);
  font-size: 12px;
}

.state.on {
  color: #15803d;
  background: color-mix(in srgb, #22c55e 12%, var(--surface));
}

.banner {
  margin-bottom: 14px;
  padding: 10px 14px;
  border: 1px solid var(--danger);
  border-radius: 10px;
  background: var(--danger-soft);
  font-size: 13px;
}

.action-error {
  margin-bottom: 12px;
  padding: 8px 14px;
  border: 1px solid var(--border);
  border-radius: 10px;
  color: var(--danger);
  background: var(--surface-soft);
  font-size: 13px;
}

.notice {
  margin-bottom: 12px;
  padding: 8px 14px;
  border-radius: 10px;
  color: var(--text);
  background: color-mix(in srgb, var(--accent) 10%, var(--surface));
  font-size: 13px;
}

.field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 12px;
  font-size: 13px;
}

.field > span:first-child {
  color: var(--text);
  font-weight: 600;
}

.field input {
  padding: 7px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  font: inherit;
  font-size: 13px;
}

.hint {
  color: var(--muted);
  font-size: 11px;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.field-error {
  color: var(--danger);
  font-size: 11px;
}

.checkbox {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 4px 0 10px;
  font-size: 13px;
}

.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.actions button {
  padding: 7px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}

.primary {
  border-color: var(--accent);
  color: #fff;
  background: var(--accent);
  font-weight: 600;
}

.actions button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}

.status-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 10px 16px;
  margin-top: 18px;
  padding-top: 14px;
  border-top: 1px solid var(--border);
}

.status-grid > div {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.status-grid .label {
  color: var(--muted);
  font-size: 11px;
}

.status-grid .value {
  overflow-wrap: anywhere;
  font-size: 13px;
}

.status-grid .value.bad {
  color: var(--danger);
}

.conflicts ul {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.conflicts li {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface-soft);
  font-size: 12px;
}

.conflict-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.conflict-values {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  color: var(--muted);
  overflow-wrap: anywhere;
}

.dismiss {
  flex: none;
  margin-left: auto;
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

@media (max-width: 760px) {
  .status-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .conflicts li {
    flex-direction: column;
    align-items: flex-start;
  }

  .dismiss {
    margin-left: 0;
  }
}
</style>
