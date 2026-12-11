<script setup lang="ts">
import { computed, ref, watch } from "vue";

import { errorMessage, isApiError } from "../../api/errors";
import type { UpdateSyncSettingsInput } from "../../api/sync";
import ConflictList from "./ConflictList.vue";
import { useSync } from "./useSync";

const {
  settings,
  status,
  conflicts,
  isPending,
  banner,
  saving,
  running,
  bootstrapping,
  restoring,
  clearing,
  save,
  testConnection,
  runNow,
  bootstrapNow,
  restoreNow,
  clearConfig,
  dismissConflict,
} = useSync();

interface Draft {
  serverUrl: string;
  deviceName: string;
  key: string;
  enabled: boolean;
}

type ConfirmAction = "bootstrap" | "restore" | "clear" | "force-save";

interface ConfirmRequest {
  action: ConfirmAction;
  title: string;
  body: string;
  confirmLabel: string;
  danger?: boolean;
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
const pendingConfirm = ref<ConfirmRequest | null>(null);
const pendingForcePayload = ref<UpdateSyncSettingsInput | null>(null);
const forceClear = ref(false);

const STATE_INFO: Record<
  string,
  { label: string; tone: "ok" | "busy" | "warn" | "bad" | "muted" }
> = {
  disabled: { label: "已关闭", tone: "muted" },
  connecting: { label: "等待同步锁", tone: "busy" },
  idle: { label: "已同步", tone: "ok" },
  syncing: { label: "同步中", tone: "busy" },
  offline: { label: "离线", tone: "warn" },
  auth_failed: { label: "密钥被吊销", tone: "bad" },
  reset_required: { label: "需要重新下载", tone: "warn" },
  needs_bootstrap: { label: "待上传", tone: "warn" },
  needs_restore: { label: "需要恢复", tone: "warn" },
  config_error: { label: "配置错误", tone: "bad" },
};

const FIELD_ERRORS: Record<string, string> = {
  required: "必填",
  invalid: "格式不正确",
  too_long: "过长",
  key_required: "修改服务器地址需要重新输入密钥",
  not_configured: "请先填写服务器地址和密钥",
};

const stateInfo = computed(
  () =>
    STATE_INFO[status.value?.state ?? "disabled"] ?? {
      label: status.value?.state ?? "",
      tone: "muted" as const,
    },
);
const conflictsCount = computed(
  () => status.value?.conflicts ?? conflicts.value.length,
);

interface Guidance {
  title: string;
  text: string;
  action?: "bootstrap" | "restore";
  actionLabel?: string;
  tone: "warn" | "bad" | "info";
}

const guidance = computed<Guidance | null>(() => {
  switch (status.value?.state) {
    case "needs_bootstrap":
      return {
        title: "服务器工作区为空",
        text: "本机已有看板数据，可作为工作区初始数据上传；上传前会自动备份本机数据库。",
        action: "bootstrap",
        actionLabel: "上传本机数据",
        tone: "warn",
      };
    case "needs_restore":
      return {
        title: "本机没有该工作区的数据",
        text: "从服务器下载快照并重建看板；本机未推送的变更会先导出到 sync-recovery 文件。",
        action: "restore",
        actionLabel: "从服务器恢复",
        tone: "warn",
      };
    case "reset_required":
      return {
        title: "服务器历史已清理",
        text: "本机游标早于服务器保留的变更，需要重新下载快照；未推送的变更会先导出再重放。",
        action: "restore",
        actionLabel: "重新下载",
        tone: "warn",
      };
    case "auth_failed":
      return {
        title: "服务器拒绝了这个设备密钥",
        text: "密钥可能已被吊销。请在服务器执行 sync-server key rotate <设备名>，然后把新密钥粘贴到下方并保存。",
        tone: "bad",
      };
    case "offline":
      return {
        title: "暂时连不上同步服务器",
        text: "本地修改会留在待推送队列，恢复联网后自动重试；不会丢失数据。",
        tone: "info",
      };
    case "config_error":
      return {
        title: "同步配置不可用",
        text: "请检查服务器地址、密钥和设备名称；保存后会在下一轮重新连接。",
        tone: "bad",
      };
    default:
      return null;
  }
});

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
  const payload = buildPayload();
  try {
    const saved = await save(payload);
    draft.value = {
      serverUrl: saved.server_url,
      deviceName: saved.device_name,
      key: "",
      enabled: saved.enabled,
    };
    initialized.value = true;
    notice.value = "已保存";
  } catch (error) {
    if (isApiError(error) && error.code === "sync_outbox_not_empty") {
      pendingForcePayload.value = payload;
      pendingConfirm.value = {
        action: "force-save",
        title: "放弃尚未推送的变更？",
        body: `切换服务器或设备会丢弃本机 ${status.value?.pending_outbox ?? 0} 条尚未推送的捕获变更。确认继续？`,
        confirmLabel: "仍要切换",
        danger: true,
      };
      return;
    }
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
    testMessage.value =
      result.message ?? `连接成功（${result.status}）`;
  } catch (error) {
    actionError.value = `测试失败：${errorMessage(error)}`;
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
        : `同步完成：捕获 ${result.captured} · 推送 ${result.pushed} · 拉取 ${result.pulled} · 应用 ${result.applied}`;
  } catch (error) {
    actionError.value = `同步失败：${errorMessage(error)}`;
  }
}

