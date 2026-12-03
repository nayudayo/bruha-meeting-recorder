import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { defineConfig, type Plugin } from "vitest/config";

const root = import.meta.dirname;

// A content script is a classic script (no imports), the service worker is an ES module, so they
// are two builds into one `dist/`: `vite build --mode content` then `--mode background`.
function emitManifest(): Plugin {
  return {
    name: "emit-manifest",
    generateBundle() {
      this.emitFile({
        type: "asset",
        fileName: "manifest.json",
        source: readFileSync(resolve(root, "manifest.json"), "utf8"),
      });
      for (const file of readdirSync(resolve(root, "icons"))) {
        this.emitFile({
          type: "asset",
          fileName: `icons/${file}`,
          source: readFileSync(resolve(root, "icons", file)),
        });
      }
    },
  };
}

export default defineConfig(({ mode }) => {
  const isContent = mode === "content";
  const isBackground = mode === "background";
  return {
    plugins: isBackground ? [emitManifest()] : [],
    build: {
      outDir: "dist",
      emptyOutDir: isContent,
      target: "es2022",
      sourcemap: false,
      lib:
        isContent || isBackground
          ? {
              entry: resolve(
                root,
                isContent ? "src/content.ts" : "src/background.ts",
              ),
              formats: [isContent ? "iife" : "es"],
              name: "BruhaRecorderContent",
              fileName: () => (isContent ? "content.js" : "background.js"),
            }
          : undefined,
    },
    test: {
      environment: "jsdom",
      include: ["src/**/*.test.ts"],
    },
  };
});
