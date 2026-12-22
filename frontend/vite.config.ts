// Output ./dist is served by the backend (APP_WEB_DIR). The backend auth gate
// lets /assets/* and /vendor/* through, so the login page's hashed bundles load
// without stable filenames.
//
// `--mode desktop` builds the one page the Tauri shell bundles (frontendDist);
// it loads everything else from the server.

import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { promisify } from "node:util";
import { brotliCompress } from "node:zlib";

/** Writes `<asset>.br` next to each compressible asset; the backend serves it
 *  in place of the proxy's on-the-fly compression, which does worse. */
function precompress(): Plugin {
  return {
    name: "precompress",
    async writeBundle({ dir = "dist" }, bundle) {
      const files = Object.keys(bundle).filter((f) => /\.(js|css|wasm|bin)$/.test(f));
      await Promise.all(
        files.map(async (f) => {
          const path = resolve(dir, f);
          await writeFile(`${path}.br`, await promisify(brotliCompress)(await readFile(path)));
        }),
      );
    },
  };
}

export default defineConfig(({ mode }) => {
  const desktop = mode === "desktop";
  const pages = desktop ? ["connect"] : ["index", "login"];
  return {
    plugins: [react(), tailwindcss(), !desktop && precompress()],

    server: {
      port: 5173,
      proxy: {
        "/api": "http://localhost:8080",
        "/ws": { target: "ws://localhost:8080", ws: true },
      },
    },

    build: {
      sourcemap: false,

      rollupOptions: {
        input: pages.map((page) => resolve(import.meta.dirname, `${page}.html`)),
      },
    },
  };
});
