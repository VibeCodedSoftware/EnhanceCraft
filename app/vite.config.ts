import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 5174, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  build: { target: "chrome120" },
});
