# Changelog

Todos los cambios notables de **scrcpy GUI** se documentan aquí.
Formato basado en [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/).
Versionado: [SemVer](https://semver.org/lang/es/).

## [2.6.0] — 2026-12-16

### Mejorado — Evolución Fase 4: Frontend migrado a TypeScript + Svelte 5 + Vite + Vitest + i18n completo ES/EN
- **Arquitectura modular reactiva bajo `ui/src/` (reemplaza `renderer.js`, `index.html` y `tauri-bridge.js`):**
  - **Svelte 5 (runes `$state`, `$derived`, `$effect`) + TypeScript estricto (`svelte-check`, 0 errores / 0 avisos) + Vite 8 (Rolldown/Oxc):** compilación de producción en `< 0.5 s` con `~61.8 KB` gzipped totales (HTML + CSS + JS) y CSP estricto sin `unsafe-eval`.
  - **Capa IPC tipada (`ui/src/lib/ipc.ts` + `types.ts`):** tipado completo de todos los comandos `invoke` y eventos `listen` entre Rust y la interfaz.
  - **Internacionalización 100 % Español / English (`ui/src/lib/i18n.ts`):** cambio de idioma en caliente en todas las vistas, controles rápidos, modales, diagnósticos y notificaciones, con paridad estricta de claves y marcadores verificada en CI.
  - **Suite de tests frontend (`Vitest`) integrada en CI (Windows y Linux):** cubre migración de ajustes (`v2.1 → v2.2 → v2.5.1 → v2.6`), orientación horizontal/vertical, resolución de fps por cámara, resumen de errores y paridad ES/EN.
- **Modo «Pantalla» 100 % automático por dispositivo:**
  - Eliminados los selectores redundantes de resolución y fluidez de pantalla en *Ajustes*: la transmisión de pantalla utiliza siempre automáticamente la **resolución nativa** y los **hercios máximos reales** (60 / 90 / 120 / 144 Hz) de cada teléfono conectado (`screenRes: 0`, `screenFps: 0`).

## [2.5.1] — 2026-12-15

### Corregido y mejorado — Pantalla apagada sin cortar la webcam + Reconexión Wi-Fi automática fiable
- **Apagado real del panel físico del teléfono en modo Webcam (Windows y Linux, 0 ms):**
  - Nuevo canal compañero de control (`DisplayPowerController`, aislado en `/data/local/tmp/scrcpy-ctl.jar`) que envía `TYPE_SET_DISPLAY_POWER` (`SurfaceControl.setDisplayPowerMode(POWER_MODE_OFF)`) manteniendo Android **despierto y desbloqueado** (`keep_active=true` en `scrcpy 4.0+`) mientras la cámara `Camera2` sigue transmitiendo sin cortes y el panel OLED/LCD queda completamente apagado (ahorro real de energía).
  - **Botón rápido en 1 clic («Apagar pant.» / «Pantalla off»)** en la barra de controles de la webcam, atajo **`S`** y menú contextual en `scrcpy Cámara`, opción en la **bandeja del sistema** y sincronización en vivo con *Ajustes › Apagar la pantalla del teléfono* (sin reiniciar el vídeo).
  - Restauración garantizada del panel al detener la webcam o si se corta la conexión (mediante `CleanUp` del servidor en Android).
- **Reconexión Wi-Fi automática sin volver a pausar Depuración inalámbrica ni reescanear QR:**
  - `mdns.rs`: prioridad a los puertos frescos de `adb mdns services` / `avahi-browse` sobre la caché local de `mdns-sd`, purga inmediata de endpoints caídos, consultas multicast PTR activas (`reprobe_connect`) para detectar teléfonos recién desbloqueados aunque el router descarte anuncios espontáneos, y recuerdo en memoria del último endpoint de teléfonos ya conectados a este PC (por si Android mantiene el puerto TLS abierto sin reanunciar mDNS).
  - Reducción drástica de los tiempos de reintento (`8 s → 3 s` entre escaneos; `60 s → 8 s` de enfriamiento para teléfonos conocidos, manteniendo `45 s` para desconocidos).
  - `profile.rs` (`wait_for_device_resolving`) + `vcam` + `scrcpy`: soporte real para reconexión de seriales `_adb-tls-connect._tcp` y rotación automática de puerto (`ip:nuevo_puerto`) en `adb reconnect offline` + mDNS, ventana ampliada a 6 intentos (~90 s) y sincronización de `oldSerial` en la interfaz.
  - `adb.rs`: ejecuta `adb reconnect offline` siempre que haya Wi-Fi offline y desconecta entradas IP obsoletas antes del autodescubrimiento.
  - Activada por defecto la preferencia *Reconectar automáticamente por Wi-Fi* (con migración limpia) y corregido el evento `vcam:reconnecting` en Linux.

## [2.5.0] — 2026-12-14

### Añadido — Evolución Fase 3: Cámara virtual nativa PipeWire en Linux (cero `sudo`, Secure Boot compatible)
- **Cliente PipeWire 0.3 nativo (`scrcpy Camera`) cargado dinámicamente vía `dlopen` (`libpipewire-0.3.so.0`):**
  - **Sin contraseña `sudo` ni módulos del kernel:** funciona de serie con **Secure Boot activado** en Ubuntu 24.04+, Kubuntu 24.04/26.04, Fedora, Arch y Mint moderno.
  - Publica el nodo `Video/Source` (`media.role=Camera`, nombre `scrcpy Camera`) negociando `NV12` nativo (con respaldo automático `BGRx`) y sin dependencias dinámicas duras en `ldd` (100 % seguro para `.AppImage` y `.deb` en distros sin PipeWire).
  - **Paridad de controles en vivo con Windows 11:** **Pausa (privacidad)** y **Espejo horizontal en 0 ms** sin reiniciar el stream, **detección real de consumidor activo** (`PW_STREAM_STATE_STREAMING`) en la tarjeta y la bandeja, y persistencia del nodo virtual durante reconexiones automáticas.
- **Decodificador `NV12` multiplataforma en proceso (`decoder.rs`):**
  - Carga dinámica pareada de `libavcodec.so.62..59` / `libavutil.so.60..57` del sistema en Linux (compatible con FFmpeg 5.x–8.x y `scrcpy` 2.2–4.x).
- **Motor dual con respaldo automático `v4l2loopback`:**
  - Prioriza PipeWire automáticamente y cae de forma transparente a `v4l2loopback` en sistemas X11/PulseAudio antiguos o cuando se solicita ventana simultánea con `v4l2loopback` cargado.
  - Diagnóstico rápido y *Ajustes* ahora informan el backend activo (`PipeWire nativo · sin root` vs `v4l2loopback`).

## [2.4.0] — 2026-12-14

### Mejorado — Evolución Fase 2: Vista previa GPU Direct3D 11 en `NV12` nativo (Windows)
- **Renderizador Direct3D 11 nativo para la ventana `scrcpy Cámara`:**
  - Sube los planos `Y` (`DXGI_FORMAT_R8_UNORM`) y `UV` (`DXGI_FORMAT_R8G8_UNORM`) directamente a la GPU con `D3D11_MAP_WRITE_DISCARD` y presenta con `DXGI_SWAP_EFFECT_FLIP_DISCARD` + VSync.
  - Conversión de color BT.709 / BT.601 (rango limitado y completo) + escalado bilineal con *letterbox/pillarbox* en hardware mediante shaders DXBC precompilados (`nv12_vs.cso` / `nv12_ps.cso`, 1.47 KB, **0 dependencia de `d3dcompiler_47.dll`**).
  - **28.3× más rápido** en el hilo de vista previa (`19.18 ms → 0.68 ms/frame` en 1080p → 720p), **−62.5 %** en copia de memoria (`8.29 MB → 3.11 MB`) y **0 conversiones `NV12 → RGBA → BGRA` en CPU** mientras la ventana de cámara está abierta junto a `scrcpy Camera` (Windows 11).
  - Recuperación automática ante reinicio del driver gráfico (`DXGI_ERROR_DEVICE_REMOVED`) y respaldo transparente a **GDI `StretchDIBits`** en equipos sin aceleración 3D.
  - El diagnóstico rápido ahora informa el motor gráfico activo (`Direct3D 11 (GPU)` / `Direct3D 11 (WARP)` / `GDI`).

## [2.3.0] — 2026-12-14

### Mejorado — Evolución Fase 1: Pipeline nativo `NV12` + Memoria Compartida sin bloqueos (Windows 11)
- **Pipeline de vídeo nativo en `NV12` extremo a extremo (FFmpeg → Rust → Windows 11 Media Foundation):**
  - Empaquetado directo `YUV420P → NV12` vectorizado con SSE2 (`~155 μs` a 1080p, **3.1×** más rápido que `YUV420P → RGBA`) y soporte directo `AV_PIX_FMT_NV12`.
  - Reducción del **62.5 %** en tráfico de memoria por fotograma (`8.29 MB → 3.11 MB` en 1080p; `33.18 MB → 12.44 MB` en 4K).
  - Efecto espejo en vivo (`0 ms`) procesado directamente sobre `NV12` (**2.8×** más rápido que en RGBA) y conversión perezosa `NV12 → RGBA` solo cuando Unity Capture (DirectShow) o una ventana `scrcpy Cámara` visible la necesitan.
- **Transporte de memoria compartida ping-pong sin bloqueos Session 1 ↔ Session 0:**
  - Nuevo canal file-backed (`%PROGRAMDATA%\scrcpy GUI\vcam_frame.shm`) con seq-lock sin tearing entre `scrcpy-gui.exe` y Windows Camera Frame Server (`LOCAL SERVICE`), con permisos SID independientes del idioma en el instalador NSIS y *Reparar driver*.
  - Respaldo automático transparente al Named Pipe v2 (`SCNV` en `NV12` compacto) en modo portable.
- **DLL COM Media Foundation (`ScrcpyVirtualCamMF64.dll`) acelerada con SSE2:**
  - Copia directa `1:1` sin reconversión (`~109 μs` en 1080p, **49×** más rápido que `ConvertRgbaToNV12Fit` en v2.2.1).
  - Nuevo modo nativo `2560×1440@30 NV12`, downscale 2×2 SSE2 exacto (`4K → 1080p` en `~781 μs`, `1440p → 720p` en `~136 μs`) y escalado bilineal separable SSE2 para resoluciones intermedias y verticales (`1080×1920`).
  - Diagnóstico rápido ahora indica el transporte activo (`SHM NV12` / `Pipe NV12`).

## [2.2.1] — 2026-12-14

### Corregido
- **Corte de vídeo al apagar o bloquear la pantalla del teléfono:**
  - En **Android 15+**, `--turn-screen-off` corta el flujo de vídeo de SurfaceFlinger; ahora **Apagar la pantalla del teléfono** viene desactivado por defecto (migrando automáticamente ajustes antiguos) y en Android 15+ mantiene la pantalla activa para nunca interrumpir la imagen. En Android ≤ 14, si un fabricante corta el vídeo al apagar la pantalla, la app detecta la ausencia de textura y reintenta automáticamente con pantalla activa.
  - **Evitar que el teléfono se bloquee ahora funciona también por Wi-Fi (batería) y en modo Webcam:** además de `--stay-awake` (USB), aplica `--screen-off-timeout=3600` (y `--keep-active` en `scrcpy 4+` para *Pantalla*), restaurado automáticamente por `scrcpy` al cerrar o desconectar.
  - **Recuperación automática ante bloqueos de cámara o pantalla en Webcam (Windows):** timeout de lectura (6 s) para detectar congelamientos silenciosos y reconexión automática conservando viva la cámara virtual de Windows 11 (`scrcpy Camera`) sin cortar la videollamada.
  - Corregido el selector de la barra rápida de webcam cuando *Pantalla* y *Webcam* están activas al mismo tiempo en la misma tarjeta.

### Cambiado
- **Perfiles rápidos simplificados de 5 a 3 presets sin solapamiento:** **Máxima calidad** (*Automático*), **Equilibrado** (*1080p · diario, OBS y videollamadas*) y **Ligero / Fluido** (*720p · Wi-Fi lento, menos calor o juegos*), migrando automáticamente los perfiles anteriores (*Normal*, *Videollamadas*, *Transmisión*, *Juegos*).

## [2.2.0] — 2026-12-14

### Añadido — Bloque 1 (Experiencia Webcam Pro)
- **Controles rápidos en vivo sobre la tarjeta del dispositivo:** cambia **Frontal/Trasera**, **Horizontal/Vertical**, **Espejo**, **Pausa/Privacidad**, **Linterna**, **Ocultar/Ver ventana**, **Fijar siempre encima** y **Zoom** sin salir de *Dispositivos*.
- **Espejo, pausa y mostrar/ocultar ventana en 0 ms (sin cortar la webcam):** en Windows el efecto espejo y la pantalla oscura de privacidad se procesan al vuelo sobre el buffer RGBA, y ocultar/mostrar `scrcpy Cámara` mantiene viva la transmisión en Discord, OBS, Zoom o Teams.
- **Ventana `scrcpy Cámara` interactiva (Windows):** clic derecho para menú contextual completo, doble clic / `F` / `F11` para pantalla completa, atajos (`T`, `M`, `P`, `C`, `O`, `L`, `H`) y cierre inteligente con `X` (oculta la vista previa si una app externa está usando la webcam, o detiene la cámara si nadie la usa).
- **Bandeja del sistema dinámica:** muestra si la webcam está activa, en uso o en pausa, y permite mostrar/ocultar la vista previa, pausar/reanudar o detener sesiones desde el tray.
- **Botones claros en la tarjeta:** **Pantalla** y **Webcam** ahora llevan etiqueta visible y muestran el nombre real de la cámara virtual elegible.

### Añadido — Bloque 2 (Experiencia Pantalla Pro)
- **Audio del teléfono activado por defecto (interruptor en positivo):** reproduce el sonido de tu Android en el PC al abrir *Pantalla* (Android 11+).
- **«Ventana siempre encima» (`--always-on-top`):** disponible en *Ajustes* y con 1 clic en la barra rápida de la sesión.
- **Capturas PNG y grabación MP4 en 1 clic:** botones **Captura** (guarda en *Imágenes › scrcpy GUI*) y **Grabar** (guarda en *Vídeos › scrcpy GUI* con finalización limpia de MP4 vía `WM_CLOSE`/`SIGINT`) con botón *Abrir carpeta* en el aviso.
- **Enviar archivo o instalar APK + guía rápida de atajos:** selector nativo para enviar archivos a `/sdcard/Download/` (con aviso a Galería) o instalar `.apk` (`adb install -r`), además de modal con todos los atajos de `scrcpy`.

### Añadido — Bloque 3 (Primera vez sin fricción)
- **Diagnóstico rápido en 1 clic:** comprueba `ADB`, `scrcpy`, driver de webcam, `FFmpeg` / sesión gráfica y dispositivos, con guía por marca (Xiaomi/MIUI *Ajustes de seguridad*, Samsung, cable USB, Linux) y botón *Copiar resumen*.
- **Auto-reconexión inteligente por Wi-Fi (Android 11+ mDNS):** opción para reconectar automáticamente teléfonos ya vinculados al detectarlos en la red.
- **Comprobación discreta de actualizaciones al iniciar** e **idioma automático Español / English** en *Ajustes*.

### Añadido — Bloque 4 (Salto técnico Windows 11)
- **Cámara virtual nativa de Windows 11 (`scrcpy Camera` vía `MFCreateVirtualCamera`):** nuevo servidor COM Media Foundation (`ScrcpyVirtualCamMF64.dll`, CRT estático, `NV12`/`RGB32`, Named Pipe seguro Session 0 ↔ Session 1) registrado automáticamente por el instalador y *Reparar driver*. Ahora funciona en **todas** las apps de Windows 11 (app **Cámara** nativa, Microsoft Teams nuevo, WhatsApp Desktop, OBS, Discord, Zoom y navegadores), manteniendo respaldo automático dual con **Unity Video Capture** en Windows 10 y apps DirectShow.

## [2.1.8] — 2026-12-14

### Cambiado
- **Orientación simplificada a `Horizontal | Vertical`:** eliminadas las opciones redundantes *Izquierda* y *Derecha*, renombrado *Normal* a **Horizontal**, y las dimensiones del selector de resolución de cámara se muestran automáticamente en vertical (`1080×1920`, `720×1280`, etc.) al elegir **Vertical**.

## [2.1.7] — 2026-12-14

### Añadido
- **«Cámara en ventana» ahora también funciona como webcam al mismo tiempo:** desde una sola transmisión de la cámara Android, abrir **Cámara en ventana** muestra la vista previa en su ventana `scrcpy Cámara` y alimenta simultáneamente la cámara virtual del sistema (**Unity Video Capture** en Windows / **`v4l2loopback`** en Linux) para OBS, Discord, Zoom, Meet, Teams y navegadores.
- **Ventana nativa Win32 de vista previa (`scrcpy Cámara`) en Windows:** barra de título oscura nativa, relación de aspecto exacta (horizontal 16:9 y vertical 9:16), redimensionado automático al cambiar de orientación, actualización en vivo al tocar Ajustes (Frontal/Trasera, Vertical, Espejo, Zoom, Linterna, Resolución) sin cerrar la ventana y envío sin bloqueo para no afectar los FPS de la webcam.
- **Cambio fluido entre modos y respaldo automático:** el botón **Cámara virtual** sigue funcionando en segundo plano sin ventana; cambiar entre **Cámara en ventana** y **Cámara virtual** libera la cámara limpiamente antes de relanzar, y si aún no hay driver virtual instalado, **Cámara en ventana** usa la ventana clásica de `scrcpy`.

## [2.1.6] — 2026-12-07

### Corregido (Linux / AppImage)
- **Pantalla y cámara bloqueadas al abrir desde `.AppImage` en Linux:** limpia las variables del entorno interno de AppImage (`LD_LIBRARY_PATH`, `GTK_PATH`, `QT_PLUGIN_PATH`, `APPDIR`, etc.) antes de lanzar `scrcpy`, `adb`, `avahi-browse` y `pkexec`, evitando choques de librerías `.so` contra el sistema anfitrión.
- **Compatibilidad total con `scrcpy 1.x`, `2.x` y `3.x+` en Linux:** detecta la versión real de `scrcpy --version` y adapta automáticamente los parámetros (`--bit-rate`/`--rotation` para `scrcpy 1.25` de Ubuntu/Debian/Mint, `--display-orientation` para `2.0–2.5`, `--orientation`/`--capture-orientation` para `2.6+` y `--camera-zoom`/`--camera-torch` para `3.3+`), eliminando `--video-buffer=0` redundante y pasando la variable `ADB` exacta al proceso hijo.
- **Respaldo automático Wayland → X11:** si `scrcpy` falla al abrir la ventana SDL bajo Wayland en Linux, reintenta automáticamente con `SDL_VIDEODRIVER=x11`.
- **Mensajes de error claros:** en lugar de ocultar fallos de arranque bajo «La sesión se detuvo inesperadamente», muestra en una línea la causa concreta (versión antigua de `scrcpy`, librería, SDL o primera línea `ERROR:`).

## [2.1.5] — 2026-12-07

### Añadido
- **Soporte nativo completo para Linux (x64):** paquetes `.deb` y `.AppImage`, cámara virtual con `v4l2loopback` (`scrcpy --v4l2-sink`), detección automática de `scrcpy`/`adb`/`scrcpy-server` del sistema e inicio automático XDG (`.desktop`).
- **Descubrimiento mDNS nativo en Rust (`mdns-sd`) + respaldo `avahi-browse`:** el emparejamiento Wi-Fi por código QR ya no depende del demonio mDNS interno de `adb` (que en Linux suele fallar por falta de `libdns_sd.so` o por tener OpenScreen desactivado), prioriza siempre IPv4 sobre IPv6 link-local y usa `/dev/urandom` para generar credenciales en Linux.

### Corregido
- **QR atascado en «Vinculando dispositivo…» en Linux:** corrige el bloqueo al escanear el QR en Linux, activa `ADB_MDNS_OPENSCREEN=1` al lanzar `adb`, avisa claramente si falta instalar `adb`/`scrcpy` en el sistema en lugar de mostrar un QR inútil, y muestra una pista discreta si un cortafuegos bloquea UDP 5353.

## [2.1.4] — 2026-12-06

### Añadido
- **Modo vertical 9:16 automático para cámara:** nueva opción **Vertical** en *Ajustes › Orientación* que lee `android.sensor.orientation` de cada cámara (`270°` frontal / `90°` trasera) para mantener la imagen siempre derecha en vertical al usar el teléfono de pie o alternar entre cámara frontal y trasera.
- **Efecto espejo para cámara:** nuevo interruptor **Efecto espejo (cámara)** para invertir izquierda y derecha en cámara en ventana y cámara virtual (compatible y combinable con *Normal*, *Vertical*, *Izquierda* y *Derecha* sin invertir el texto de *Ver pantalla*).

### Cambiado
- **Orientación sin grados técnicos:** se reemplazan `90° / 180° / 270°` por **Normal | Vertical | Izquierda | Derecha**.
- **Ajustes reorganizados en dos columnas equilibradas:** **Imagen** a la izquierda y **Comportamiento + Cámara virtual** apilados a la derecha, perfiles rápidos más compactos, **Restablecer valores** en la cabecera, selector de conexión automática a ancho completo y pie de página *Acerca de* en una sola fila.
- **Barra superior aún más limpia:** eliminados el badge `GUI` y el número de versión junto al logo (la versión sigue disponible en *Ajustes*).

## [2.1.3] — 2026-12-06

### Cambiado
- **Interfaz minimalista sin barra lateral ni líneas divisorias:** la navegación pasa a un selector centrado **`Dispositivos | Ajustes`** en la barra superior, liberando 200 px de ancho para toda la aplicación y mostrando Ajustes en dos columnas desde 900 px.
- **Menos ruido visual:** eliminados la vista redundante *En uso* (`Detener todo` aparece en la cabecera solo cuando hay 2 o más sesiones abiertas), el indicador *Todo listo*, el botón duplicado *Buscar teléfonos* y el panel de logs crudos de error (ahora las incidencias muestran un aviso breve de 1 línea en español).

### Corregido
- **Recientes Wi-Fi sin duplicados:** agrupa por teléfono/IP y oculta los dispositivos que ya están conectados (incluidos los conectados por mDNS) para no acumular puertos antiguos de depuración inalámbrica.
- **Parser de `dumpsys media.camera` en Android 13–17:** reconoce cabeceras modernas HAL AIDL/HIDL (`device@1.1/internal/<id> (v1.2) static information`) para detectar correctamente los fps reales por resolución en dispositivos recientes.

## [2.1.2] — 2026-12-06

### Añadido
- **Detección de 60 fps por teléfono y por resolución:** además de `scrcpy --list-camera-sizes`, consulta `dumpsys media.camera` (`availableMinFrameDurations` en formato `PRIVATE` y configuraciones `high_speed` de rango fijo `[fps, fps]`) para habilitar **60 fps** exactamente en las resoluciones donde cada cámara lo soporta (por ejemplo `4K @ 30 fps` y `1080p @ 60 fps`).
- **Ajustes reactivos por resolución:** en **Ajustes › Cámara**, los botones de **Fluidez** se actualizan al instante al cambiar entre `4K`, `1440p`, `1080p` y `720p` (o entre cámara frontal y trasera), mostrando un aviso discreto si 60 fps está disponible al bajar de resolución. El perfil **Transmisión** aprovecha automáticamente `1080p @ 60 fps` cuando el teléfono lo admite.
- **Fallback automático de 60 fps:** si un teléfono anuncia 60 fps pero rechaza la sesión al abrirla (o se cierra antes de entregar el primer frame), la cámara virtual y la cámara en ventana bajan automáticamente a **30 fps**, lo recuerdan para ese tamaño/teléfono y muestran un aviso claro.

### Cambiado
- **Vista unificada «Dispositivos» (adiós a la pestaña Wi-Fi aparte):** la barra lateral queda en 3 secciones (`Dispositivos`, `En uso`, `Ajustes`). Sin teléfonos conectados, el código QR en vivo y la guía rápida USB aparecen lado a lado nada más abrir la app; cuando ya hay teléfonos conectados, aparece el botón **Conectar por Wi-Fi** en la cabecera (modal nativo con QR y respaldo manual) y cada teléfono por cable incluye el botón directo **Pasar a Wi-Fi** en su tarjeta y menú `···`.
- **Recientes y detectados sin duplicados:** la lista de conexiones recientes y mDNS oculta los teléfonos que ya están conectados y desaparece si no hay entradas pendientes.
- **Decodificación fluida a 60 fps en cámara virtual:** usa 2 hilos de decodificación cuando la cámara supera 1080p o 30 fps.

### Corregido
- **Botón de cámara virtual en la tarjeta:** el botón rojo de parada mantiene su ancho de icono (`34 px`) en lugar de estirarse junto a «Detener».

## [2.1.1] — 2026-12-06

### Añadido
- **Edición portable (`.zip`) sin instalación:** nuevo script `npm run build:portable` / `build:all` que genera `scrcpy-gui_<versión>_win64-portable.zip` listo para descomprimir en cualquier carpeta y abrir con doble clic en `scrcpy-gui.exe` sin pedir Administrador.

### Compatibilidad con todos los dispositivos Android
- **Reintento automático en modo compatible:** si un teléfono (Android < 11 o determinados chips MediaTek/Qualcomm) rechaza `low-latency=1,max-bframes=0` o un codificador concreto al arrancar la pantalla o la cámara virtual, la app reintenta automáticamente con el codificador por defecto del dispositivo.
- **Mejor selección de codificadores hardware:** se evitan variantes especializadas (`.secure`, `.low_power`, `.wfd`, `.dolby`) y se priorizan codificadores estándar `c2.` / `OMX.`.
- **Cámaras sin resoluciones 16:9:** las tablets y cámaras frontales 4:3 ahora muestran sus resoluciones reales en Ajustes en lugar de una lista vacía.
- **Shell y pantallas en más marcas y versiones (Android 5–16):** sustituido `printf` por `echo` en la lectura de propiedades ADB, eliminado el uso de flags `grep -E`/`-m1` en el monitor térmico y añadido soporte para `supportedModes`/`DisplayModeRecord` para detectar 90/120 Hz en Pixel, Xiaomi, Motorola y OnePlus.
- **Verificación real del driver en modo portable:** comprueba que la DLL registrada de «Unity Video Capture» siga existiendo en disco (detectando si se movió la carpeta portable).

### Privacidad y compilación limpia
- **Binario sin rutas locales:** `scripts/build-release.js` remapea rutas de compilación (`--remap-path-prefix`) y `[profile.release]` activa `strip = true` + `lto = "thin"`, eliminando por completo las rutas de usuario dentro de `scrcpy-gui.exe`.
- **Tests y comentarios anonimizados:** sustituidas todas las referencias de pruebas a modelos/seriales concretos por identificadores genéricos.

## [2.1.0] — 2026-12-06

### Añadido
- **Emparejamiento Wi-Fi por código QR (Android 11+):** la pestaña Wi-Fi genera un código QR estándar (`WIFI:T:ADB;...`); al escanearlo desde *Depuración inalámbrica › Vincular dispositivo con código QR*, la app detecta el teléfono por mDNS, lo vincula y lo conecta automáticamente sin escribir IPs ni puertos. El formulario manual queda plegado como respaldo.
- **Autoconexión Wi-Fi por mDNS:** los teléfonos ya vinculados con *Depuración inalámbrica* activa se detectan y reconectan solos aunque Android cambie de puerto, respetando los dispositivos desconectados manualmente (que además aparecen con su puerto actual en «Detectados en tu Wi-Fi»).
- **Detección de dispositivos `unauthorized`:** si falta aceptar el aviso «Permitir depuración USB» al enchufar por primera vez, aparece una tarjeta clara indicando cómo autorizar el PC en lugar de mostrar la pantalla vacía.
- **Automatización en Ajustes › Comportamiento:**
  - **Al conectar un teléfono:** elegir entre *Nada*, *Pantalla* o *Webcam* para iniciar automáticamente al enchufar el cable o reconectar por Wi-Fi.
  - **Pasar a Wi-Fi al conectar por cable:** activa el Wi-Fi al enchufar por USB para poder retirar el cable de inmediato.
  - **Iniciar con Windows (en la bandeja):** opción sin permisos de Administrador (`HKCU\...\Run` con `--autostart`, limpia al desinstalar) que arranca la app oculta en segundo plano sin destello de ventana.

## [2.0.1] — 2026-12-03

### Añadido
- **Bloqueo de instancia única:** volver a abrir el acceso directo mientras la app está en la bandeja del sistema restaura y enfoca la ventana existente en lugar de lanzar una segunda instancia.
- **CI en GitHub Actions:** verificación automática de sintaxis JS, `cargo test` y `cargo clippy` en cada push y pull request.

### Corregido
- **Cierre a la bandeja con cámara virtual:** cerrar la ventana mientras solo la cámara virtual está activa ahora la oculta en la bandeja en lugar de cerrar la app y cortar la webcam. Salir desde la bandeja detiene de forma limpia scrcpy y la cámara virtual (incluidos los túneles `adb forward`).
- **Control completo de la cámara virtual en la UI:** aparece en la pestaña **En uso** con su contador y cronómetro en vivo, el botón rojo **Detener** de la tarjeta la para correctamente, y **Detener todo** y **Desconectar** también la detienen.
- **Restablecer ajustes:** ahora actualiza inmediatamente la vista previa del perfil y aplica los cambios a las sesiones abiertas.
- **Inicio no bloqueante de la cámara virtual:** el arranque de la cámara virtual ya no retiene el bloqueo de estado durante la conexión ADB/TCP, por lo que cancelar o consultar estado responde al instante.
- **Panel de la cámara virtual:** ahora deja claro que el driver ya viene instalado con la app. El estado «Instalado» sale en verde (antes usaba un color que no existía), el botón pasa a ser «Reparar driver» como acción secundaria y conserva su icono. Si falta el driver de 32 bits, el panel muestra «Incompleto».
- **Modales, iconos y textos:** el modal de dispositivo y la confirmación del driver usan `<dialog>` nativo (cierre con `Esc`, gestión de foco y clic fuera); el perfil **Juegos** usa su icono de mando (`#i-gamepad`) y se quitaron las etiquetas residuales de OBS.

### Seguridad y rendimiento
- **CSP estricta y funcionamiento 100 % offline:** activada la política de seguridad de contenidos en Tauri y eliminada la carga externa de Google Fonts al arrancar.
- **Menor carga en segundo plano:** el sondeo de dispositivos agrupa la lectura en un único `adb shell` por teléfono con caché de propiedades fijas y expresiones regulares compiladas una sola vez; las actualizaciones de fps y temperatura se pintan en sitio sin reconstruir las tarjetas ni perder el foco.

## [2.0.0] — 2026-11-27

### Solo Android
- **Eliminado el soporte de iPhone**: la vista iPhone, el receptor AirPlay (UxPlay), el túnel USB hacia la app ScrcpyCam, la integración con OBS Virtual Cam y la app iOS. La app se centra en Android, con su propia cámara virtual.
- El instalador ya no incluye UxPlay (≈256 MB sin comprimir) ni sus obligaciones de licencia GPL.

### Reescritura de Arquitectura (Migración a Rust + Tauri v2)
- **Migración a Tauri v2 (Rust)**: Eliminado completamente Electron y Node.js del backend. El motor de ventana ahora utiliza WebView2 nativo de Windows y el backend está compilado en Rust.
- **Reducción masiva de memoria**: El consumo de RAM en reposo disminuyó de ~180-250 MB a **~30-35 MB** (reducción del 85%).
- **Ejecutable ultraligero**: El binario standalone compilado (`scrcpy-gui.exe`) se redujo de más de 180 MB a tan solo **~14 MB**.
- **Inicio instantáneo**: Tiempo de carga reducido a menos de 0.3 segundos.
- **Puente de compatibilidad transparente (`tauri-bridge.js`)**: Adaptador que implementa la API de `window.api` conectando el frontend existente con los comandos nativos de Tauri v2 sin requerir cambios en `renderer.js`.
- **Backend asíncrono y seguro**:
  - `tools.rs`: Búsqueda de ejecutables en árbol de ancestros (`vendor/scrcpy/`) y comprobación de actualizaciones contra GitHub Releases.
  - `adb.rs`: Ejecución segura de comandos ADB sin invocación de shell (mitigando inyección de comandos), detección en paralelo de dispositivos y gestión de reconexiones Wi-Fi.
  - `scrcpy.rs`: Gestor concurrente de sesiones (`ScrcpyManager`), detección de tamaños nativos de cámara (`--list-camera-sizes`), streaming de eventos de textura y auto-recuperación ante microcortes.
  - `lib.rs`: Bandeja del sistema (Tray) nativa con menú contextual y soporte para minimizar a segundo plano.
- **Limpieza de dependencias**: Eliminados 312 paquetes obsoletos de `node_modules` (incluyendo Chromium y Electron Builder) y eliminados más de 600 MB de antiguos binarios empaquetados.

### Cámara virtual nativa
- **Sin ffmpeg.exe**: el vídeo del servidor de scrcpy se decodifica dentro de la app con las DLL de FFmpeg que trae scrcpy y se envía directamente a "Unity Video Capture". 1080p a 30 fps sin pérdidas y hasta 4K en H.265.
- **Reconexión automática** de la ventana y de la cámara virtual tras un corte de USB o Wi-Fi.
- **Control de versión de FFmpeg**: la cámara virtual se niega a arrancar, con un mensaje claro, si las DLL no son de una versión probada.

### Ajustes que se adaptan a cada teléfono
- **Opciones reales del dispositivo**: resoluciones, fps, códecs por hardware, zoom y linterna se leen del teléfono. No se ofrece nada que no soporte.
- **Cámara y pantalla por separado**. "Ver pantalla" interpreta la resolución por el lado corto (1080p = nativa en un 1080×2340).
- **Perfil "Máxima calidad"** (por defecto): elige automáticamente lo mejor que da cada teléfono.
- **Ajustes en vivo**: los cambios se aplican a las sesiones abiertas sin cerrarlas y conservan la posición de la ventana.
- **Protección del dispositivo opcional**: vigila la temperatura y la batería. El freno de emergencia sigue activo siempre.

### Instalador y licencias
- Logo nuevo en el instalador, la ventana, la barra de título y la bandeja del sistema.
- README reescrito con capturas de la versión actual, instrucciones de instalación y requisitos por función.
- Instalador NSIS que registra el driver de la cámara virtual (32 y 64 bits) al instalar y lo elimina al desinstalar.
- El botón "Instalar driver" registra los dos drivers, de 32 y 64 bits, con una sola petición de Administrador. Antes, en la app instalada, solo registraba el de 64 bits. Se han eliminado los `.bat` de `vendor/`, que ya no hacían falta.
- Añadido `THIRD_PARTY_LICENSES.md` (scrcpy, FFmpeg, SDL, libusb, adb y Unity Capture), que también se instala junto a la app.
- La versión mostrada en la app y la que usa la comprobación de actualizaciones salen de `Cargo.toml`. Antes estaba escrita a mano en tres sitios distintos.


## [1.3.1] — 2026-10-23

### Corregido
- **iOS / Info.plist**: Reemplazado `$(EXECUTABLE_NAME)` por nombre estático `ScrcpyCam` y añadidos `MinimumOSVersion` (16.0) y `UIDeviceFamily` para permitir arranque correcto en dispositivos reales.
- **iOS / H264Encoder**: Corregida orientación de dimensiones (intercambio ancho/alto en modo portrait) y ciclo de vida de reinicio en `reconfigurePipeline` para evitar conflicto de puertos.
- **iPhone / usbmuxd**: Eliminada la doble conexión de socket simultánea; ahora se mantiene un único forwarder TCP limpio hacia OBS (`127.0.0.1:50005`).
- **AirPlay / UxPlay**: Eliminado flag `-p` erróneo en modo cámara (que activaba puertos legacy en lugar de portrait) y resuelto congelamiento por saturación de buffer mediante drenado con `appendCapped`.
- **UI / Selectores iPhone**: Aislado el selector de modo (`#iphoneModeSelector`) para que la selección entre Pantalla/Cámara no deseleccione Cable USB/AirPlay.
- **UI / Botón Iniciar iPhone**: Preservado el id `btnStartIphoneLabel` al cambiar el texto a "Iniciando…" evitando que quede bloqueado en estado de carga.
- **ADB / Reinicio scrcpy**: Solucionada condición de carrera en la que el evento `exit` de un proceso anterior eliminaba la referencia del nuevo proceso activo.
- **Grabación**: Al cancelar el diálogo de guardado ya no se inicia scrcpy por error.
- **Estabilidad usbmux**: Manejo silencioso de errores de conexión sin romper el ciclo de sondeo cada 3 segundos.
- **Ajustes en vivo**: Implementado `settingsPendingCommit` para no perder configuraciones aplicadas mientras la cámara se está reiniciando.

### Añadido
- **Bandeja del sistema (System Tray / Iconos ocultos)**: Al minimizar o cerrar la ventana, la aplicación permanece activa en segundo plano en los iconos ocultos de Windows para mantener las sesiones de scrcpy o cámara sin ocupar la barra de tareas.
- **Menú contextual en la bandeja**: Opciones de mostrar ventana, ver contador de sesiones activas, detener todas las sesiones o salir por completo.
- **Bloqueo de instancia única**: Si la app ya está corriendo en segundo plano y se ejecuta de nuevo el acceso directo, enfoca y restaura la ventana existente en vez de abrir un proceso duplicado.
- **Rediseño completo de interfaz UX/UI**: Catálogo unificado de iconos vectoriales minimalistas SVG (reemplazando todos los emojis y glifos), guardado automático de ajustes con aviso discreto, selectores tipo chip/segmentados y tema oscuro completo.
- **Optimización de compilación**: Exclusión de duplicados en el empaquetado y compresión máxima, reduciendo el peso final del `.exe` de 276 MB a 180 MB.

### Seguridad y Rendimiento
- **Sanitización de comandos**: Sustitución de `exec(string)` por `execFile(cmd, [args])` con validación estricta de parámetros IP, puerto y serial para prevenir inyecciones de comandos.
- **Captura de pantalla**: Migrado a `adb exec-out screencap -p` con stream binario directo sin invocación de shell.
- **Paralelismo ADB**: Consultas de estado de dispositivo (`describeDevice`) paralelizadas con `Promise.all` mejorando notablemente el tiempo de respuesta.
- **Gestión de memoria**: Buffers de salida de procesos hijos acotados a un máximo de 16 KB.
- **Limpieza de código**: Eliminadas variables duplicadas y listeners IPC huérfanos (`onIphoneUsbVideoData`, `iphoneNameHintCam`).

## [1.3.0] — 2026-10-10

### Añadido
- Soporte para cámara de iPhone mediante cable USB físico nativo (usbmuxd) con cero latencia (<10 ms).
- Modo pantalla negra OLED en la app complementaria iOS ScrcpyCam para máximo ahorro de batería y cero calor.
- Selector dinámico en la interfaz: Cable USB (Cero Latencia) vs AirPlay (Wi-Fi).
- Monitor de bitrate USB y estado de dispositivo en tiempo real.
- Corrección de lanzamiento de OBS en Windows con bypass de bloqueo por permisos.
- Corrección de diseño del panel de iPhone y resolución de errores visuales.

## [1.2.0] — 2026-10-02

### Añadido
- Primer release público en GitHub con repositorio oficial
- Identidad de autor configurada (`danieth` / `danieth-dev`)
- Portable `.exe` listo para descarga directa

## [1.0.0] — 2026-10-02

### Añadido
- Interfaz Electron para scrcpy (dispositivos, WiFi, sesiones, ajustes)
- Modo cámara / webcam con presets (Normal, Webcam, Streams, Gaming)
- Ajustes en vivo: resolución, FPS, bitrate, codec, facing, orientación, zoom, linterna
- WiFi: vincular, conectar, y “Activar y conectar” (USB → tcpip 5555)
- Recientes con Mirror y Cámara
- Errores de scrcpy visibles en la UI
- Aviso si el mismo teléfono está por USB y WiFi
- Empaquetado portable con `vendor/scrcpy`
- Comprobación de actualizaciones vía GitHub Releases

### Créditos
- Motor de espejo/cámara: [scrcpy](https://github.com/Genymobile/scrcpy) (Genymobile)
