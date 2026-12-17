import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    /* 0.0.0.0：模拟器走 10.0.2.2、真机走局域网 IP；TAURI_DEV_HOST 只用于页面 URL / HMR */
    host: true,
    hmr: host
      ? { protocol: "ws", host, port: 1421, clientPort: 1421 }
      : undefined,
    watch: { ignored: ["**/src-tauri/**", "**/_emu*.png"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    target: "es2021",
    minify: "esbuild",
    sourcemap: false,
  },
});
