//! Ventana nativa ligera (Win32) para previsualizar la cámara mientras alimenta
//! simultáneamente la cámara virtual (`scrcpy Camera` Win11 MF / `Unity Video Capture`).
//!
//! Diseño sin bloqueo y acelerado por GPU (v2.4+):
//! - El hilo decodificador entrega el frame `NV12` compacto al slot sólo si el hilo
//!   de la ventana está libre (`try_lock`); nunca frena ni retrasa a la webcam.
//! - Renderizador principal: **Direct3D 11 (`preview_d3d11.rs`)** con texturas `R8_UNORM`
//!   y `R8G8_UNORM`, shader HLSL precompilado `NV12 → RGB` (BT.709/BT.601) y VSync.
//!   Cero conversiones `NV12 → RGBA → BGRA` en CPU.
//! - Respaldo automático transparente: GDI `StretchDIBits` (`HALFTONE`) si el equipo no
//!   dispone de Direct3D 11 o se pierde el dispositivo gráfico.
//! - Barra de título oscura nativa de Windows 10/11 (`DWMWA_USE_IMMERSIVE_DARK_MODE`).
//! - Controles rápidos: clic derecho (menú contextual), doble clic / F / F11 para
//!   pantalla completa, y atajos de teclado (`T` fijar encima, `M` espejo, `P` pausar,
//!   `C` cambiar cámara, `O` orientación, `L` linterna, `H` ocultar ventana).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use super::preview_d3d11::D3d11Preview;
use crate::decoder::{self, Nv12Color};

type Hwnd = *mut c_void;
type Hdc = *mut c_void;
type Hinstance = *mut c_void;
type Hicon = *mut c_void;
type Hcursor = *mut c_void;
type Hbrush = *mut c_void;
type Hmenu = *mut c_void;
type Hmonitor = *mut c_void;
type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

const CS_VREDRAW: u32 = 0x0001;
const CS_HREDRAW: u32 = 0x0002;
const CS_DBLCLKS: u32 = 0x0008;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const SW_SHOWNORMAL: i32 = 1;
const SPI_GETWORKAREA: u32 = 0x0030;
const IMAGE_ICON: u32 = 1;
const LR_DEFAULTSIZE: u32 = 0x0040;
const LR_SHARED: u32 = 0x8000;
const IDC_ARROW: usize = 32512;
const IDI_APP_ICON: usize = 32512;
const GWL_STYLE: i32 = -16;
const GWLP_USERDATA: i32 = -21;

const HWND_TOPMOST: Hwnd = -1isize as Hwnd;
const HWND_NOTOPMOST: Hwnd = -2isize as Hwnd;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;
const SWP_NOOWNERZORDER: u32 = 0x0200;

const MONITOR_DEFAULTTONEAREST: u32 = 2;
const HALFTONE: i32 = 4;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
const BI_RGB: u32 = 0;

const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_GETMINMAXINFO: u32 = 0x0024;
const SIZE_MINIMIZED: usize = 1;
const WM_CONTEXTMENU: u32 = 0x007B;
const WM_KEYDOWN: u32 = 0x0100;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_APP_FRAME: u32 = 0x8001;
const WM_APP_CLOSE: u32 = 0x8002;
const WM_APP_SYNC: u32 = 0x8003;

const MF_STRING: u32 = 0x0000;
const MF_GRAYED: u32 = 0x0001;
const MF_CHECKED: u32 = 0x0008;
const MF_SEPARATOR: u32 = 0x0800;
const TPM_LEFTALIGN: u32 = 0x0000;
const TPM_RETURNCMD: u32 = 0x0100;
const TPM_RIGHTBUTTON: u32 = 0x0002;

const VK_ESCAPE: usize = 0x1B;
const VK_F11: usize = 0x7A;

const CMD_TOPMOST: usize = 1;
const CMD_MIRROR: usize = 2;
const CMD_PAUSE: usize = 3;
const CMD_FACING: usize = 4;
const CMD_ORIENT: usize = 5;
const CMD_TORCH: usize = 6;
const CMD_FULLSCREEN: usize = 7;
const CMD_HIDE: usize = 8;
const CMD_STOP: usize = 9;
const CMD_SCREEN_OFF: usize = 10;

/// Color de fondo oscuro (`#0b1512` en formato Win32 `COLORREF` 0x00BBGGRR).
const BG_COLORREF: u32 = 0x0012_150B;

/// Acciones disparadas desde el menú contextual o atajos de `scrcpy Cámara`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewAction {
    ToggleTopmost,
    ToggleMirror,
    TogglePause,
    ToggleScreenOff,
    SwitchFacing,
    ToggleOrientation,
    ToggleTorch,
    HideWindow,
    StopSession,
}

