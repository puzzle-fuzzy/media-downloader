import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";

export default defineConfig({
	root: fileURLToPath(new URL(".", import.meta.url)),
	plugins: [react()],
	server: { host: "127.0.0.1", port: 5178, strictPort: true },
	clearScreen: false,
	build: { outDir: "dist", emptyOutDir: true },
});
