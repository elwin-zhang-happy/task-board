<script setup lang="ts">
import { ref } from "vue";

import BoardPage from "./features/board/BoardPage.vue";
import SettingsPage from "./features/settings/SettingsPage.vue";

const view = ref<"board" | "settings">("board");
</script>

<template>
  <BoardPage v-if="view === 'board'" @open-settings="view = 'settings'" />
  <SettingsPage v-else @close="view = 'board'" />
</template>