/// Estado sincronizado para etiquetas/checks del menú contextual y el título.
#[derive(Debug, Clone, Copy, Default)]
pub struct PreviewMenuState {
    pub topmost: bool,
    pub mirror: bool,
    pub paused: bool,
    pub screen_off: bool,
    pub is_back: bool,
    pub torch: bool,
    pub is_vertical: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct MinMaxInfo {
    pt_reserved: Point,
    pt_max_size: Point,
    pt_max_position: Point,
    pt_min_track_size: Point,
    pt_max_track_size: Point,
}

#[repr(C)]
struct MonitorInfo {
    cb_size: u32,
    rc_monitor: Rect,
    rc_work: Rect,
    dw_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WindowPlacement {
    length: u32,
    flags: u32,
    show_cmd: u32,
    pt_min_position: Point,
    pt_max_position: Point,
    rc_normal_position: Rect,
}

impl Default for WindowPlacement {
    fn default() -> Self {
        Self {
            length: std::mem::size_of::<Self>() as u32,
            flags: 0,
            show_cmd: 0,
            pt_min_position: Point::default(),
            pt_max_position: Point::default(),
            rc_normal_position: Rect::default(),
        }
    }
}

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: WndProc,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: Hinstance,
    h_icon: Hicon,
    h_cursor: Hcursor,
    hbr_background: Hbrush,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: Hicon,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct PaintStruct {
    hdc: Hdc,
    f_erase: i32,
    rc_paint: Rect,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
pub(super) struct BitmapInfoHeader {
    pub(super) bi_size: u32,
    pub(super) bi_width: i32,
    pub(super) bi_height: i32,
    pub(super) bi_planes: u16,
    pub(super) bi_bit_count: u16,
    pub(super) bi_compression: u32,
    pub(super) bi_size_image: u32,
    pub(super) bi_x_pels_per_meter: i32,
    pub(super) bi_y_pels_per_meter: i32,
    pub(super) bi_clr_used: u32,
    pub(super) bi_clr_important: u32,
}

#[repr(C)]
pub(super) struct BitmapInfo {
    pub(super) header: BitmapInfoHeader,
    pub(super) colors: [u32; 1],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> Hinstance;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Hwnd,
        menu: Hmenu,
        instance: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn ShowWindow(hwnd: Hwnd, cmd_show: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn IsIconic(hwnd: Hwnd) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(exit_code: i32);
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn PostMessageW(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
    fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> Hdc;
    fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: i32, ex_style: u32) -> i32;
    fn SetWindowPos(
        hwnd: Hwnd,
        insert_after: Hwnd,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn SetWindowTextW(hwnd: Hwnd, lp_string: *const u16) -> i32;
    fn GetWindowPlacement(hwnd: Hwnd, lpwndpl: *mut WindowPlacement) -> i32;
    fn SetWindowPlacement(hwnd: Hwnd, lpwndpl: *const WindowPlacement) -> i32;
    fn MonitorFromWindow(hwnd: Hwnd, dw_flags: u32) -> Hmonitor;
    fn GetMonitorInfoW(hmonitor: Hmonitor, lpmi: *mut MonitorInfo) -> i32;
    fn GetCursorPos(lp_point: *mut Point) -> i32;
    fn CreatePopupMenu() -> Hmenu;
    fn AppendMenuW(hmenu: Hmenu, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16) -> i32;
    fn TrackPopupMenu(
        hmenu: Hmenu,
        u_flags: u32,
        x: i32,
        y: i32,
        n_reserved: i32,
        hwnd: Hwnd,
        prc_rect: *const Rect,
    ) -> i32;
    fn DestroyMenu(hmenu: Hmenu) -> i32;
    fn FillRect(hdc: Hdc, rect: *const Rect, hbr: Hbrush) -> i32;
    fn SystemParametersInfoW(action: u32, param: u32, pv_param: *mut c_void, f_win_ini: u32) -> i32;
    fn LoadCursorW(instance: Hinstance, cursor_name: *const u16) -> Hcursor;
    fn LoadIconW(instance: Hinstance, icon_name: *const u16) -> Hicon;
    fn LoadImageW(
        instance: Hinstance,
        name: *const u16,
        img_type: u32,
        cx: i32,
        cy: i32,
        fu_load: u32,
    ) -> *mut c_void;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, new_long: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateSolidBrush(color: u32) -> Hbrush;
    pub(super) fn DeleteObject(obj: *mut c_void) -> i32;
    pub(super) fn SetStretchBltMode(hdc: Hdc, mode: i32) -> i32;
    fn SetBrushOrgEx(hdc: Hdc, x: i32, y: i32, pt: *mut Point) -> i32;
    pub(super) fn StretchDIBits(
        hdc: Hdc,
        x_dest: i32,
        y_dest: i32,
        dest_width: i32,
        dest_height: i32,
        x_src: i32,
        y_src: i32,
        src_width: i32,
        src_height: i32,
        bits: *const c_void,
        bmi: *const BitmapInfo,
        usage: u32,
        rop: u32,
    ) -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: Hwnd,
        dw_attribute: u32,
        pv_attribute: *const c_void,
        cb_attribute: u32,
    ) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) fn rgba_to_bgra(rgba: &[u8], bgra: &mut Vec<u8>) {
    if bgra.len() != rgba.len() {
        bgra.resize(rgba.len(), 0);
    }
    let (dst_px, _) = bgra.as_chunks_mut::<4>();
    let (src_px, _) = rgba.as_chunks::<4>();
    for (dst, src) in dst_px.iter_mut().zip(src_px.iter()) {
        *dst = [src[2], src[1], src[0], 255];
    }
}

/// Construye el título descriptivo de la ventana según su estado en vivo.
fn format_window_title(base: &str, state: PreviewMenuState) -> String {
    let mut tags = Vec::new();
    if state.paused {
        tags.push("Pausada");
    }
    if state.topmost {
        tags.push("Fijada");
    }
    if tags.is_empty() {
        base.to_string()
    } else {
        format!("{base} · {}", tags.join(" · "))
    }
}

/// Calcula el rectángulo centrado `(x, y, w, h)` manteniendo la relación de
/// aspecto exacta de `(src_w, src_h)` dentro de `(dst_w, dst_h)`.
pub(super) fn fit_aspect_rect(dst_w: i32, dst_h: i32, src_w: u32, src_h: u32) -> (i32, i32, i32, i32) {
    if dst_w <= 0 || dst_h <= 0 || src_w == 0 || src_h == 0 {
        return (0, 0, dst_w.max(0), dst_h.max(0));
    }
    let sw = src_w as i64;
    let sh = src_h as i64;
    let dw = dst_w as i64;
    let dh = dst_h as i64;

    let (w, h) = if dw * sh > dh * sw {
        // La ventana es más ancha que el vídeo: barras laterales.
        let h = dh;
        let w = (dh * sw / sh).max(1);
        (w, h)
    } else {
        // La ventana es más alta que el vídeo: barras arriba/abajo.
        let w = dw;
        let h = (dw * sh / sw).max(1);
        (w, h)
    };
    let x = ((dw - w) / 2) as i32;
    let y = ((dh - h) / 2) as i32;
    (x, y, w as i32, h as i32)
}

/// Calcula un tamaño inicial cómodo dentro del área de trabajo sin tapar toda la pantalla.
fn initial_client_size(work_w: i32, work_h: i32, vid_w: u32, vid_h: u32) -> (i32, i32) {
    let max_w = ((work_w as f64) * 0.72).max(480.0);
    let max_h = ((work_h as f64) * 0.78).max(360.0);
    let vw = (vid_w.max(320)) as f64;
    let vh = (vid_h.max(240)) as f64;
    let scale = (max_w / vw).min(max_h / vh).min(1.0);
    let cw = (vw * scale).round().max(360.0) as i32;
    let ch = (vh * scale).round().max(240.0) as i32;
    (cw, ch)
}

#[derive(Default)]
struct FrameSlot {
    width: u32,
    height: u32,
    color: Nv12Color,
    nv12: Vec<u8>,
    dirty: bool,
}

type CloseCb = Arc<dyn Fn() + Send + Sync>;
type ActionCb = Arc<dyn Fn(PreviewAction) + Send + Sync>;

struct SharedState {
    hwnd: AtomicIsize,
    closed: AtomicBool,
    programmatic_close: AtomicBool,
    frame_pending: AtomicBool,
    base_title: String,
    menu_state: Mutex<PreviewMenuState>,
    slot: Mutex<FrameSlot>,
    on_close: Mutex<Option<CloseCb>>,
    on_action: Mutex<Option<ActionCb>>,
}

struct WindowLocal {
    shared: Arc<SharedState>,
    bg_brush: Hbrush,
    d3d: Option<D3d11Preview>,
    d3d_failed: bool,
    width: u32,
    height: u32,
    color: Nv12Color,
    has_frame: bool,
    nv12_buf: Vec<u8>,
    // Buffers de respaldo GDI: 0 bytes asignados mientras Direct3D 11 esté activo.
    gdi_rgba: Vec<u8>,
    gdi_bgra: Vec<u8>,
    fullscreen: bool,
    saved_placement: WindowPlacement,
    saved_style: isize,
}

/// Handle seguro entre hilos para la ventana de vista previa `scrcpy Cámara`.
pub struct PreviewWindow {
    shared: Arc<SharedState>,
}

impl PreviewWindow {
    /// Abre la ventana nativa en su propio hilo Win32 y espera a que el `HWND` esté listo.
    pub fn open(
        init_w: u32,
        init_h: u32,
        title: &str,
        initial_state: PreviewMenuState,
        on_user_close: CloseCb,
        on_action: ActionCb,
    ) -> Result<Arc<Self>, String> {
        let shared = Arc::new(SharedState {
            hwnd: AtomicIsize::new(0),
            closed: AtomicBool::new(false),
            programmatic_close: AtomicBool::new(false),
            frame_pending: AtomicBool::new(false),
            base_title: title.to_string(),
            menu_state: Mutex::new(initial_state),
            slot: Mutex::new(FrameSlot::default()),
            on_close: Mutex::new(Some(on_user_close)),
            on_action: Mutex::new(Some(on_action)),
        });

        let (tx, rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let shared_t = shared.clone();

        std::thread::Builder::new()
            .name("vcam-preview".into())
            .spawn(move || {
                run_window_thread(shared_t, init_w, init_h, tx);
            })
            .map_err(|e| format!("No se pudo crear el hilo de vista previa: {e}"))?;

        match rx.recv() {
            Ok(Ok(hwnd)) => {
                shared.hwnd.store(hwnd, Ordering::SeqCst);
                Ok(Arc::new(Self { shared }))
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err("La ventana de vista previa terminó antes de abrirse".into()),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// true si la ventana está abierta y no minimizada (permite omitir conversión NV12→RGBA si está oculta/minimizada).
    pub fn is_visible_active(&self) -> bool {
        if self.shared.closed.load(Ordering::Relaxed) {
            return false;
        }
        let hwnd = self.shared.hwnd.load(Ordering::Relaxed);
        if hwnd == 0 {
            return false;
        }
        unsafe { IsIconic(hwnd as Hwnd) == 0 }
    }

    /// Cambia la callback invocada si el usuario cierra la ventana (útil al
    /// relanzar el stream en vivo sin cerrar la ventana).
    pub fn set_on_close(&self, cb: CloseCb) {
        *self.shared.on_close.lock().unwrap() = Some(cb);
    }

    /// Cambia la callback invocada para acciones del menú contextual y atajos.
    pub fn set_on_action(&self, cb: ActionCb) {
        *self.shared.on_action.lock().unwrap() = Some(cb);
    }

    /// Actualiza estado de menú contextual, *Siempre encima* y título de la ventana.
    pub fn set_menu_state(&self, state: PreviewMenuState) {
        *self.shared.menu_state.lock().unwrap() = state;
        let hwnd = self.shared.hwnd.load(Ordering::Relaxed);
        if hwnd != 0 && !self.shared.closed.load(Ordering::Relaxed) {
            unsafe {
                PostMessageW(hwnd as Hwnd, WM_APP_SYNC, 0, 0);
            }
        }
    }

    /// Entrega el último frame NV12 compacto sin bloquear nunca al hilo decodificador.
    pub fn submit_nv12(&self, w: u32, h: u32, nv12: &[u8], color: Nv12Color) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        let hwnd = self.shared.hwnd.load(Ordering::Relaxed);
        if hwnd == 0 {
            return;
        }
        unsafe {
            if IsIconic(hwnd as Hwnd) != 0 {
                return;
            }
        }
        let Ok(mut slot) = self.shared.slot.try_lock() else {
            return;
        };
        if slot.nv12.len() != nv12.len() {
            slot.nv12.resize(nv12.len(), 128);
        }
        slot.nv12.copy_from_slice(nv12);
        slot.width = w;
        slot.height = h;
        slot.color = color;
        slot.dirty = true;
        drop(slot);

        if !self.shared.frame_pending.swap(true, Ordering::AcqRel) {
            unsafe {
                PostMessageW(hwnd as Hwnd, WM_APP_FRAME, 0, 0);
            }
        }
    }

    /// Cierra la ventana programáticamente (no dispara `on_user_close`).
    pub fn close(&self) {
        self.shared.programmatic_close.store(true, Ordering::SeqCst);
        self.shared.closed.store(true, Ordering::SeqCst);
        let hwnd = self.shared.hwnd.swap(0, Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as Hwnd, WM_APP_CLOSE, 0, 0);
            }
        }
    }
}

impl Drop for PreviewWindow {
    fn drop(&mut self) {
        self.close();
    }
}

fn ensure_window_class(hinst: Hinstance) -> Result<(), String> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| unsafe {
            let class_name = to_wide("ScrcpyGuiCamPreview");
            let app_icon = LoadImageW(
                hinst,
                IDI_APP_ICON as *const u16,
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            );
            let fallback_icon = if app_icon.is_null() {
                LoadIconW(std::ptr::null_mut(), IDI_APP_ICON as *const u16)
            } else {
                app_icon
            };
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfn_wnd_proc: wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: fallback_icon,
                h_cursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW as *const u16),
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: fallback_icon,
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("RegisterClassExW falló para la ventana de cámara".into());
            }
            Ok(())
        })
        .clone()
}

fn work_area() -> Rect {
    let mut rc = Rect { left: 0, top: 0, right: 1920, bottom: 1040 };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rc as *mut Rect as *mut c_void, 0);
    }
    rc
}

