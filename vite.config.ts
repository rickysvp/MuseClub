import { defineConfig } from "vite";

// Tauri 期望固定端口；失败即报错，避免前端跑到别的端口上而外壳连不上。
export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    target: "safari15",
    minify: "esbuild",
    sourcemap: false,
  },
});
