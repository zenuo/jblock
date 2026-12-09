import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// https://vitejs.dev/config/
// VITE_BASE is set in GitHub Actions Pages builds (e.g. "/jblock/").
export default defineConfig({
  base: process.env.VITE_BASE || "/",
  plugins: [react()],
  // Workers are module workers; the heap worker picks its wasm build with a
  // dynamic import (feat-095), which needs code splitting, i.e. ES output.
  worker: {
    format: "es",
  },
  server: {
    host: true,
    port: 5173,
  },
});
