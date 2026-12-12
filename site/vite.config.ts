import null3d from "@null3d/vite-plugin";
import { defineConfig } from "vite";

/**
 * The live demo builds into the VitePress output, after the documentation
 * build. The two builds share one deployment and one base path.
 */
export default defineConfig({
	base: "/tandoor/",
	// Record the list again after a scene change: `shaders record` from this folder.
	plugins: [null3d({ shaders: { list: "shader-permutations.txt" } })],
	server: {
		// The repository's packages and fonts sit above the app's folder.
		fs: { allow: [".."] },
	},
	build: {
		outDir: "../docs/.vitepress/dist",
		emptyOutDir: false,
		assetsDir: "demo-assets",
		target: "es2022",
	},
});
