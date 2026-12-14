//! Ventana nativa ligera (Win32) para previsualizar la cámara mientras alimenta
//! simultáneamente la cámara virtual DirectShow (`Unity Video Capture`).
//!
//! Diseño sin bloqueo:
//! - El hilo decodificador copia el frame RGBA al slot sólo si el hilo de la
//!   ventana está libre (`try_lock`); nunca frena ni retrasa a Unity Capture.
//! - La ventana convierte RGBA → BGRA en su propio hilo y pinta con `StretchDIBits`
//!   (`HALFTONE`), conservando la relación de aspecto (16:9, 9:16 vertical, etc.)
//!   con barras oscuras `#0b1512` y sin parpadeos (`WM_ERASEBKGND` -> 1).
//! - Barra de título oscura nativa de Windows 10/11 (`DWMWA_USE_IMMERSIVE_DARK_MODE`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

type Hwnd = *mut c_void;
type Hdc = *mut c_void;
type Hinstance = *mut c_void;
type Hicon = *mut c_void;
type Hcursor = *mut c_void;
type Hbrush = *mut c_void;
type Hmenu = *mut c_void;
type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

const CS_VREDRAW: u32 = 0x0001;
const CS_HREDRAW: u32 = 0x0002;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const SW_SHOWNORMAL: i32 = 1;
const SPI_GETWORKAREA: u32 = 0x0030;
const IMAGE_ICON: u32 = 1;
const LR_DEFAULTSIZE: u32 = 0x0040;
const LR_SHARED: u32 = 0x8000;
const IDC_ARROW: usize = 32512;
const IDI_APP_ICON: usize = 32512;
const GWLP_USERDATA: i32 = -21;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const HALFTONE: i32 = 4;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
const BI_RGB: u32 = 0;

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_APP_FRAME: u32 = 0x8001;
const WM_APP_CLOSE: u32 = 0x8002;

