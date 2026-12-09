import { defineConfig } from "vitest/config";
import vue from "@vitejs/plugin-vue";

export default defineConfig({
  plugins: [vue()],
  test: {
    environment: "happy-dom",
    pool: "vmThreads",
    include: ["src/**/*.spec.ts"],
    restoreMocks: true,
  },
});
