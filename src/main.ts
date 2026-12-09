import { createApp } from "vue";
import { createPinia } from "pinia";
import { VueQueryPlugin, QueryClient } from "@tanstack/vue-query";
import { getCurrentWindow } from "@tauri-apps/api/window";

import "./app.css";
import App from "./App.vue";
import { isTauriRuntime } from "./platform/tauri";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      // The local API either answers or is down; one retry covers a restarting
      // server without making the error banner take ten seconds to appear.
      retry: 1,
      retryDelay: 500,
      staleTime: 30_000,
      refetchOnWindowFocus: false,
    },
  },
});

createApp(App)
  .use(createPinia())
  .use(VueQueryPlugin, { queryClient })
  .mount("#app");

if (isTauriRuntime()) {
  void refreshQueriesWhenFocused();
}

/**
 * Refetches every board query when the window returns to the foreground.
 *
 * The WebView is suspended while the board sits in the tray, so events from
 * that time may be delayed or missed; one refresh makes every view current.
 */
async function refreshQueriesWhenFocused(): Promise<void> {
  const window = getCurrentWindow();
  let wasFocused = await window.isFocused();
  await window.onFocusChanged(({ payload: focused }) => {
    if (focused && !wasFocused) {
      void queryClient.invalidateQueries();
    }
    wasFocused = focused;
  });
}
