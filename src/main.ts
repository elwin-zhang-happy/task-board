import { createApp } from "vue";
import { createPinia } from "pinia";
import { VueQueryPlugin, QueryClient } from "@tanstack/vue-query";

import "./app.css";
import App from "./App.vue";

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
