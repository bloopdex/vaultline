import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    port: 5173,
    proxy: { "/api": { target: "http://127.0.0.1:18080", changeOrigin: false } },
  },
  build: {
    outDir: "dist",
    sourcemap: false,
    // Fonts and icons as files, not data: URLs (the CSP allows data: only for images).
    assetsInlineLimit: 0,
  },
  test: {
    environment: "jsdom",
    globals: true,
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["./src/test/setup.ts"],
    // Only the token file, which contrast.test.ts reads with ?raw.
    css: { include: [/styles\/index\.css/] },
    testTimeout: 15000,
  },
});