function askBootstrap(): void {
  pendingConfirm.value = {
    action: "bootstrap",
    title: "把本机数据上传到服务器？",
    body: "服务器工作区当前为空。上传后本机看板成为初始数据，上传前会自动备份本机数据库。",
    confirmLabel: "上传",
  };
}

function askRestore(): void {
  pendingConfirm.value = {
    action: "restore",
    title: "从服务器恢复看板？",
    body: "将用服务器快照重建本机看板；本机未推送的变更会先导出到 sync-recovery 文件，快照中没有的本地实体会被保留，不会自动归档或删除。",
    confirmLabel: "恢复",
    danger: true,
  };
}

function askClear(): void {
  const pending = status.value?.pending_outbox ?? 0;
  forceClear.value = false;
  pendingConfirm.value = {
    action: "clear",
    title: "断开并清除同步配置？",
    body:
      pending > 0
        ? `还有 ${pending} 条尚未推送的变更。清除配置会停止同步并删除本机密钥，这些变更会留在本机但不会自动发出。`
        : "将停止同步并删除本机保存的服务器地址与密钥；看板数据不受影响。",
    confirmLabel: "清除配置",
    danger: true,
  };
}

async function executeConfirmed(): Promise<void> {
  const request = pendingConfirm.value;
  if (!request) {
    return;
  }
  actionError.value = "";
  notice.value = "";
  try {
    switch (request.action) {
      case "bootstrap": {
        const result = await bootstrapNow();
        notice.value = result.message ?? "已上传本机数据。";
        break;
      }
      case "restore": {
        const result = await restoreNow();
        notice.value = result.message ?? "已从服务器恢复。";
        break;
      }
      case "clear": {
        await clearConfig(forceClear.value || (status.value?.pending_outbox ?? 0) > 0);
        draft.value = {
          serverUrl: "",
          deviceName: "",
          key: "",
          enabled: false,
        };
        initialized.value = false;
        notice.value = "已断开并清除同步配置。";
        break;
      }
      case "force-save": {
        const payload = pendingForcePayload.value;
        if (payload) {
          const saved = await save({ ...payload, force: true });
          draft.value = {
            serverUrl: saved.server_url,
            deviceName: saved.device_name,
            key: "",
            enabled: saved.enabled,
          };
          notice.value = "已切换服务器配置。";
        }
        break;
      }
    }
  } catch (error) {
    if (
      request.action === "clear" &&
      isApiError(error) &&
      error.code === "sync_outbox_not_empty"
    ) {
      // The status snapshot can lag behind the backend; ask again with force.
      forceClear.value = true;
      pendingConfirm.value = {
        action: "clear",
        title: "仍有尚未推送的变更",
        body: "服务器检测到本机仍有未推送的变更。清除后它们会保留在本机，但不会自动发出。确认继续？",
        confirmLabel: "仍要清除",
        danger: true,
      };
      return;
    }
    actionError.value = `操作失败：${errorMessage(error)}`;
  } finally {
    if (pendingConfirm.value === request) {
      pendingConfirm.value = null;
      pendingForcePayload.value = null;
    }
  }
}

