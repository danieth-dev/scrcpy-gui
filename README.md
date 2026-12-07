# scrcpy GUI

Controla tu teléfono **Android** desde tu PC (**Windows** o **Linux**) y usa su cámara como **webcam** en Zoom, Meet, Teams, Discord u OBS — **sin instalar ninguna app en el teléfono** y sin tocar la terminal.

Funciona por **cable USB** o por **Wi-Fi (escaneando un código QR)**, es gratuita, ligera (~30 MB en reposo) y se adapta automáticamente a lo que tu teléfono puede dar.

> Interfaz independiente y **no oficial** basada en [scrcpy](https://github.com/Genymobile/scrcpy) de Genymobile (Apache-2.0). Añade interfaz gráfica para Windows y Linux, cámara virtual integrada (Unity Capture / `v4l2loopback`), conexión Wi-Fi con QR y ajuste automático para cada teléfono.

![Pantalla principal de scrcpy GUI](docs/screenshots/dispositivos.png)

---

## Descarga y uso

Entra a la **[última versión disponible](https://github.com/danieth-dev/scrcpy-gui/releases/latest)** y elige cómo prefieres usarla:

| Opción | Archivo | Para quién es |
|---|---|---|
| **Windows · Instalador** | `scrcpy.GUI_x.y.z_x64-setup.exe` | Instala la app en Windows, crea el acceso directo y deja registrado automáticamente el driver de la cámara virtual. |
| **Windows · Portable** | `scrcpy-gui_x.y.z_win64-portable.zip` | Descomprimes en cualquier carpeta y haces doble clic en **`scrcpy-gui.exe`**. Abre al instante sin pedir permisos de Administrador. |
| **Linux · Debian / Ubuntu** | `scrcpy-gui_x.y.z_amd64.deb` | Instalable con `sudo apt install ./scrcpy-gui_*.deb`. |
| **Linux · Universal** | `scrcpy-gui_x.y.z_amd64.AppImage` | `chmod +x` y doble clic en cualquier distribución (Fedora, Arch, Mint, Pop!_OS, etc.). |

Los paquetes de **Windows** ya traen todo incluido (`scrcpy`, `adb` y librerías). En **Linux**, la app usa el `scrcpy` y `adb` instalados en tu sistema (y `v4l2loopback` para cámara virtual):

```bash
# Ubuntu / Debian
sudo apt install adb scrcpy v4l2loopback-dkms

# Fedora
sudo dnf install android-tools scrcpy v4l2loopback

# Arch Linux
sudo pacman -S android-tools scrcpy v4l2loopback-dkms
```

> **Nota de Windows:** al ser un proyecto independiente y gratuito sin certificado comercial, la primera vez puede aparecer el aviso *«Windows protegió su PC»* (SmartScreen). Pulsa **Más información › Ejecutar de todas formas**.

---

## Cómo conectar tu teléfono

### Opción 1: Por cable USB (la más rápida)
1. En tu Android, activa la **Depuración USB** una sola vez:
   - Abre **Ajustes › Acerca del teléfono** y toca **7 veces** en *Número de compilación*.
   - Vuelve atrás, entra en **Opciones de desarrollador** y activa **Depuración USB**.
2. Enchufa el cable al PC. Si falta permiso, la app te avisará al momento: toca **Permitir siempre desde esta computadora** en tu teléfono.
3. Pulsa **Ver pantalla**, **Cámara en ventana** o el botón de **Cámara virtual**.

### Opción 2: Sin cable, por Wi-Fi con código QR (Android 11+)
1. Conecta el PC y el teléfono al mismo Wi-Fi.
2. Abre la app: el **código QR** aparece directamente en la pantalla principal (o pulsa **Conectar por Wi-Fi** arriba a la derecha si ya tienes otro teléfono conectado).
3. En tu teléfono, entra a **Opciones de desarrollador › Depuración inalámbrica › Vincular dispositivo con código QR** y apunta a la pantalla.
4. La app vincula y conecta tu teléfono sola, sin escribir direcciones IP ni códigos.

> **Truco para el día a día:** marca *«Permitir siempre en esta red»* en tu Android y añade el acceso directo **Depuración inalámbrica** a la barra de notificaciones. Así tu teléfono se reconectará solo en cuanto esté en tu Wi-Fi.

*(Si tienes Android anterior a 11, enchufa el cable un momento y pulsa el icono de **Wi-Fi** directamente en la tarjeta de tu teléfono para pasar a modo inalámbrico en un clic.)*

![Pantalla de conexión directa por Wi-Fi con código QR o USB](docs/screenshots/wifi.png)

---

## Qué puedes hacer

- **Ver y controlar la pantalla:** usa el ratón y el teclado del PC en tu teléfono, con su resolución real y fluidez nativa (60, 90 o 120 Hz).
- **Usar el teléfono como webcam:** activa la **Cámara virtual** y elige **«Unity Video Capture»** (Windows) o **«scrcpy Virtual Camera»** vía `v4l2loopback` (Linux) en Zoom, Google Meet, Teams, Discord u OBS. No necesitas OBS ni programas intermedios, y llega hasta 4K si tu cámara lo admite. *(En Windows portable pulsa **Instalar driver** una vez; en Linux pulsa **Activar v4l2loopback** en Ajustes › Cámara virtual.)*
- **Funciona con cualquier marca de Android:** lee las resoluciones, los fps reales por resolución (habilitando **60 fps** en 1080p/720p cuando el teléfono lo soporta), los formatos con aceleración por hardware, el zoom y la linterna de cada teléfono (Samsung, Xiaomi, Motorola, Pixel, OnePlus, etc.) y se adapta sola; si algún modelo rechaza 60 fps u opciones avanzadas, baja automáticamente a un modo estable.
- **Perfiles en un clic y cambios en vivo:** elige entre *Máxima calidad* (automático), *Normal*, *Videollamadas*, *Transmisión* o *Juegos*, o ajusta zoom, rotación y linterna al instante sin cerrar la ventana.
- **Conexión automática opcional:** desde **Ajustes › Comportamiento** puedes hacer que abra la pantalla o la webcam automáticamente nada más conectar el teléfono, que pase a Wi-Fi sola al enchufar el cable, o que arranque oculta en la bandeja al encender Windows.
- **Cuida tu teléfono:** la protección opcional vigila temperatura y batería, reduce la calidad si se calienta y detiene la cámara ante una emergencia térmica.
- **Reconexión y bandeja del sistema:** si se mueve el cable o parpadea el Wi-Fi, reconecta sola; al cerrar la ventana con una sesión o webcam abierta, sigue funcionando en segundo plano en la bandeja de Windows.

![Ajustes adaptados a cada teléfono](docs/screenshots/ajustes.png)

---

## Qué necesitas

| Requisito | Detalle |
|---|---|
| **PC** | Windows 10/11 (64 bits) o Linux (64 bits con `scrcpy`, `adb` y `v4l2loopback` opcional para webcam). |
| **Ver y controlar pantalla** | Cualquier Android 5.0 o superior. |
| **Conectar por Wi-Fi con QR** | Android 11 o superior. |
| **Cámara en ventana y Webcam** | Android 12 o superior. |

---

<details>
<summary><strong>Para desarrolladores (compilar desde el código fuente)</strong></summary>

<br>

Necesitas [Rust 1.90+](https://rustup.rs/), [Node.js 18+](https://nodejs.org/) y el [release oficial de scrcpy para Windows](https://github.com/Genymobile/scrcpy/releases) (`scrcpy-win64-vX.Y.zip`, descomprimido).

```bash
git clone https://github.com/danieth-dev/scrcpy-gui.git
cd scrcpy-gui
npm install
npm run vendor:sync -- "C:\ruta\a\scrcpy-win64-vX.Y"
npm run dev
```

Para generar el instalador NSIS y la edición portable (`.zip`) sin rutas locales en el binario:

```bash
npm run build:all
```

Salen en `src-tauri/target/release/bundle/nsis/scrcpy GUI_<versión>_x64-setup.exe` y `dist/scrcpy-gui_<versión>_win64-portable.zip`.

**Arquitectura del backend en Rust (`src-tauri/src/`):**

| Archivo | Qué hace |
|---|---|
| `scrcpy.rs` | Lanza scrcpy para pantalla y cámara en ventana, con fallback compatible y reconexión automática. |
| `vcam/` | Cámara virtual nativa: `win.rs` (Unity Capture + FFmpeg) y `linux.rs` (`v4l2loopback` vía `scrcpy --v4l2-sink`). |
| `decoder.rs` | (Windows) Decodificación H.264/H.265 en proceso con las DLL de FFmpeg de scrcpy y conversión YUV→RGBA con SIMD. |
| `profile.rs` | Lee capacidades reales del teléfono y calcula el mejor perfil para cámara y pantalla. |
| `health.rs` | Vigila temperatura y batería, y aplica protección térmica con histéresis. |
| `adb.rs` | Detección de dispositivos (incluidos `unauthorized`), propiedades con caché y conexión Wi-Fi. |
| `mdns.rs` | Emparejamiento Wi-Fi por código QR y autoconexión automática por mDNS. |
| `tools.rs` | Localización de herramientas, comprobación de actualizaciones e inicio automático (Registro de Windows / XDG `.desktop` en Linux). |

Guía completa de publicación: [docs/RELEASING.md](docs/RELEASING.md) · Historial de cambios: [CHANGELOG.md](CHANGELOG.md).

</details>

---

## Licencia

Apache License 2.0: ver [LICENSE](LICENSE) y [NOTICE](NOTICE). Los componentes de terceros incluidos (`scrcpy`, FFmpeg, SDL, libusb, `adb` y Unity Capture) y sus licencias están detallados en [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
