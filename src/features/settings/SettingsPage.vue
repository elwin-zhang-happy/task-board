<script setup lang="ts">
import { computed, ref, watch } from "vue";

import type { CreateAgentInput } from "../../api/agents";
import type { Agent, ProbeResult, TestResult } from "../../api/schemas";
import { errorMessage, isApiError } from "../../api/errors";
import { isSyncUiEnabled } from "../sync/useSync";
import SyncSettings from "../sync/SyncSettings.vue";
import { useAgents } from "./useAgents";

const emit = defineEmits<{ close: [] }>();

// The sync card is a development preview until M5 completes the network loop.
const syncUiEnabled = isSyncUiEnabled();

const { isPending, isRefetching, banner, agents, create, update, remove, probe, test } =
  useAgents();

interface AgentDraft {
  id: string | null;
  name: string;
  runtime: string;
  model: string;
  repo_path: string;
  permission_mode: string;
  max_turns: string;
  timeout_secs: string;
  concurrency: string;
  max_budget_usd: string;
  cli_path: string;
  enabled: boolean;
}

const PERMISSION_MODES = [
  { value: "acceptEdits", label: "acceptEdits（自动批准文件编辑）" },
  { value: "plan", label: "plan（只读分析）" },
  { value: "dontAsk", label: "dontAsk（仅预授权工具）" },
] as const;

const FIELD_ERRORS: Record<string, string> = {
  required: "必填",
  too_long: "过长",
  invalid: "格式不正确",
  not_nullable: "不能为空",
  not_found: "路径不存在",
  not_a_directory: "不是目录",
  not_a_git_repo: "不是 git 仓库",
  not_a_file: "不是文件",
  unsupported: "暂不支持",
};

const PROBE_ERRORS: Record<string, string> = {
  not_found: "未找到 CLI",
  spawn_failed: "无法启动 CLI",
  exit_status: "CLI 返回非零退出码",
  timeout: "探测超时（3 秒）",
};

const TEST_ERRORS: Record<string, string> = {
  cli_not_found: "未找到 CLI",
  repo_unavailable: "仓库路径不可用",
  spawn_failed: "无法启动 CLI",
  timeout: "测试超时（120 秒）",
  exit_status: "CLI 返回非零退出码",
  cli_error: "CLI 报告错误",
  invalid_output: "无法解析 CLI 输出",
};

function emptyDraft(): AgentDraft {
  return {
    id: null,
    name: "",
    runtime: "claude-code",
    model: "",
    repo_path: "",
    permission_mode: "acceptEdits",
    max_turns: "",
    timeout_secs: "1800",
    concurrency: "1",
    max_budget_usd: "",
    cli_path: "",
    enabled: false,
  };
}

function draftFrom(agent: Agent): AgentDraft {
  return {
    id: agent.id,
    name: agent.name,
    runtime: agent.runtime,
    model: agent.model ?? "",
    repo_path: agent.repo_path,
    permission_mode: agent.permission_mode,
    max_turns: agent.max_turns === null ? "" : String(agent.max_turns),
    timeout_secs: String(agent.timeout_secs),
    concurrency: String(agent.concurrency),
    max_budget_usd: agent.max_budget_usd === null ? "" : String(agent.max_budget_usd),
    cli_path: agent.cli_path ?? "",
    enabled: agent.enabled,
  };
}

const draft = ref<AgentDraft | null>(null);
const fieldErrors = ref<Record<string, string>>({});
const actionError = ref("");
const notice = ref("");
const saving = ref(false);
const probing = ref(false);
const testing = ref(false);
const deleting = ref(false);
const probeResult = ref<ProbeResult | null>(null);
const testResult = ref<TestResult | null>(null);
const testConfirm = ref(false);
const deleteConfirm = ref(false);
const riskConfirmed = ref(false);

const selectedAgent = computed(
  () => agents.value.find((agent) => agent.id === draft.value?.id) ?? null,
);
const isNew = computed(() => draft.value !== null && draft.value.id === null);

/**
 * A first enable (new agent, or a disabled one) needs the safety confirmation
 * from `FR-AG-05` before it can be saved.
 */
