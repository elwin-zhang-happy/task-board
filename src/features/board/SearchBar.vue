<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useQuery } from "@tanstack/vue-query";

import { keys } from "../../api/keys";
import { searchIssues } from "../../api/search";
import type { Issue } from "../../api/schemas";

const props = withDefaults(
  defineProps<{
    /** Tenant whose issues are searched; an empty id keeps the query idle. */
    tenantId: string;
    /** Maximum hits requested from the backend. */
    limit?: number;
  }>(),
  { limit: 20 },
);

const emit = defineEmits<{
  open: [issue: Issue];
}>();

/** Debounce before a keystroke reaches the API (`M5-01`). */
const DEBOUNCE_MS = 200;

const root = ref<HTMLElement | null>(null);
const input = ref<HTMLInputElement | null>(null);
const query = ref("");
const debounced = ref("");
const activeIndex = ref(-1);
const expanded = ref(false);
let debounceTimer: ReturnType<typeof setTimeout> | undefined;
let blurTimer: ReturnType<typeof setTimeout> | undefined;

watch(query, (value) => {
  if (debounceTimer !== undefined) {
    clearTimeout(debounceTimer);
    debounceTimer = undefined;
  }
  const trimmed = value.trim();
  if (trimmed === "") {
    debounced.value = "";
    activeIndex.value = -1;
    return;
  }
  debounceTimer = setTimeout(() => {
    debounced.value = trimmed;
  }, DEBOUNCE_MS);
});

const searchQuery = useQuery({
  queryKey: computed(() => keys.search(props.tenantId, debounced.value, props.limit)),
  queryFn: ({ signal, queryKey }) =>
    searchIssues(queryKey[2] as string, {
      limit: queryKey[3] as number,
      signal,
    }),
  enabled: computed(() => props.tenantId !== "" && debounced.value !== ""),
  retry: 1,
  retryDelay: 500,
  staleTime: 10_000,
});

const results = computed(() => searchQuery.data.value?.items ?? []);
const isSearching = computed(
  () =>
    query.value.trim() !== "" &&
    (debounced.value === "" || searchQuery.isFetching.value),
);
const isError = computed(() => searchQuery.isError.value);
const showResults = computed(() => expanded.value && query.value.trim() !== "");

// The first hit is preselected so Enter opens the best match straight away.
watch(results, () => {
  activeIndex.value = results.value.length > 0 ? 0 : -1;
});

/** Moves the arrow-key selection, wrapping at both ends. */
function moveSelection(delta: number): void {
  const count = results.value.length;
  if (count === 0) {
    return;
  }
  const current = activeIndex.value;
  activeIndex.value =
    current < 0 ? (delta > 0 ? 0 : count - 1) : (current + delta + count) % count;
}

function choose(issue: Issue): void {
  expanded.value = false;
  query.value = "";
  debounced.value = "";
  activeIndex.value = -1;
  input.value?.blur();
  emit("open", issue);
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === "ArrowDown") {
    event.preventDefault();
    moveSelection(1);
    return;
  }
  if (event.key === "ArrowUp") {
    event.preventDefault();
    moveSelection(-1);
    return;
  }
  if (event.key === "Enter") {
    const hit = results.value[activeIndex.value];
    if (hit) {
      event.preventDefault();
      choose(hit.issue);
    }
    return;
  }
  if (event.key === "Escape") {
    event.preventDefault();
    close();
  }
}

/** Collapses the result list without clearing the text. */
function collapse(): void {
  expanded.value = false;
}

/** Esc exits search: clears the text, closes results, and returns focus. */
function close(): void {
  expanded.value = false;
  query.value = "";
  debounced.value = "";
  activeIndex.value = -1;
  input.value?.blur();
}

/** Focuses the input; used by the `/` shortcut. */
function focus(): void {
  expanded.value = true;
  input.value?.focus();
  input.value?.select();
}

/** Hides results when the pointer lands outside this component. */
function onPointerDown(event: PointerEvent): void {
  if (!root.value?.contains(event.target as Node | null)) {
    collapse();
  }
}