function cancelConfirm(): void {
  pendingConfirm.value = null;
  pendingForcePayload.value = null;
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
        <h2>数据同步</h2>
        <p class="muted small">
          多设备同步默认关闭；启用后只同步看板数据（项目、标签、卡片、评论、活动），
          不同步智能体配置与运行日志。
        </p>
      </div>
      <span
        class="state"
        :class="stateInfo.tone"
        data-test="sync-state-badge"
      >{{ stateInfo.label }}</span>
    </header>

    <div v-if="banner" class="banner" role="alert">{{ banner }}</div>
    <div v-if="actionError" class="action-error" role="alert">{{ actionError }}</div>
    <div v-if="notice" class="notice" role="status">{{ notice }}</div>

    <p v-if="isPending" class="muted">加载同步设置…</p>

    <template v-else>
      <div
        v-if="guidance"
        class="guide"
        :class="guidance.tone"
        data-test="sync-guide"
      >
        <div>
          <strong>{{ guidance.title }}</strong>
          <p>{{ guidance.text }}</p>
        </div>
        <button
          v-if="guidance.action === 'bootstrap'"
          type="button"
          data-test="sync-bootstrap"
          :disabled="bootstrapping"
          @click="askBootstrap"
        >
          {{ bootstrapping ? "上传中…" : guidance.actionLabel }}
        </button>
        <button
          v-else-if="guidance.action === 'restore'"
          type="button"
          data-test="sync-restore"
          :disabled="restoring"
          @click="askRestore"
        >
          {{ restoring ? "恢复中…" : guidance.actionLabel }}
        </button>
      </div>

      <form class="sync-form" data-test="sync-form" @submit.prevent="submit">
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
          <span v-if="settings?.key_prefix" class="hint" data-test="sync-key-mask">
            已保存密钥：{{ settings.key_prefix }}… · 设备 {{ settings.device_id ?? "未知" }}
          </span>
          <span class="hint">
            轮换密钥：在服务器执行 <code>sync-server key rotate &lt;设备名&gt;</code>，
            然后把新密钥粘贴到这里保存。
          </span>
          <span v-if="fieldError('key')" class="field-error">{{ fieldError("key") }}</span>
        </label>

        <label class="checkbox">
          <input v-model="draft.enabled" data-test="sync-enabled" type="checkbox" />
          <span>启用同步（后台按需推送与拉取，可随时关闭）</span>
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
            {{ running ? "同步中…" : "立即同步" }}
          </button>
        </div>
        <p v-if="testMessage" class="hint" role="status" data-test="sync-test-message">
          {{ testMessage }}
        </p>
      </form>

      <div v-if="status" class="status-grid" data-test="sync-status">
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
          <span class="label">最近同步</span>
          <span class="value">{{ status.last_sync_at ?? "尚未同步" }}</span>
        </div>
        <div>
          <span class="label">最近捕获</span>
          <span class="value">{{ status.last_capture_at ?? "尚未捕获" }}</span>
        </div>
        <div>
          <span class="label">事件流</span>
          <span class="value">
            {{ status.sse_connected ? "SSE 已连接" : "轮询 3 秒" }}
          </span>
        </div>
        <div>
          <span class="label">同步锁</span>
          <span class="value">{{ status.lease_owner ? "本进程持有" : "未持有" }}</span>
        </div>
        <div class="wide">
          <span class="label">最近错误</span>
          <span class="value" :class="{ bad: status.last_error }">
            {{ status.last_error ?? "无" }}
          </span>
        </div>
      </div>

      <ConflictList
        :conflicts="conflicts"
        :dismissing-id="dismissingId"
        @dismiss="dismiss"
      />

      <div class="danger-zone">
        <div>
          <h3>断开与清除</h3>
          <p class="hint">
            停止同步并删除本机保存的服务器地址与密钥；看板数据和同步冲突记录保留。
          </p>
        </div>
        <button
          type="button"
          class="danger"
          data-test="sync-clear"
          :disabled="clearing"
          @click="askClear"
        >
          {{ clearing ? "清除中…" : "断开并清除配置" }}
        </button>
      </div>
    </template>

    <div
      v-if="pendingConfirm"
      class="confirm"
      role="alertdialog"
      data-test="sync-confirm"
    >
      <strong>{{ pendingConfirm.title }}</strong>
      <p>{{ pendingConfirm.body }}</p>
      <div class="actions">
        <button
          type="button"
          class="primary"
          :class="{ danger: pendingConfirm.danger }"
          data-test="sync-confirm-yes"
          @click="executeConfirmed"
        >
          {{ pendingConfirm.confirmLabel }}
        </button>
        <button type="button" data-test="sync-confirm-no" @click="cancelConfirm">
          取消
        </button>
      </div>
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
  margin: 0 0 4px;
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

.state.ok {
  color: #15803d;
  background: color-mix(in srgb, #22c55e 12%, var(--surface));
}

.state.busy {
  color: #1d4ed8;
  background: color-mix(in srgb, #3b82f6 12%, var(--surface));
}

.state.warn {
  color: #b45309;
  background: color-mix(in srgb, #f59e0b 14%, var(--surface));
}

.state.bad {
  color: var(--danger);
  background: color-mix(in srgb, var(--danger) 10%, var(--surface));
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

.guide {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 14px;
  padding: 10px 14px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface-soft);
  font-size: 13px;
}

.guide p {
  margin: 4px 0 0;
  color: var(--muted);
  font-size: 12px;
  line-height: 1.5;
}

.guide.warn {
  border-color: color-mix(in srgb, #f59e0b 45%, var(--border));
}

.guide.bad {
  border-color: color-mix(in srgb, var(--danger) 45%, var(--border));
}

.guide button {
  flex: none;
  padding: 6px 12px;
  border: 1px solid var(--accent);
  border-radius: 8px;
  color: #fff;
  background: var(--accent);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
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

code {
  padding: 0 3px;
  border-radius: 4px;
  background: var(--surface-soft);
  font-size: 11px;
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
  align-items: center;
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

.danger {
  border-color: color-mix(in srgb, var(--danger) 55%, var(--border));
  color: var(--danger);
  background: color-mix(in srgb, var(--danger) 8%, var(--surface));
}

.primary.danger {
  color: #fff;
  background: var(--danger);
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

.status-grid > div.wide {
  grid-column: 1 / -1;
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

.danger-zone {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-top: 18px;
  padding-top: 14px;
  border-top: 1px solid var(--border);
}

.danger-zone p {
  margin: 0;
}

.danger-zone button {
  flex: none;
  padding: 6px 12px;
  border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border));
  border-radius: 8px;
  color: var(--danger);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.danger-zone button:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}

.confirm {
  margin-top: 16px;
  padding: 14px 16px;
  border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border));
  border-radius: 12px;
  background: color-mix(in srgb, var(--danger) 6%, var(--surface));
  font-size: 13px;
}

.confirm p {
  margin: 6px 0 12px;
  color: var(--muted);
  line-height: 1.5;
}

@media (max-width: 760px) {
  .status-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .guide,
  .danger-zone {
    flex-direction: column;
    align-items: flex-start;
  }
}
</style>