const needsRiskConfirm = computed(() => {
  if (!draft.value?.enabled || riskConfirmed.value) {
    return false;
  }
  return isNew.value || selectedAgent.value?.enabled === false;
});

const probeStatus = computed(() => {
  if (!draft.value?.id) {
    return "保存后可探测 CLI。";
  }
  if (probing.value) {
    return "探测中…";
  }
  const result = probeResult.value;
  if (!result) {
    return "尚未探测。";
  }
  if (result.installed) {
    const version = result.version ? ` · 版本 ${result.version}` : "";
    const path = result.path ? ` · ${result.path}` : "";
    return `已安装${version}${path}`;
  }
  const reason = PROBE_ERRORS[result.error ?? ""] ?? result.error ?? "未知原因";
  return `不可用：${reason}。运行入口已禁用。`;
});

function fieldError(name: string): string {
  const code = fieldErrors.value[name];
  if (!code) {
    return "";
  }
  return FIELD_ERRORS[code] ?? code;
}

function resetTransient(): void {
  fieldErrors.value = {};
  actionError.value = "";
  notice.value = "";
  probeResult.value = null;
  testResult.value = null;
  testConfirm.value = false;
  deleteConfirm.value = false;
  riskConfirmed.value = false;
}

function select(agent: Agent): void {
  draft.value = draftFrom(agent);
  resetTransient();
  void runProbe(agent.id);
}

function startNew(): void {
  draft.value = emptyDraft();
  resetTransient();
}

// Start with the first configuration so its probe result is visible without
// another click; a draft the user is editing is never replaced.
watch(
  agents,
  (list) => {
    if (!draft.value && list.length > 0) {
      select(list[0]);
    }
  },
  { immediate: true },
);

watch(
  () => draft.value?.enabled,
  (enabled) => {
    if (!enabled) {
      riskConfirmed.value = false;
    }
  },
);

async function runProbe(id: string | null | undefined = draft.value?.id): Promise<void> {
  if (!id) {
    return;
  }
  probing.value = true;
  actionError.value = "";
  try {
    const result = await probe(id);
    if (draft.value?.id === id) {
      probeResult.value = result;
      // The backend persists the resolved path; mirror it so the field shows
      // where the CLI was found even when the user left it empty.
      if (result.installed && result.path && draft.value.cli_path.trim() === "") {
        draft.value.cli_path = result.path;
      }
    }
  } catch (error) {
    actionError.value = `探测失败：${errorMessage(error)}`;
  } finally {
    probing.value = false;
  }
}

async function runTest(): Promise<void> {
  const id = draft.value?.id;
  if (!id) {
    return;
  }
  testConfirm.value = false;
  testResult.value = null;
  testing.value = true;
  actionError.value = "";
  try {
    const result = await test(id);
    if (draft.value?.id === id) {
      testResult.value = result;
    }
  } catch (error) {
    actionError.value = `测试连接失败：${errorMessage(error)}`;
  } finally {
    testing.value = false;
  }
}

/** Parses an optional numeric field; empty means "no limit". */
function parseOptionalNumber(
  raw: string | number,
  field: string,
): number | null | undefined {
  // `v-model` on a number input yields a number; normalize both shapes.
  const trimmed = String(raw).trim();
  if (trimmed === "") {
    return null;
  }
  const value = Number(trimmed);
  if (!Number.isFinite(value)) {
    fieldErrors.value[field] = "invalid";
    return undefined;
  }
  return value;
}

/** Parses a required numeric field. */
function parseRequiredNumber(raw: string | number, field: string): number | undefined {
  const trimmed = String(raw).trim();
  if (trimmed === "") {
    fieldErrors.value[field] = "required";
    return undefined;
  }
  const value = Number(trimmed);
  if (!Number.isFinite(value)) {
    fieldErrors.value[field] = "invalid";
    return undefined;
  }
  return value;
}