/// Color de fondo oscuro (`#0b1512` en formato Win32 `COLORREF` 0x00BBGGRR).
const BG_COLORREF: u32 = 0x0012_150B;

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
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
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
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn SetStretchBltMode(hdc: Hdc, mode: i32) -> i32;
    fn SetBrushOrgEx(hdc: Hdc, x: i32, y: i32, pt: *mut Point) -> i32;
    fn StretchDIBits(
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

fn rgba_to_bgra(rgba: &[u8], bgra: &mut Vec<u8>) {
    if bgra.len() != rgba.len() {
        bgra.resize(rgba.len(), 0);
    }
    let (dst_px, _) = bgra.as_chunks_mut::<4>();
    let (src_px, _) = rgba.as_chunks::<4>();
    for (dst, src) in dst_px.iter_mut().zip(src_px.iter()) {
        *dst = [src[2], src[1], src[0], 255];
    }
}

/// Calcula el rectángulo centrado `(x, y, w, h)` manteniendo la relación de
/// aspecto exacta de `(src_w, src_h)` dentro de `(dst_w, dst_h)`.
fn fit_aspect_rect(dst_w: i32, dst_h: i32, src_w: u32, src_h: u32) -> (i32, i32, i32, i32) {
    if dst_w <= 0 || dst_h <= 0 || src_w == 0 || src_h == 0 {
        return (0, 0, dst_w.max(0), dst_h.max(0));
    }
    let sw = src_w as i64;
    let sh = src_h as i64;
    let dw = dst_w as i64;
    let dh = dst_h as i64;

    let (w, h) = if dw * sh > dh * sw {
        // Más ancho que el vídeo: barras laterales (pillarbox).
        (((dh * sw) / sh).max(1) as i32, dst_h)
    } else {
        // Más alto que el vídeo: barras arriba/abajo (letterbox).
        (dst_w, ((dw * sh) / sw).max(1) as i32)
    };
    let x = (dst_w - w) / 2;
    let y = (dst_h - h) / 2;
    (x, y, w, h)
}

/// Calcula un tamaño inicial cómodo dentro del área de trabajo de Windows.
fn initial_client_size(work_w: i32, work_h: i32, vid_w: u32, vid_h: u32) -> (i32, i32) {
    let vw = vid_w.max(1);
    let vh = vid_h.max(1);
    let max_w = ((work_w * 68) / 100).clamp(480, 1080);
    let max_h = ((work_h * 76) / 100).clamp(420, 820);
    let (_, _, cw, ch) = fit_aspect_rect(max_w, max_h, vw, vh);
    (cw.max(320), ch.max(240))
}

#[derive(Default)]
struct FrameSlot {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    dirty: bool,
}

struct SharedState {
    hwnd: AtomicIsize,
    closed: AtomicBool,
    programmatic_close: AtomicBool,
    frame_pending: AtomicBool,
    slot: Mutex<FrameSlot>,
    on_close: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Estado exclusivo del hilo de la ventana (sin bloqueos al pintar).
struct WindowLocal {
    shared: Arc<SharedState>,
    bg_brush: Hbrush,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// Controlador seguro entre hilos de la ventana `scrcpy Cámara`.
pub struct PreviewWindow {
    shared: Arc<SharedState>,
}

impl PreviewWindow {
    pub fn open(
        init_w: u32,
        init_h: u32,
        title: &str,
        on_user_close: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<Self>, String> {
        let shared = Arc::new(SharedState {
            hwnd: AtomicIsize::new(0),
            closed: AtomicBool::new(false),
            programmatic_close: AtomicBool::new(false),
            frame_pending: AtomicBool::new(false),
            slot: Mutex::new(FrameSlot::default()),
            on_close: Mutex::new(Some(on_user_close)),
        });

        let (tx, rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let shared_t = shared.clone();
        let title_owned = title.to_string();

        std::thread::Builder::new()
            .name("vcam-preview".into())
            .spawn(move || {
                run_window_thread(shared_t, init_w, init_h, &title_owned, tx);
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

    /// Cambia la callback invocada si el usuario cierra la ventana (útil al
    /// relanzar el stream en vivo sin cerrar la ventana).
    pub fn set_on_close(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.shared.on_close.lock().unwrap() = Some(cb);
    }

    /// Entrega el último frame RGBA sin bloquear nunca al hilo decodificador.
    pub fn submit_rgba(&self, w: u32, h: u32, rgba: &[u8]) {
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
        if slot.rgba.len() != rgba.len() {
            slot.rgba.resize(rgba.len(), 0);
        }
        slot.rgba.copy_from_slice(rgba);
        slot.width = w;
        slot.height = h;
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
                style: CS_HREDRAW | CS_VREDRAW,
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

fn run_window_thread(
    shared: Arc<SharedState>,
    init_w: u32,
    init_h: u32,
    title: &str,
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
        let title_w = to_wide(title);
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
        let local = Box::new(WindowLocal {
            shared: shared.clone(),
            bg_brush,
            width: init_w,
            height: init_h,
            bgra: Vec::new(),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(local) as isize);

        ShowWindow(hwnd, SW_SHOWNORMAL);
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
                        let had_frame = !local.bgra.is_empty();
                        let prev_landscape = local.width >= local.height;
                        let next_landscape = slot.width >= slot.height;
                        if had_frame && prev_landscape != next_landscape {
                            flipped_aspect = true;
                        }
                        local.width = slot.width;
                        local.height = slot.height;
                        rgba_to_bgra(&slot.rgba, &mut local.bgra);
                        slot.dirty = false;
                        updated = true;
                    }
                    if flipped_aspect {
                        resize_for_orientation_change(hwnd, local.width, local.height);
                    }
                    if updated {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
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
                    let local = &*ptr;
                    if !local.bgra.is_empty() && local.width > 0 && local.height > 0 {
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
                                bi_size_image: local.bgra.len() as u32,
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
                            local.bgra.as_ptr() as *const c_void,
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
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<WndClassExW>(), 80);
            assert_eq!(std::mem::size_of::<PaintStruct>(), 72);
            assert_eq!(std::mem::size_of::<Msg>(), 48);
        }
    }

    #[test]
    fn fit_aspect_rect_preserves_ratio_and_centers() {
        // 16:9 inside 1000x1000 -> letterboxed 1000x562 centered vertically
        let (x, y, w, h) = fit_aspect_rect(1000, 1000, 1920, 1080);
        assert_eq!((x, w), (0, 1000));
        assert_eq!(h, 562);
        assert_eq!(y, 219);

        // 9:16 vertical inside 1000x1000 -> pillarboxed 562x1000 centered horizontally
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
}
