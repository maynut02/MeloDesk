import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { resolve } from "node:path";

export default defineConfig({
  root: ".",
  resolve: {
    alias: { "@": resolve("src") },
  },
  plugins: [react()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: true,
    // Vite 기본 차단 목록을 유지하고, 로컬 전용 가이드도 제공하지 않는다.
    fs: { deny: [".env", ".env.*", "*.{crt,pem}", "**/.git/**", "**/docs/design-system/**"] },
    watch: { ignored: ["**/docs/design-system/**"] },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "chrome120",
    cssTarget: "chrome120",
    modulePreload: { polyfill: false },
    minify: true,
    cssMinify: true,
    rollupOptions: {
      input: {
        index: resolve("index.html"),
        tray: resolve("tray.html"),
        mini: resolve("mini.html"),
        "mini-queue": resolve("mini-queue.html"),
      },
      output: {
        manualChunks(id) {
          if (id.includes("node_modules")) {
            if (/[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/.test(id)) {
              return "vendor-react";
            }
            if (/[\\/]node_modules[\\/]@tauri-apps[\\/]/.test(id)) {
              return "vendor-tauri";
            }
          }
          return undefined;
        },
      },
    },
  },
});
