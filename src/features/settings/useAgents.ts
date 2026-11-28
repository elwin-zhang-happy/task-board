// Agent settings queries and write actions.
//
// Server state lives in Vue Query; the page keeps only the editable draft.

import { computed } from "vue";
import { useQuery, useQueryClient } from "@tanstack/vue-query";

import {
  createAgent as createAgentApi,
  deleteAgent as deleteAgentApi,
  listAgents,
  probeAgent as probeAgentApi,
  testAgent as testAgentApi,
  updateAgent as updateAgentApi,
  type CreateAgentInput,
  type UpdateAgentInput,
} from "../../api/agents";
import { resolveApiConfig } from "../../api/config";
import { errorMessage } from "../../api/errors";
import { keys } from "../../api/keys";
import type { Agent, ProbeResult, TestResult } from "../../api/schemas";

/** Loads and mutates this tenant's agent configurations. */
export function useAgents() {
  const queryClient = useQueryClient();

  const configQuery = useQuery({
    queryKey: ["api-config"],
    queryFn: resolveApiConfig,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  });

  const tenantId = computed(() => configQuery.data.value?.tenantId ?? "");
  const configReady = computed(() => configQuery.isSuccess.value);

  const agentsQuery = useQuery({
    queryKey: computed(() => keys.agents(tenantId.value)),
    queryFn: ({ signal }) => listAgents({ signal }),
    enabled: configReady,
    retry: 1,
    retryDelay: 500,
  });

  const agents = computed<Agent[]>(() => agentsQuery.data.value?.items ?? []);
  const isPending = computed(
    () =>
      configQuery.isPending.value ||
      (configReady.value && agentsQuery.isPending.value),
  );
  const isRefetching = computed(() => agentsQuery.isRefetching.value);
  const banner = computed(() => {
    if (configQuery.isError.value) {
      return `无法获取本地 API 配置：${errorMessage(configQuery.error.value)}`;
    }
    if (!agentsQuery.isError.value) {
      return "";
    }
    return `无法加载智能体配置：${errorMessage(agentsQuery.error.value)}`;
  });

  /** Refetches the list in the background after a write. */
  function refresh(): Promise<void> {
    return queryClient
      .invalidateQueries({ queryKey: keys.agents(tenantId.value) })
      .then(() => undefined);
  }

  async function create(input: CreateAgentInput): Promise<Agent> {
    const agent = await createAgentApi(input);
    await refresh();
    return agent;
  }

  async function update(id: string, input: UpdateAgentInput): Promise<Agent> {
    const agent = await updateAgentApi(id, input);
    await refresh();
    return agent;
  }

  async function remove(id: string): Promise<Agent> {
    const agent = await deleteAgentApi(id);
    await refresh();
    return agent;
  }

  /** Probes the CLI; the backend persists the resolved absolute path. */
  function probe(id: string): Promise<ProbeResult> {
    return probeAgentApi(id);
  }

  /** Runs the user-triggered test call; it may incur a small cost. */
  function test(id: string): Promise<TestResult> {
    return testAgentApi(id);
  }

  return {
    tenantId,
    isPending,
    isRefetching,
    banner,
    agents,
    create,
    update,
    remove,
    probe,
    test,
  };
}
