/**
 * sync-ui.js
 * Compila el frontend TypeScript + Svelte 5 (ui/) con Vite hacia dist-ui/
 * y copia los iconos estáticos (logo.png, logo.ico) que referencia la app.
 */
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const root = path.join(__dirname, '..');
const dist = path.join(root, 'dist-ui');
const viteCli = path.join(root, 'node_modules', 'vite', 'bin', 'vite.js');

const res = spawnSync(process.execPath, [viteCli, 'build'], {
  cwd: root,
  stdio: 'inherit',
});

if (res.status !== 0) {
  console.error('[sync-ui] Error compilando la UI con Vite.');
  process.exit(res.status ?? 1);
}

for (const asset of ['logo.png', 'logo.ico']) {
  const src = path.join(root, asset);
  const dst = path.join(dist, asset);
  if (fs.existsSync(src)) {
    fs.copyFileSync(src, dst);
    console.log(`[sync-ui] Copiado: ${asset}`);
  }
}

console.log('[sync-ui] UI compilada y sincronizada en dist-ui/.');