function buildPayload(): CreateAgentInput | null {
  if (!draft.value) {
    return null;
  }
  fieldErrors.value = {};

  const maxTurns = parseOptionalNumber(draft.value.max_turns, "max_turns");
  const timeoutSecs = parseRequiredNumber(draft.value.timeout_secs, "timeout_secs");
  const concurrency = parseRequiredNumber(draft.value.concurrency, "concurrency");
  const maxBudget = parseOptionalNumber(draft.value.max_budget_usd, "max_budget_usd");
  if (
    maxTurns === undefined ||
    timeoutSecs === undefined ||
    concurrency === undefined ||
    maxBudget === undefined
  ) {
    return null;
  }

  const model = draft.value.model.trim();
  const cliPath = draft.value.cli_path.trim();
  return {
    name: draft.value.name.trim(),
    runtime: draft.value.runtime,
    model: model === "" ? null : model,
    repo_path: draft.value.repo_path.trim(),
    permission_mode: draft.value.permission_mode,
    max_turns: maxTurns,
    timeout_secs: timeoutSecs,
    concurrency,
    max_budget_usd: maxBudget,
    cli_path: cliPath === "" ? null : cliPath,
    enabled: draft.value.enabled,
  };
}

async function save(): Promise<void> {
  if (saving.value || needsRiskConfirm.value) {
    return;
  }
  const payload = buildPayload();
  if (!payload || !draft.value) {
    return;
  }
  const editingId = draft.value.id;

  saving.value = true;
  actionError.value = "";
  notice.value = "";
  try {
    const saved = editingId ? await update(editingId, payload) : await create(payload);
    // Never replace a different agent the user selected while the save ran.
    if (draft.value?.id !== editingId) {
      return;
    }
    draft.value = draftFrom(saved);
    // The server created the row; the first probe now has an id to work with.
    resetTransient();
    // The saved state already passed the confirmation, so do not ask again.
    riskConfirmed.value = saved.enabled;
    notice.value = "已保存";
    void runProbe(saved.id);
  } catch (error) {
    if (isApiError(error)) {
      fieldErrors.value = { ...error.fields };
      actionError.value =
        Object.keys(error.fields).length > 0
          ? "请检查表单中的字段。"
          : error.message;
    } else {
      actionError.value = `保存失败：${errorMessage(error)}`;
    }
  } finally {
    saving.value = false;
  }
}

async function confirmDelete(): Promise<void> {
  const id = draft.value?.id;
  if (!id) {
    return;
  }
  deleting.value = true;
  actionError.value = "";
  try {
    await remove(id);
    deleteConfirm.value = false;
    if (draft.value?.id !== id) {
      return;
    }
    draft.value = null;
    if (agents.value.length > 0) {
      // Selecting a neighbour clears transient state, so announce after it.
      select(agents.value[0]);
    }
    notice.value = "已删除";
  } catch (error) {
    deleteConfirm.value = false;
    actionError.value =
      isApiError(error) && error.code === "agent_has_active_runs"
        ? "该智能体仍有排队或运行中的任务，无法删除。"
        : `删除失败：${errorMessage(error)}`;
  } finally {
    deleting.value = false;
  }
}
</script>

