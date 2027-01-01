import { fileURLToPath } from "node:url";
import { defineConfig, normalizePath } from "vite";
import { svelte, vitePreprocess } from "@sveltejs/vite-plugin-svelte";

// This frontend is also embeddable in a third-party Tauri application.
// Build it without the SvelteKit router or the product's public assets.
const local = path => fileURLToPath(new URL(path, import.meta.url));

export default defineConfig({
  root: local("./src/games"),
  base: "./",
  publicDir: false,
  // An embedder has no SvelteKit tsconfig. Keep the tab/session classes'
  // field initialization semantics identical in both builds.
  esbuild: { tsconfigRaw: { compilerOptions: { useDefineForClassFields: true } } },
  cacheDir: local("./node_modules/.vite-games"),
  resolve: { alias: { $lib: local("./src/lib") } },
  plugins: [
    svelte({ configFile: false, preprocess: vitePreprocess() }),
    {
      name: "check-document-dependencies",
      apply: "build",
      generateBundle() {
        // Check actual imports, including lazy chunks. Minification and a
        // working landing page can both conceal accidental product imports.
        let bridge = false;
        for (const key of this.getModuleIds()) {
          const id = normalizePath(key);
          bridge ||= id.endsWith("/src/lib/runtime/game-bindings.ts");
          if (/\/src\/(routes|lib\/(mechanics|factorio))\//.test(id) ||
              /\/src\/lib\/runtime\/(bindings|client|store\.svelte|games\.svelte)\.ts/.test(id) ||
              /\/node_modules\/(cytoscape|elkjs|@tauri-apps\/plugin-[^/]+)\//.test(id)) {
            this.error(`Workspace dependency in the document frontend: ${id}`);
          }
        }
        if (!bridge) this.error("Missing generated document commands");
      },
    },
  ],
  server: { host: "127.0.0.1", port: 1421, strictPort: true },
  build: { outDir: local("./game-build"), emptyOutDir: true },
});
