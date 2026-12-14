#!/usr/bin/env node
/**
 * build-vcam-mf.js
 * Compila gui/vcam-mf/ScrcpyVirtualCamMF.cpp -> gui/vendor/ScrcpyVirtualCamMF64.dll
 * usando Visual Studio 2022 + Windows 11 SDK (sin dependencias externas, CRT estático /MT).
 */
const { execSync } = require('child_process');
const fs = require('fs');
const path = require('path');

if (process.platform !== 'win32') {
  console.log('[build-vcam-mf] Solo aplica en Windows; omitido.');
  process.exit(0);
}

const guiDir = path.resolve(__dirname, '..');
const srcDir = path.join(guiDir, 'vcam-mf');
const outDir = path.join(guiDir, 'vendor');
const cpp = path.join(srcDir, 'ScrcpyVirtualCamMF.cpp');
const def = path.join(srcDir, 'ScrcpyVirtualCamMF.def');
const outDll = path.join(outDir, 'ScrcpyVirtualCamMF64.dll');
const tmpDir = path.join(srcDir, 'build');

fs.mkdirSync(tmpDir, { recursive: true });
fs.mkdirSync(outDir, { recursive: true });

const vswhere = path.join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)',
  'Microsoft Visual Studio', 'Installer', 'vswhere.exe');
if (!fs.existsSync(vswhere)) {
  console.error('[build-vcam-mf] No se encontró vswhere.exe (Visual Studio Build Tools).');
  process.exit(1);
}

const vsPath = execSync(`"${vswhere}" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`, { encoding: 'utf8' }).trim();
const vcvars = path.join(vsPath, 'VC', 'Auxiliary', 'Build', 'vcvars64.bat');
if (!fs.existsSync(vcvars)) {
  console.error('[build-vcam-mf] No se encontró vcvars64.bat en:', vsPath);
  process.exit(1);
}

const cmd = [
  `call "${vcvars}"`,
  `cl.exe /nologo /std:c++20 /O2 /MT /EHsc /W3 /LD /D_USRDLL "${cpp}" /Fo"${tmpDir}\\\\" /Fe"${outDll}" /link /DEBUG:NONE /DEF:"${def}" /IMPLIB:"${path.join(tmpDir, 'ScrcpyVirtualCamMF64.lib')}" mfplat.lib mf.lib mfuuid.lib ole32.lib advapi32.lib shlwapi.lib user32.lib`,
].join(' && ');

console.log('[build-vcam-mf] Compilando ScrcpyVirtualCamMF64.dll...');
execSync(`cmd.exe /c "${cmd}"`, { stdio: 'inherit', cwd: srcDir });
fs.rmSync(tmpDir, { recursive: true, force: true });

const stat = fs.statSync(outDll);
console.log(`[build-vcam-mf] Listo: ${outDll} (${(stat.size / 1024).toFixed(1)} KB)`);
