import { defineConfig } from "vite";

// 前端由 Rust 本地服务同源托管；开发时用 Vite 代理到 `linkdrop-cli --web --port 8787`。
const backend = process.env.LINKDROP_BACKEND || "http://127.0.0.1:8787";

export default defineConfig({
  base: "/",
  server: {
    host: "127.0.0.1",
    port: 5183,
    strictPort: true,
    proxy: {
      "/api": { target: backend, changeOrigin: true },
      "/d/": { target: backend, changeOrigin: true },
      "/ws": { target: backend.replace(/^http/, "ws"), ws: true },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    sourcemap: false,
    chunkSizeWarningLimit: 1200,
    assetsInlineLimit: 0,
  },
});
