/**
 * build-portable.js
 * Empaqueta una versión portable de scrcpy GUI que no requiere instalación:
 * basta descomprimir el .zip en cualquier carpeta y dar doble clic a `scrcpy-gui.exe`.
 *
 * Uso:
 *   npm run build:portable
 *   node scripts/build-portable.js --skip-build   (reutiliza el .exe ya compilado)
 */
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const root = path.join(__dirname, '..');
const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
const version = pkg.version;
const skipBuild = process.argv.includes('--skip-build');

if (!skipBuild) {
  const res = spawnSync(
    process.execPath,
    [path.join(__dirname, 'build-release.js'), '--no-bundle'],
    { cwd: root, stdio: 'inherit' }
  );
  if (res.status !== 0) process.exit(res.status ?? 1);
}

const exeSrc = path.join(root, 'src-tauri', 'target', 'release', 'scrcpy-gui.exe');
const scrcpyDir = path.join(root, 'vendor', 'scrcpy');
if (!fs.existsSync(exeSrc)) {
  console.error('[build-portable] No se encontró:', exeSrc);
  process.exit(1);
}
if (!fs.existsSync(path.join(scrcpyDir, 'scrcpy.exe'))) {
  console.error('[build-portable] Falta vendor/scrcpy/scrcpy.exe. Ejecuta primero npm run vendor:sync.');
  process.exit(1);
}

const distDir = path.join(root, 'dist');
const portableDir = path.join(distDir, 'scrcpy-gui-portable');
const zipPath = path.join(distDir, `scrcpy-gui_${version}_win64-portable.zip`);

fs.rmSync(portableDir, { recursive: true, force: true });
fs.mkdirSync(path.join(portableDir, 'vendor', 'scrcpy'), { recursive: true });

function copyDirClean(from, to) {
  fs.mkdirSync(to, { recursive: true });
  for (const name of fs.readdirSync(from)) {
    if (name === '.gitkeep') continue;
    const a = path.join(from, name);
    const b = path.join(to, name);
    if (fs.statSync(a).isDirectory()) copyDirClean(a, b);
    else fs.copyFileSync(a, b);
  }
}

fs.copyFileSync(exeSrc, path.join(portableDir, 'scrcpy-gui.exe'));
copyDirClean(scrcpyDir, path.join(portableDir, 'vendor', 'scrcpy'));

for (const dll of ['ScrcpyVirtualCamMF64.dll', 'UnityCaptureFilter64.dll', 'UnityCaptureFilter32.dll']) {
  const src = path.join(root, 'vendor', dll);
  if (fs.existsSync(src)) {
    fs.copyFileSync(src, path.join(portableDir, 'vendor', dll));
  }
}

for (const doc of ['LICENSE', 'NOTICE', 'THIRD_PARTY_LICENSES.md']) {
  const src = path.join(root, doc);
  if (fs.existsSync(src)) {
    fs.copyFileSync(src, path.join(portableDir, doc));
  }
}

const leeme = [
  `scrcpy GUI v${version} — Edición portable (Windows 64 bits)`,
  '==========================================================',
  '',
  '1. Mantén el archivo "scrcpy-gui.exe" junto a la carpeta "vendor".',
  '2. Haz doble clic en "scrcpy-gui.exe" para abrir la app (no requiere instalación).',
  '3. Ver pantalla, Cámara en ventana y Wi-Fi QR funcionan sin permisos de Administrador.',
  '4. Si quieres usar la Cámara virtual (webcam en Zoom, Meet, Teams, Discord u OBS),',
  '   ve a Ajustes > Cámara virtual y pulsa "Instalar driver" una sola vez.',
  '   (Si después mueves esta carpeta a otro sitio, pulsa "Reparar driver".)',
  '',
  'Repositorio y actualizaciones: https://github.com/danieth-dev/scrcpy-gui',
  '',
].join('\r\n');
fs.writeFileSync(path.join(portableDir, 'LEEME.txt'), leeme, 'utf8');

if (fs.existsSync(zipPath)) fs.unlinkSync(zipPath);

const ps = spawnSync(
  'powershell.exe',
  [
    '-NoProfile',
    '-Command',
    `Compress-Archive -Path '${portableDir.replace(/'/g, "''")}\\*' -DestinationPath '${zipPath.replace(/'/g, "''")}' -Force`,
  ],
  { stdio: 'inherit' }
);
if (ps.status !== 0) process.exit(ps.status ?? 1);

const sizeMB = (fs.statSync(zipPath).size / (1024 * 1024)).toFixed(2);
console.log(`[build-portable] Carpeta portable: ${portableDir}`);
console.log(`[build-portable] Archivo ZIP:      ${zipPath} (${sizeMB} MB)`);
