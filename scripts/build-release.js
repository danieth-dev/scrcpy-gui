/**
 * build-release.js
 * Sincroniza la UI y ejecuta `tauri build` limpiando rutas locales del equipo
 * (`--remap-path-prefix`) para que el binario `.exe` no incruste rutas de usuario.
 */
const { spawnSync } = require('child_process');
const os = require('os');
const path = require('path');

const root = path.join(__dirname, '..');
const home = os.homedir();
const cargoHome = process.env.CARGO_HOME || path.join(home, '.cargo');
const rustupHome = process.env.RUSTUP_HOME || path.join(home, '.rustup');

const remaps = [
  `${cargoHome}=/cargo`,
  `${rustupHome}=/rustup`,
  `${home}=/home`,
  `${root}=/app`,
];

const existingFlags = (process.env.RUSTFLAGS || '').trim();
const remapFlags = remaps.map((r) => `--remap-path-prefix=${r}`).join(' ');
const rustflags = existingFlags ? `${existingFlags} ${remapFlags}` : remapFlags;

const syncRes = spawnSync(process.execPath, [path.join(__dirname, 'sync-ui.js')], {
  cwd: root,
  stdio: 'inherit',
});
if (syncRes.status !== 0) process.exit(syncRes.status ?? 1);

const tauriBin = path.join(
  root,
  'node_modules',
  '.bin',
  process.platform === 'win32' ? 'tauri.cmd' : 'tauri'
);

const extraArgs = process.argv.slice(2);
if (process.platform === 'linux' && !extraArgs.includes('--config') && !extraArgs.includes('-c')) {
  extraArgs.push('--config', 'src-tauri/tauri.linux.conf.json');
}
const buildRes = spawnSync(tauriBin, ['build', ...extraArgs], {
  cwd: root,
  stdio: 'inherit',
  shell: process.platform === 'win32',
  env: {
    ...process.env,
    RUSTFLAGS: rustflags,
  },
});

process.exit(buildRes.status ?? 1);