unsafe fn sync_window_chrome(hwnd: Hwnd, shared: &SharedState) {
    unsafe {
        let st = *shared.menu_state.lock().unwrap();
        let insert_after = if st.topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        SetWindowPos(
            hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let title_w = to_wide(&format_window_title(&shared.base_title, st));
        SetWindowTextW(hwnd, title_w.as_ptr());
    }
}

unsafe fn toggle_fullscreen(hwnd: Hwnd, local: &mut WindowLocal) {
    unsafe {
        if !local.fullscreen {
            local.saved_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            local.saved_placement = WindowPlacement::default();
            GetWindowPlacement(hwnd, &mut local.saved_placement);
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                rc_monitor: Rect::default(),
                rc_work: Rect::default(),
                dw_flags: 0,
            };
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let st = *local.shared.menu_state.lock().unwrap();
                let insert_after = if st.topmost { HWND_TOPMOST } else { std::ptr::null_mut() };
                SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE) as isize);
                SetWindowPos(
                    hwnd,
                    insert_after,
                    mi.rc_monitor.left,
                    mi.rc_monitor.top,
                    mi.rc_monitor.right - mi.rc_monitor.left,
                    mi.rc_monitor.bottom - mi.rc_monitor.top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED | if st.topmost { 0 } else { SWP_NOZORDER },
                );
                local.fullscreen = true;
            }
        } else {
            let restore_style = if local.saved_style != 0 {
                local.saved_style
            } else {
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE) as isize
            };
            SetWindowLongPtrW(hwnd, GWL_STYLE, restore_style);
            SetWindowPlacement(hwnd, &local.saved_placement);
            let st = *local.shared.menu_state.lock().unwrap();
            let insert_after = if st.topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
            SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
            local.fullscreen = false;
        }
    }
}