/** Delays the close so a click on a result is not swallowed by the blur. */
function onBlur(): void {
  if (blurTimer !== undefined) {
    clearTimeout(blurTimer);
  }
  blurTimer = setTimeout(() => {
    if (!root.value?.contains(document.activeElement)) {
      collapse();
    }
  }, 0);
}

onMounted(() => {
  document.addEventListener("pointerdown", onPointerDown);
});

onBeforeUnmount(() => {
  document.removeEventListener("pointerdown", onPointerDown);
  if (debounceTimer !== undefined) {
    clearTimeout(debounceTimer);
  }
  if (blurTimer !== undefined) {
    clearTimeout(blurTimer);
  }
});

defineExpose({ focus, close });
</script>

<template>
  <div ref="root" class="search">
    <input
      ref="input"
      v-model="query"
      type="search"
      class="search-input"
      placeholder="搜索任务（/）"
      aria-label="搜索任务"
      role="combobox"
      aria-autocomplete="list"
      aria-controls="search-results"
      :aria-expanded="showResults"
      :aria-activedescendant="
        showResults && activeIndex >= 0 ? `search-result-${activeIndex}` : undefined
      "
      autocomplete="off"
      spellcheck="false"
      @keydown="onKeydown"
      @focus="expanded = true"
      @blur="onBlur"
    />

    <ul v-if="showResults" id="search-results" class="results" role="listbox" aria-label="搜索结果">
      <li v-if="isSearching" class="status" role="presentation">搜索中…</li>
      <li v-else-if="isError" class="status error" role="presentation">搜索失败，请稍后重试</li>
      <li v-else-if="results.length === 0" class="status" role="presentation">没有匹配的任务</li>
      <template v-else>
        <li
          v-for="(hit, index) in results"
          :id="`search-result-${index}`"
          :key="hit.issue.id"
          class="result"
          role="option"
          :aria-selected="index === activeIndex"
        >
          <!--
            `snippet` is `<mark>`-wrapped HTML produced by the backend, which
            escapes the issue text first; it is safe to render as HTML.
          -->
          <button
            type="button"
            :class="{ active: index === activeIndex }"
            @mousedown.prevent
            @mouseenter="activeIndex = index"
            @click="choose(hit.issue)"
          >
            <span class="result-title">#{{ hit.issue.number }} {{ hit.issue.title }}</span>
            <span class="result-snippet" v-html="hit.snippet" />
          </button>
        </li>
      </template>
    </ul>
  </div>
</template>

<style scoped>
.search {
  position: relative;
  flex: 1;
  max-width: 420px;
}

.search-input {
  width: 100%;
  padding: 7px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  background: var(--surface);
  font: inherit;
  font-size: 13px;
}

.search-input:focus {
  border-color: var(--accent);
  outline: none;
}

.results {
  position: absolute;
  z-index: 20;
  top: calc(100% + 6px);
  right: 0;
  left: 0;
  max-height: 360px;
  margin: 0;
  padding: 4px;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface);
  box-shadow: 0 12px 28px rgb(15 23 42 / 18%);
  list-style: none;
}

.status {
  padding: 10px;
  color: var(--muted);
  font-size: 13px;
}

.status.error {
  color: var(--danger);
}

.result button {
  display: grid;
  gap: 3px;
  width: 100%;
  padding: 8px 10px;
  border: 0;
  border-radius: 7px;
  color: inherit;
  background: transparent;
  cursor: pointer;
  font: inherit;
  text-align: left;
}

.result button.active {
  background: var(--surface-soft);
}

.result-title {
  color: var(--text);
  font-size: 13px;
  font-weight: 600;
}

.result-snippet {
  overflow: hidden;
  color: var(--muted);
  font-size: 12px;
  line-height: 1.4;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.result-snippet :deep(mark) {
  border-radius: 3px;
  color: var(--text);
  background: color-mix(in srgb, var(--accent) 22%, transparent);
}
</style>
