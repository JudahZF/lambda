import path from "node:path";
import { brotliCompressSync } from "node:zlib";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      name: "lambda-brotli",
      apply: "build",
      generateBundle: {
        order: "post",
        handler(_, bundle) {
          // The control server negotiates these variants. Desktop loads the originals.
          for (const file of Object.values(bundle)) {
            if (!/\.(?:js|css|wasm)$/.test(file.fileName)) continue;
            this.emitFile({
              type: "asset",
              fileName: `${file.fileName}.br`,
              source: brotliCompressSync(file.type === "chunk" ? file.code : file.source),
            });
          }
        },
      },
    },
  ],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  build: {
    target: "es2022",
    sourcemap: false,
    rollupOptions: {
      output: {
        // The host only caches URLs with this fingerprint as immutable.
        hashCharacters: "hex",
        entryFileNames: "assets/[name]-[hash:16].js",
        chunkFileNames: "assets/[name]-[hash:16].js",
        assetFileNames: "assets/[name]-[hash:16][extname]",
        manualChunks(id) {
          if (id.includes("node_modules/react") || id.includes("node_modules/react-dom")) {
            return "react-vendor";
          }
          if (id.includes("node_modules/@ui-sdk/")) {
            return "uisdk-vendor";
          }
          return undefined;
        },
      },
    },
  },
  test: {
    environment: "happy-dom",
    globals: true,
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