<template>
  <div class="settings-page">
    <header class="toolbar">
      <button type="button" class="back" @click="emit('close')">← 返回看板</button>
      <h1>智能体设置</h1>
      <span v-if="isRefetching" class="muted">同步中…</span>
      <button type="button" class="primary" data-test="agent-new" @click="startNew">
        新建智能体
      </button>
    </header>

    <div class="settings-body">
      <aside class="agent-list" aria-label="智能体列表">
        <p v-if="isPending" class="muted list-note">加载中…</p>
        <p v-else-if="banner" class="muted list-note">配置加载失败。</p>
        <p v-else-if="agents.length === 0" class="muted list-note">
          还没有智能体配置。新建一个，把它指向本机的 git 仓库。
        </p>
        <button
          v-for="agent in agents"
          :key="agent.id"
          type="button"
          class="agent-row"
          :class="{ active: agent.id === draft?.id }"
          :aria-current="agent.id === draft?.id ? 'true' : undefined"
          @click="select(agent)"
        >
          <span class="agent-name">{{ agent.name }}</span>
          <span class="agent-meta">
            {{ agent.enabled ? "已启用" : "已停用" }} · {{ agent.permission_mode }}
          </span>
        </button>
      </aside>

      <section class="editor">
        <div v-if="banner" class="banner" role="alert">{{ banner }}</div>
        <div v-if="actionError" class="action-error" role="alert">
          <span>{{ actionError }}</span>
          <button type="button" class="dismiss" aria-label="关闭提示" @click="actionError = ''">×</button>
        </div>
        <div v-if="notice" class="notice" role="status">{{ notice }}</div>

        <div v-if="!draft" class="empty">
          <p>从左侧选择一个智能体，或点击「新建智能体」。</p>
          <p class="muted">
            智能体会在配置的 git 仓库里读写文件并执行命令；运行前请确认风险。
          </p>
        </div>

        <form v-else class="agent-form" data-test="agent-form" @submit.prevent="save">
          <div class="form-head">
            <h2>{{ isNew ? "新建智能体" : "编辑智能体" }}</h2>
            <span v-if="draft.id" class="muted">ID {{ draft.id }}</span>
          </div>

          <label class="field">
            <span>名称</span>
            <input
              v-model="draft.name"
              data-test="agent-name"
              type="text"
              maxlength="80"
              required
            />
            <span v-if="fieldError('name')" class="field-error">{{ fieldError("name") }}</span>
          </label>

          <label class="field">
            <span>运行时</span>
            <input :value="draft.runtime" type="text" disabled />
            <span class="hint">本期固定为 claude-code。</span>
          </label>

          <label class="field">
            <span>仓库路径</span>
            <input
              v-model="draft.repo_path"
              data-test="agent-repo"
              type="text"
              placeholder="/绝对/路径/到/git/仓库"
              required
            />
            <span class="hint">必须存在且是 git 仓库；保存时会校验。</span>
            <span v-if="fieldError('repo_path')" class="field-error">
              {{ fieldError("repo_path") }}
            </span>
          </label>

          <label class="field">
            <span>模型（可选）</span>
            <input v-model="draft.model" data-test="agent-model" type="text" placeholder="留空使用 CLI 默认模型" />
            <span v-if="fieldError('model')" class="field-error">{{ fieldError("model") }}</span>
          </label>

          <label class="field">
            <span>权限模式</span>
            <select v-model="draft.permission_mode" data-test="agent-permission">
              <option v-for="mode in PERMISSION_MODES" :key="mode.value" :value="mode.value">
                {{ mode.label }}
              </option>
            </select>
            <span v-if="fieldError('permission_mode')" class="field-error">
              {{ fieldError("permission_mode") }}
            </span>
          </label>

          <div class="grid">
            <label class="field">
              <span>最大轮次（可选）</span>
              <input v-model="draft.max_turns" data-test="agent-max-turns" type="number" min="1" max="1000" placeholder="不设上限" />
              <span v-if="fieldError('max_turns')" class="field-error">
                {{ fieldError("max_turns") }}
              </span>
            </label>

            <label class="field">
              <span>超时（秒）</span>
              <input v-model="draft.timeout_secs" data-test="agent-timeout" type="number" min="1" max="86400" required />
              <span v-if="fieldError('timeout_secs')" class="field-error">
                {{ fieldError("timeout_secs") }}
              </span>
            </label>

            <label class="field">
              <span>并发上限</span>
              <select v-model="draft.concurrency" data-test="agent-concurrency">
                <option v-for="value in [1, 2, 3, 4]" :key="value" :value="String(value)">
                  {{ value }}
                </option>
              </select>
              <span v-if="fieldError('concurrency')" class="field-error">
                {{ fieldError("concurrency") }}
              </span>
            </label>

            <label class="field">
              <span>单次预算上限（USD，可选）</span>
              <input
                v-model="draft.max_budget_usd"
                data-test="agent-budget"
                type="number"
                min="0.01"
                step="0.01"
                placeholder="不设上限"
              />
              <span class="hint">留空表示不设上限。</span>
              <span v-if="fieldError('max_budget_usd')" class="field-error">
                {{ fieldError("max_budget_usd") }}
              </span>
            </label>
          </div>

          <label class="field">
            <span>CLI 路径（可选）</span>
            <input
              v-model="draft.cli_path"
              data-test="agent-cli"
              type="text"
              placeholder="留空自动探测 PATH 与常见安装位置"
            />
            <span class="hint">从 GUI 启动时 PATH 很窄，探测成功后会把绝对路径保存在这里。</span>
            <span v-if="fieldError('cli_path')" class="field-error">{{ fieldError("cli_path") }}</span>
          </label>

          <label class="checkbox">
            <input v-model="draft.enabled" data-test="agent-enabled" type="checkbox" />
            <span>启用执行（允许用这个智能体触发运行）</span>
          </label>

          <div v-if="needsRiskConfirm" class="risk-confirm" role="alert">
            <p>
              启用后，智能体可以在仓库中读写文件并执行命令。请确认你信任这个本机执行环境，并了解其中的风险。
            </p>
            <button type="button" class="primary" data-test="confirm-risk" @click="riskConfirmed = true">
              我了解风险，确认启用
            </button>
          </div>

          <div class="actions">
            <button type="submit" class="primary" data-test="agent-save" :disabled="saving || needsRiskConfirm">
              {{ saving ? "保存中…" : "保存" }}
            </button>
            <button
              type="button"
              data-test="agent-probe"
              :disabled="probing || !draft.id"
              @click="runProbe()"
            >
              {{ probing ? "探测中…" : "探测 CLI" }}
            </button>
            <button
              type="button"
              data-test="agent-test"
              :disabled="testing || !draft.id"
              @click="testConfirm = true"
            >
              测试连接…
            </button>
            <button
              v-if="draft.id"
              type="button"
              class="danger"
              data-test="agent-delete"
              :disabled="deleting"
              @click="deleteConfirm = true"
            >
              删除
            </button>
          </div>
        </form>

        <template v-if="draft">
          <section class="panel" aria-live="polite">
            <h3>CLI 探测</h3>
            <p class="probe-status" :class="{ bad: probeResult && !probeResult.installed }">
              {{ probeStatus }}
            </p>
            <p class="muted small">只执行 claude --version（3 秒超时），不判断登录状态。</p>
          </section>

          <section v-if="testConfirm" class="panel warning" role="alert">
            <h3>确认测试连接？</h3>
            <p>
              测试会执行一次最小调用（--max-turns 1 --max-budget-usd 0.01），可能产生少量费用。
            </p>
            <div class="actions">
              <button type="button" class="primary" data-test="confirm-test" :disabled="testing" @click="runTest">
                {{ testing ? "测试中…" : "确认测试" }}
              </button>
              <button type="button" :disabled="testing" @click="testConfirm = false">取消</button>
            </div>
          </section>

          <section v-if="testResult" class="panel" aria-live="polite">
            <h3>连接测试结果</h3>
            <p v-if="testResult.ok" class="test-ok">
              连接成功<template v-if="testResult.cost_usd !== null"> · 花费 ${{ testResult.cost_usd.toFixed(4) }}</template
              ><template v-if="testResult.duration_ms !== null"> · {{ testResult.duration_ms }} ms</template>
            </p>
            <p v-else class="test-bad">
              连接失败：{{ TEST_ERRORS[testResult.error ?? ""] ?? testResult.error ?? "未知原因" }}
            </p>
            <pre v-if="testResult.output" class="output">{{ testResult.output }}</pre>
          </section>

          <section v-if="deleteConfirm" class="panel warning" role="alert">
            <h3>确认删除「{{ draft.name }}」？</h3>
            <p>删除后不能恢复；有排队或运行中的任务时会被拒绝。</p>
            <div class="actions">
              <button type="button" class="danger" data-test="confirm-delete" :disabled="deleting" @click="confirmDelete">
                {{ deleting ? "删除中…" : "确认删除" }}
              </button>
              <button type="button" :disabled="deleting" @click="deleteConfirm = false">取消</button>
            </div>
          </section>
        </template>

        <SyncSettings v-if="syncUiEnabled" />
      </section>
    </div>
  </div>