fn dispatch_action(shared: &SharedState, action: PreviewAction) {
    if let Some(cb) = shared.on_action.lock().unwrap().clone() {
        cb(action);
    }
}

unsafe fn show_context_menu(hwnd: Hwnd, local: &mut WindowLocal, mut x: i32, mut y: i32) {
    unsafe {
        if x == -1 && y == -1 {
            let mut pt = Point::default();
            GetCursorPos(&mut pt);
            x = pt.x;
            y = pt.y;
        }
        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return;
        }
        let st = *local.shared.menu_state.lock().unwrap();
        let add = |flags: u32, id: usize, label: &str| {
            let w = to_wide(label);
            AppendMenuW(hmenu, flags, id, w.as_ptr());
        };
        let chk = |on: bool| if on { MF_STRING | MF_CHECKED } else { MF_STRING };

        add(chk(st.topmost), CMD_TOPMOST, "Siempre encima\tT");
        add(chk(st.mirror), CMD_MIRROR, "Efecto espejo\tM");
        add(chk(st.paused), CMD_PAUSE, "Pausar webcam (privacidad)\tP");
        add(chk(st.screen_off), CMD_SCREEN_OFF, "Apagar pantalla del teléfono (ahorro)\tS");
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
        add(
            MF_STRING,
            CMD_FACING,
            if st.is_back { "Cambiar a cámara frontal\tC" } else { "Cambiar a cámara trasera\tC" },
        );
        add(
            MF_STRING,
            CMD_ORIENT,
            if st.is_vertical { "Cambiar a horizontal (16:9)\tO" } else { "Cambiar a vertical (9:16)\tO" },
        );
        add(
            if st.is_back { chk(st.torch) } else { MF_STRING | MF_GRAYED },
            CMD_TORCH,
            "Linterna\tL",
        );
        add(chk(local.fullscreen), CMD_FULLSCREEN, "Pantalla completa\tF");
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
        add(MF_STRING, CMD_HIDE, "Ocultar ventana (seguir como webcam)\tH");
        add(MF_STRING, CMD_STOP, "Detener cámara");

        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            x,
            y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(hmenu);

        match cmd {
            CMD_TOPMOST => dispatch_action(&local.shared, PreviewAction::ToggleTopmost),
            CMD_MIRROR => dispatch_action(&local.shared, PreviewAction::ToggleMirror),
            CMD_PAUSE => dispatch_action(&local.shared, PreviewAction::TogglePause),
            CMD_SCREEN_OFF => dispatch_action(&local.shared, PreviewAction::ToggleScreenOff),
            CMD_FACING => dispatch_action(&local.shared, PreviewAction::SwitchFacing),
            CMD_ORIENT => dispatch_action(&local.shared, PreviewAction::ToggleOrientation),
            CMD_TORCH => dispatch_action(&local.shared, PreviewAction::ToggleTorch),
            CMD_FULLSCREEN => toggle_fullscreen(hwnd, local),
            CMD_HIDE => dispatch_action(&local.shared, PreviewAction::HideWindow),
            CMD_STOP => dispatch_action(&local.shared, PreviewAction::StopSession),
            _ => {}
        }
    }
}

