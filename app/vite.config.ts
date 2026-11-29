import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: { port: 7100, strictPort: false },
  test: {
    exclude: ["**/node_modules/**", "**/dist/**", "**/._*"],
  },
});