</template>

<style scoped>
.settings-page {
  display: flex;
  flex-direction: column;
  height: 100vh;
  min-height: 0;
  background: var(--page);
}

.toolbar {
  display: flex;
  flex: none;
  align-items: center;
  gap: 16px;
  padding: 14px 20px;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
}

h1 {
  margin: 0;
  color: var(--text);
  font-size: 18px;
  letter-spacing: -0.02em;
}

.toolbar .primary {
  margin-left: auto;
}

.back {
  padding: 5px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  cursor: pointer;
  font: inherit;
  font-size: 12px;
}

.muted {
  color: var(--muted);
}

.small {
  font-size: 12px;
}

.settings-body {
  display: flex;
  flex: 1;
  min-height: 0;
}

.agent-list {
  display: flex;
  flex: 0 0 260px;
  flex-direction: column;
  gap: 6px;
  padding: 14px 12px;
  overflow-y: auto;
  border-right: 1px solid var(--border);
  background: var(--surface-soft);
}

.list-note {
  margin: 0;
  padding: 8px;
  font-size: 12px;
  line-height: 1.6;
}

.agent-row {
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 9px 12px;
  border: 1px solid transparent;
  border-radius: 10px;
  color: var(--text);
  background: transparent;
  cursor: pointer;
  font: inherit;
  text-align: left;
}