fn run_window_thread(
    shared: Arc<SharedState>,
    init_w: u32,
    init_h: u32,
    ready: mpsc::SyncSender<Result<isize, String>>,
) {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        if let Err(e) = ensure_window_class(hinst) {
            let _ = ready.send(Err(e));
            return;
        }

        let wa = work_area();
        let (cw, ch) = initial_client_size(wa.right - wa.left, wa.bottom - wa.top, init_w, init_h);
        let mut rc = Rect { left: 0, top: 0, right: cw, bottom: ch };
        AdjustWindowRectEx(&mut rc, WS_OVERLAPPEDWINDOW, 0, 0);
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;
        let x = wa.left + ((wa.right - wa.left) - win_w) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - win_h) / 2;

        let class_name = to_wide("ScrcpyGuiCamPreview");
        let st = *shared.menu_state.lock().unwrap();
        let title_w = to_wide(&format_window_title(&shared.base_title, st));
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title_w.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            win_w,
            win_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err("No se pudo crear la ventana de vista previa".into()));
            return;
        }

        // Barra de título oscura nativa (Windows 10 2004+ / Windows 11).
        let dark: i32 = 1;
        if DwmSetWindowAttribute(hwnd, 20, &dark as *const i32 as *const c_void, 4) != 0 {
            let _ = DwmSetWindowAttribute(hwnd, 19, &dark as *const i32 as *const c_void, 4);
        }

        let bg_brush = CreateSolidBrush(BG_COLORREF);
        let mut d3d = D3d11Preview::new(hwnd, cw.max(1) as u32, ch.max(1) as u32).ok();
        let d3d_failed = d3d.is_none();
        if let Some(ref mut gpu) = d3d {
            let _ = gpu.draw_and_present(cw.max(1) as u32, ch.max(1) as u32, 0);
        }
        let local = Box::new(WindowLocal {
            shared: shared.clone(),
            bg_brush,
            d3d,
            d3d_failed,
            width: init_w,
            height: init_h,
            color: Nv12Color::default(),
            has_frame: false,
            nv12_buf: Vec::new(),
            gdi_rgba: Vec::new(),
            gdi_bgra: Vec::new(),
            fullscreen: false,
            saved_placement: WindowPlacement::default(),
            saved_style: 0,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(local) as isize);

        ShowWindow(hwnd, SW_SHOWNORMAL);
        if st.topmost {
            sync_window_chrome(hwnd, &shared);
        }
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);

        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        shared.closed.store(true, Ordering::SeqCst);
        shared.hwnd.store(0, Ordering::SeqCst);
    }
}

