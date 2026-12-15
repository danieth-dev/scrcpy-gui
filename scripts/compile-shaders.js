#!/usr/bin/env node
/**
 * compile-shaders.js
 * Precompila gui/src-tauri/src/vcam/shaders/nv12_preview.hlsl a bytecode DXBC
 * (nv12_vs.cso y nv12_ps.cso) usando fxc.exe del Windows SDK para que en
 * ejecución no se necesite d3dcompiler_47.dll.
 */
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');

if (process.platform !== 'win32') {
  console.log('[compile-shaders] Solo aplica en Windows; omitido.');
  process.exit(0);
}

const shadersDir = path.resolve(__dirname, '..', 'src-tauri', 'src', 'vcam', 'shaders');
const hlsl = path.join(shadersDir, 'nv12_preview.hlsl');
const outVs = path.join(shadersDir, 'nv12_vs.cso');
const outPs = path.join(shadersDir, 'nv12_ps.cso');

const kitsBin = path.join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)', 'Windows Kits', '10', 'bin');
let fxc = null;
if (fs.existsSync(kitsBin)) {
  const vers = fs.readdirSync(kitsBin).filter((d) => /^\d+\./.test(d)).sort().reverse();
  for (const v of vers) {
    const cand = path.join(kitsBin, v, 'x64', 'fxc.exe');
    if (fs.existsSync(cand)) {
      fxc = cand;
      break;
    }
  }
}
if (!fxc) {
  console.error('[compile-shaders] No se encontró fxc.exe en Windows Kits\\10\\bin.');
  process.exit(1);
}

console.log('[compile-shaders] Usando:', fxc);
execFileSync(fxc, ['/nologo', '/O3', '/Qstrip_debug', '/Qstrip_reflect', '/T', 'vs_4_0', '/E', 'vs_main', '/Fo', outVs, hlsl], { stdio: 'inherit' });
execFileSync(fxc, ['/nologo', '/O3', '/Qstrip_debug', '/Qstrip_reflect', '/T', 'ps_4_0', '/E', 'ps_main', '/Fo', outPs, hlsl], { stdio: 'inherit' });

console.log(`[compile-shaders] nv12_vs.cso: ${fs.statSync(outVs).size} bytes`);
console.log(`[compile-shaders] nv12_ps.cso: ${fs.statSync(outPs).size} bytes`);
