import { defineConfig } from "vite";
import solid from "vite-plugin-solid";
import { fileURLToPath } from "node:url";

// Monaco's package `exports` map only exposes `.js` paths, so direct imports of
// individual editor contributions (and codicon CSS) go through this alias.
const monacoEsm = fileURLToPath(new URL("./node_modules/monaco-editor/esm/vs", import.meta.url));

export default defineConfig({
  plugins: [solid()],
  resolve: {
    alias: { "monaco-esm": monacoEsm },
  },
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  build: {
    target: "es2022",
    outDir: "dist",
    emptyOutDir: true,
    chunkSizeWarningLimit: 4096,
  },
});