.agent-row:hover {
  background: var(--surface);
}

.agent-row.active {
  border-color: var(--accent);
  background: var(--surface);
}

.agent-name {
  font-size: 13px;
  font-weight: 600;
}

.agent-meta {
  color: var(--muted);
  font-size: 11px;
}

.editor {
  flex: 1;
  min-width: 0;
  padding: 18px 22px 40px;
  overflow-y: auto;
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
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 14px;
  padding: 8px 14px;
  border: 1px solid var(--border);
  border-radius: 10px;
  color: var(--danger);
  background: var(--surface);
  font-size: 13px;
}

.dismiss {
  padding: 0 6px;
  border: 0;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-size: 16px;
  line-height: 1;
}

.notice {
  margin-bottom: 14px;
  padding: 8px 14px;
  border-radius: 10px;
  color: var(--text);
  background: color-mix(in srgb, var(--accent) 10%, var(--surface));
  font-size: 13px;
}

.empty {
  max-width: 520px;
  padding: 24px;
  border: 1px dashed var(--border);
  border-radius: 16px;
  background: var(--surface);
  font-size: 14px;
  line-height: 1.7;
}

.empty p {
  margin: 0 0 8px;
}

.agent-form,
.panel {
  max-width: 720px;
  margin-bottom: 18px;
  padding: 18px 20px;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface);
}

.form-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 14px;
}

h2 {
  margin: 0;
  font-size: 16px;
}

h3 {
  margin: 0 0 8px;
  font-size: 14px;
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

.field input,
.field select {
  padding: 7px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface-soft);
  font: inherit;
  font-size: 13px;
}

.field input:disabled {
  color: var(--muted);
  background: var(--page);
}

.hint {
  color: var(--muted);
  font-size: 11px;
  line-height: 1.5;
}

.field-error {
  color: var(--danger);
  font-size: 11px;
}

.grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 0 16px;
}

.checkbox {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 4px 0 12px;
  font-size: 13px;
}

.risk-confirm {
  margin-bottom: 14px;
  padding: 12px 14px;
  border: 1px solid var(--danger);
  border-radius: 10px;
  color: var(--text);
  background: var(--danger-soft);
  font-size: 13px;
  line-height: 1.6;
}

.risk-confirm p {
  margin: 0 0 10px;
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

.actions .danger,
button.danger {
  border-color: var(--danger);
  color: var(--danger);
  background: var(--surface);
}

.panel.warning {
  border-color: var(--danger);
}

.probe-status {
  margin: 0 0 6px;
  font-size: 13px;
  overflow-wrap: anywhere;
}

.probe-status.bad {
  color: var(--danger);
}

.test-ok {
  color: #15803d;
  font-size: 13px;
}

.test-bad {
  color: var(--danger);
  font-size: 13px;
}

.output {
  margin: 10px 0 0;
  padding: 10px 12px;
  overflow-x: auto;
  border-radius: 8px;
  background: var(--surface-soft);
  font-size: 12px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

@media (max-width: 760px) {
  .settings-body {
    flex-direction: column;
  }

  .agent-list {
    flex: none;
    max-height: 180px;
    border-right: 0;
    border-bottom: 1px solid var(--border);
  }

  .grid {
    grid-template-columns: 1fr;
  }
}
</style>
