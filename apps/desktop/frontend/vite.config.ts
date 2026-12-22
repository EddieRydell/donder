import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { bindingMetadata } from "./bindingMetadata.mjs";

export default defineConfig(({ mode }) => ({
  define: { __DONDER_BINDINGS__: JSON.stringify((bindingMetadata as () => unknown)()) },
  base: mode === "browser" ? "/editor-app/" : "/",
  resolve: {
    alias: {
      "#host": decodeURIComponent(
        new URL(mode === "browser" ? "./src/host/browser.ts" : "./src/host/desktop.ts", import.meta.url).pathname
      ).replace(/^\/([a-z]:)/i, "$1")
    }
  },
  plugins: [react()],
  clearScreen: false,
  build: {
    // The oldest webviews Donder supports: WKWebView on macOS 11 (Safari 14) and WebView2 on Windows.
    target: ["safari14", "chrome105"],
    // Monaco is bundled with the app, which loads it from disk.
    chunkSizeWarningLimit: 5000
  },
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1"
  },
  envPrefix: ["VITE_", "TAURI_"]
}));