unsafe fn resize_for_orientation_change(hwnd: Hwnd, new_w: u32, new_h: u32) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            return;
        }
        let wa = work_area();
        let (cw, ch) = initial_client_size(wa.right - wa.left, wa.bottom - wa.top, new_w, new_h);
        let mut adj = Rect { left: 0, top: 0, right: cw, bottom: ch };
        AdjustWindowRectEx(&mut adj, WS_OVERLAPPEDWINDOW, 0, 0);
        let win_w = adj.right - adj.left;
        let win_h = adj.bottom - adj.top;

        let mut cur = Rect::default();
        GetWindowRect(hwnd, &mut cur);
        let cx = (cur.left + cur.right) / 2;
        let cy = (cur.top + cur.bottom) / 2;
        let x = (cx - win_w / 2).clamp(wa.left, (wa.right - win_w).max(wa.left));
        let y = (cy - win_h / 2).clamp(wa.top, (wa.bottom - win_h).max(wa.top));

        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            win_w,
            win_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn refresh_gdi_from_nv12(local: &mut WindowLocal) {
    if !local.has_frame || local.nv12_buf.is_empty() || local.width == 0 || local.height == 0 {
        return;
    }
    if decoder::nv12_to_rgba_into(local.width, local.height, &local.nv12_buf, local.color, &mut local.gdi_rgba).is_ok() {
        rgba_to_bgra(&local.gdi_rgba, &mut local.gdi_bgra);
    }
}

