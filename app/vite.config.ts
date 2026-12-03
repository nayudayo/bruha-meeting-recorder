import { resolve } from "node:path";
import { defineConfig } from "vite";

// Three pages, no router library: the main window (main.html, its views switch on the URL hash),
// the settings window (index.html) and the first-run consent window.
export default defineConfig({
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: {
    target: "es2022",
    rollupOptions: {
      input: {
        index: resolve(import.meta.dirname, "index.html"),
        consent: resolve(import.meta.dirname, "consent.html"),
        main: resolve(import.meta.dirname, "main.html"),
      },
    },
  },
});
