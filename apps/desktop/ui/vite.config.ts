import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri loads the built assets from `dist/` through its custom protocol,
// so no dev server is required for production builds.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    sourcemap: false,
  },
});
