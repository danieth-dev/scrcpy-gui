import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import path from 'node:path';

export default defineConfig({
  root: path.resolve(import.meta.dirname, 'ui'),
  base: './',
  plugins: [svelte({ configFile: path.resolve(import.meta.dirname, 'svelte.config.mjs') })],
  build: {
    outDir: path.resolve(import.meta.dirname, 'dist-ui'),
    emptyOutDir: true,
    target: 'es2022',
    minify: true,
    sourcemap: false,
  },
});
