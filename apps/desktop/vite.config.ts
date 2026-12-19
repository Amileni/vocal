import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri serves the built files; `tauri dev` uses this dev server on a fixed port.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  build: { target: "es2022", outDir: "dist" },
  test: { environment: "node", include: ["src/**/*.test.ts"] },
});