/// Dibuja mediante Direct3D 11; si el driver GPU se reinicia (`DEVICE_REMOVED`) intenta
/// recrear el dispositivo una vez y, si vuelve a fallar, cae de forma transparente a GDI.
unsafe fn render_d3d_or_fallback(hwnd: Hwnd, local: &mut WindowLocal, cw: i32, ch: i32, sync: u32) -> bool {
    if cw <= 0 || ch <= 0 {
        return local.d3d.is_some();
    }
    let Some(ref mut d3d) = local.d3d else {
        return false;
    };
    match d3d.draw_and_present(cw as u32, ch as u32, sync) {
        Ok(()) => true,
        Err(false) => true,
        Err(true) => {
            // Reintentar una vez tras reinicio del driver GPU o cambio de sesión.
            local.d3d = None;
            if !local.d3d_failed
                && let Ok(mut rebuilt) = D3d11Preview::new(hwnd, cw as u32, ch as u32)
            {
                if local.has_frame && !local.nv12_buf.is_empty() {
                    let _ = rebuilt.upload_nv12(local.width, local.height, &local.nv12_buf, local.color);
                }
                if rebuilt.draw_and_present(cw as u32, ch as u32, 0).is_ok() {
                    local.d3d = Some(rebuilt);
                    return true;
                }
            }
            // Fallback limpio a GDI sin congelar la ventana.
            local.d3d_failed = true;
            refresh_gdi_from_nv12(local);
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            false
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> isize {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowLocal;
        match msg {
            WM_ERASEBKGND => 1,
            WM_GETMINMAXINFO => {
                let mmi = &mut *(l_param as *mut MinMaxInfo);
                mmi.pt_min_track_size.x = 320;
                mmi.pt_min_track_size.y = 240;
                0
            }
            WM_SIZE => {
                if !ptr.is_null() && w_param != SIZE_MINIMIZED {
                    let local = &mut *ptr;
                    if local.d3d.is_some() {
                        let cw = (l_param & 0xFFFF) as i32;
                        let ch = ((l_param >> 16) & 0xFFFF) as i32;
                        let _ = render_d3d_or_fallback(hwnd, local, cw, ch, 0);
                    }
                }
                0
            }
            WM_APP_SYNC => {
                if !ptr.is_null() {
                    let local = &*ptr;
                    sync_window_chrome(hwnd, &local.shared);
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                if !ptr.is_null() {
                    let local = &mut *ptr;
                    toggle_fullscreen(hwnd, local);
                }
                0
            }
            WM_CONTEXTMENU => {
                if !ptr.is_null() {
                    let local = &mut *ptr;
                    let x = (l_param as i16) as i32;
                    let y = ((l_param >> 16) as i16) as i32;
                    show_context_menu(hwnd, local, x, y);
                }
                0
            }
            WM_KEYDOWN => {
                if !ptr.is_null() {
                    let local = &mut *ptr;
                    match w_param {
                        VK_ESCAPE if local.fullscreen => toggle_fullscreen(hwnd, local),
                        VK_F11 | 0x46 => toggle_fullscreen(hwnd, local), // F / F11
                        0x54 => dispatch_action(&local.shared, PreviewAction::ToggleTopmost), // T
                        0x4D => dispatch_action(&local.shared, PreviewAction::ToggleMirror), // M
                        0x50 => dispatch_action(&local.shared, PreviewAction::TogglePause), // P
                        0x53 => dispatch_action(&local.shared, PreviewAction::ToggleScreenOff), // S
                        0x43 => dispatch_action(&local.shared, PreviewAction::SwitchFacing), // C
                        0x4F => dispatch_action(&local.shared, PreviewAction::ToggleOrientation), // O
                        0x4C => dispatch_action(&local.shared, PreviewAction::ToggleTorch), // L
                        0x48 => dispatch_action(&local.shared, PreviewAction::HideWindow), // H
                        _ => {}
                    }
                }
                0
            }
            WM_APP_FRAME => {
                if !ptr.is_null() {
                    let local = &mut *ptr;
                    local.shared.frame_pending.store(false, Ordering::Release);
                    let mut flipped_aspect = false;
                    let mut updated = false;
                    if let Ok(mut slot) = local.shared.slot.lock()
                        && slot.dirty
                        && slot.width > 0
                        && slot.height > 0
                    {
                        let prev_landscape = local.width >= local.height;
                        let next_landscape = slot.width >= slot.height;
                        if local.has_frame && prev_landscape != next_landscape && !local.fullscreen {
                            flipped_aspect = true;
                        }
                        local.width = slot.width;
                        local.height = slot.height;
                        local.color = slot.color;
                        // Intercambio O(1) de buffers para retener el mutex < 1 μs.
                        std::mem::swap(&mut local.nv12_buf, &mut slot.nv12);
                        slot.dirty = false;
                        local.has_frame = true;
                        updated = true;
                    }
                    if flipped_aspect {
                        resize_for_orientation_change(hwnd, local.width, local.height);
                    }
                    if updated {
                        if let Some(ref mut d3d) = local.d3d {
                            if d3d
                                .upload_nv12(local.width, local.height, &local.nv12_buf, local.color)
                                .is_ok()
                            {
                                let mut client = Rect::default();
                                GetClientRect(hwnd, &mut client);
                                let cw = client.right - client.left;
                                let ch = client.bottom - client.top;
                                let _ = render_d3d_or_fallback(hwnd, local, cw, ch, 1);
                            } else {
                                local.d3d = None;
                                local.d3d_failed = true;
                                refresh_gdi_from_nv12(local);
                                InvalidateRect(hwnd, std::ptr::null(), 0);
                            }
                        } else {
                            refresh_gdi_from_nv12(local);
                            InvalidateRect(hwnd, std::ptr::null(), 0);
                        }
                    }
                }
                0
            }
            WM_PAINT => {
                let mut ps: PaintStruct = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut client = Rect::default();
                GetClientRect(hwnd, &mut client);
                let cw = client.right - client.left;
                let ch = client.bottom - client.top;

                if !ptr.is_null() {
                    let local = &mut *ptr;
                    if local.d3d.is_some() && render_d3d_or_fallback(hwnd, local, cw, ch, 0) {
                        EndPaint(hwnd, &ps);
                        return 0;
                    }
                    if !local.gdi_bgra.is_empty() && local.width > 0 && local.height > 0 {
                        let (dx, dy, dw, dh) = fit_aspect_rect(cw, ch, local.width, local.height);
                        // Rellenar solo los márgenes laterales/verticales para evitar parpadeo.
                        if dy > 0 {
                            let top = Rect { left: 0, top: 0, right: cw, bottom: dy };
                            let bot = Rect { left: 0, top: dy + dh, right: cw, bottom: ch };
                            FillRect(hdc, &top, local.bg_brush);
                            FillRect(hdc, &bot, local.bg_brush);
                        }
                        if dx > 0 {
                            let left = Rect { left: 0, top: 0, right: dx, bottom: ch };
                            let right = Rect { left: dx + dw, top: 0, right: cw, bottom: ch };
                            FillRect(hdc, &left, local.bg_brush);
                            FillRect(hdc, &right, local.bg_brush);
                        }

                        let bmi = BitmapInfo {
                            header: BitmapInfoHeader {
                                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                                bi_width: local.width as i32,
                                bi_height: -(local.height as i32), // top-down
                                bi_planes: 1,
                                bi_bit_count: 32,
                                bi_compression: BI_RGB,
                                bi_size_image: local.gdi_bgra.len() as u32,
                                bi_x_pels_per_meter: 0,
                                bi_y_pels_per_meter: 0,
                                bi_clr_used: 0,
                                bi_clr_important: 0,
                            },
                            colors: [0],
                        };
                        SetStretchBltMode(hdc, HALFTONE);
                        SetBrushOrgEx(hdc, 0, 0, std::ptr::null_mut());
                        StretchDIBits(
                            hdc,
                            dx,
                            dy,
                            dw,
                            dh,
                            0,
                            0,
                            local.width as i32,
                            local.height as i32,
                            local.gdi_bgra.as_ptr() as *const c_void,
                            &bmi,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                    } else {
                        FillRect(hdc, &client, local.bg_brush);
                    }
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_APP_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_CLOSE => {
                if !ptr.is_null() {
                    let local = &*ptr;
                    local.shared.closed.store(true, Ordering::SeqCst);
                    local.shared.hwnd.store(0, Ordering::SeqCst);
                    if !local.shared.programmatic_close.load(Ordering::SeqCst)
                        && let Some(cb) = local.shared.on_close.lock().unwrap().clone()
                    {
                        cb();
                    }
                }
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let local = Box::from_raw(ptr);
                    if !local.bg_brush.is_null() {
                        DeleteObject(local.bg_brush);
                    }
                }
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_struct_sizes_match_abi() {
        assert_eq!(std::mem::size_of::<BitmapInfoHeader>(), 40);
        assert_eq!(std::mem::size_of::<Rect>(), 16);
        assert_eq!(std::mem::size_of::<Point>(), 8);
        assert_eq!(std::mem::size_of::<MonitorInfo>(), 40);
        assert_eq!(std::mem::size_of::<WindowPlacement>(), 44);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<WndClassExW>(), 80);
            assert_eq!(std::mem::size_of::<PaintStruct>(), 72);
            assert_eq!(std::mem::size_of::<Msg>(), 48);
        }
    }

    #[test]
    fn fit_aspect_rect_preserves_ratio_and_centers() {
        let (x, y, w, h) = fit_aspect_rect(1000, 1000, 1920, 1080);
        assert_eq!((x, w), (0, 1000));
        assert_eq!(h, 562);
        assert_eq!(y, 219);

        let (x, y, w, h) = fit_aspect_rect(1000, 1000, 1080, 1920);
        assert_eq!((y, h), (0, 1000));
        assert_eq!(w, 562);
        assert_eq!(x, 219);
    }

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue() {
        let src = [10u8, 20, 30, 128, 255, 0, 64, 0];
        let mut dst = Vec::new();
        rgba_to_bgra(&src, &mut dst);
        assert_eq!(dst, vec![30, 20, 10, 255, 64, 0, 255, 255]);
    }

    #[test]
    fn formats_dynamic_window_title() {
        let mut st = PreviewMenuState::default();
        assert_eq!(format_window_title("scrcpy Cámara", st), "scrcpy Cámara");
        st.topmost = true;
        assert_eq!(format_window_title("scrcpy Cámara", st), "scrcpy Cámara · Fijada");
        st.paused = true;
        assert_eq!(format_window_title("scrcpy Cámara", st), "scrcpy Cámara · Pausada · Fijada");
    }
}
