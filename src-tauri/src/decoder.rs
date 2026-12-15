//! Decodificador de vídeo en proceso para la cámara virtual (Windows y Linux).
//!
//! Usa dinámicamente las librerías de FFmpeg ya instaladas (`avcodec-*.dll` /
//! `avutil-*.dll` junto a `scrcpy` en Windows, o `libavcodec.so.*` / `libavutil.so.*`
//! del sistema en Linux): sin dependencia dura en el binario ni tuberías `ffmpeg`.
//! Produce frames `NV12` compactos (empaquetado `YUV420P → NV12` con SSE2).
//!
//! Protocolo (servidor scrcpy con `send_frame_meta=true`): cada paquete va
//! precedido de 12 bytes: `pts_y_flags: u64 BE` + `tamaño: u32 BE`.
//!   bit 62 = paquete de configuración (SPS/PPS/VPS): se antepone al siguiente.

use std::ffi::{c_char, c_int, c_void, CString};
use std::io::Read;
use std::path::Path;
#[cfg(any(target_os = "windows", test))]
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

#[cfg(target_os = "windows")]
use libloading::os::windows::{Library, LOAD_WITH_ALTERED_SEARCH_PATH};
#[cfg(not(target_os = "windows"))]
use libloading::Library;
use yuvutils_rs::{
    rgba_to_yuv_nv12, yuv_nv12_to_rgba, BufferStoreMut, YuvBiPlanarImage, YuvBiPlanarImageMut,
    YuvConversionMode, YuvRange, YuvStandardMatrix,
};

const PACKET_FLAG_CONFIG: u64 = 1 << 62;
const AV_INPUT_BUFFER_PADDING_SIZE: usize = 64;
const MAX_PACKET: usize = 64 * 1024 * 1024;

const AV_CODEC_ID_H264: c_int = 27;
const AV_CODEC_ID_HEVC: c_int = 173;
const AV_PIX_FMT_YUV420P: c_int = 0;
const AV_PIX_FMT_YUVJ420P: c_int = 12;
const AV_PIX_FMT_NV12: c_int = 23;
const AVERROR_EAGAIN: c_int = -11;

/// Metadatos de color de un frame NV12 (rango + matriz).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nv12Color {
    pub full_range: bool,
    pub bt709: bool,
}

impl Default for Nv12Color {
    fn default() -> Self {
        Self { full_range: false, bt709: true }
    }
}

impl Nv12Color {
    pub fn to_yuvutils(self) -> (YuvRange, YuvStandardMatrix) {
        let range = if self.full_range { YuvRange::Full } else { YuvRange::Limited };
        let matrix = if self.bt709 { YuvStandardMatrix::Bt709 } else { YuvStandardMatrix::Bt601 };
        (range, matrix)
    }

    pub fn flags(self) -> u32 {
        (if self.full_range { 1 } else { 0 }) | (if self.bt709 { 2 } else { 0 })
    }
}

/// Tamaño en bytes de un buffer NV12 compacto (Y: w*h, UV intercalado: w*(h/2)).
#[inline]
pub fn nv12_byte_len(w: u32, h: u32) -> usize {
    let w = w as usize;
    let h = h as usize;
    w * h + (w.div_ceil(2) * 2) * h.div_ceil(2)
}

/// Empaqueta un frame planar `YUV420P` a `NV12` compacto (sin aritmética de color:
/// copia directa del plano Y + intercalado UV auto-vectorizable SIMD).
#[allow(clippy::too_many_arguments)]
pub fn pack_yuv420_to_nv12(
    w: u32,
    h: u32,
    y_plane: &[u8],
    y_stride: usize,
    u_plane: &[u8],
    u_stride: usize,
    v_plane: &[u8],
    v_stride: usize,
    dst: &mut Vec<u8>,
) {
    let width = w as usize;
    let height = h as usize;
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    let uv_row_bytes = cw * 2;
    let y_bytes = width * height;
    let need = y_bytes + uv_row_bytes * ch;
    if dst.len() != need {
        dst.resize(need, 128);
    }

    let (dst_y, dst_uv) = dst.split_at_mut(y_bytes);

    if y_stride == width {
        dst_y.copy_from_slice(&y_plane[..y_bytes]);
    } else {
        for row in 0..height {
            let src_off = row * y_stride;
            let dst_off = row * width;
            dst_y[dst_off..dst_off + width].copy_from_slice(&y_plane[src_off..src_off + width]);
        }
    }

    for row in 0..ch {
        let u_row = &u_plane[row * u_stride..row * u_stride + cw];
        let v_row = &v_plane[row * v_stride..row * v_stride + cw];
        let out_row = &mut dst_uv[row * uv_row_bytes..row * uv_row_bytes + uv_row_bytes];
        let mut x = 0usize;
        #[cfg(target_arch = "x86_64")]
        unsafe {
            use std::arch::x86_64::{
                __m128i, _mm_loadu_si128, _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8,
            };
            while x + 16 <= cw {
                let u = _mm_loadu_si128(u_row.as_ptr().add(x) as *const __m128i);
                let v = _mm_loadu_si128(v_row.as_ptr().add(x) as *const __m128i);
                let lo = _mm_unpacklo_epi8(u, v);
                let hi = _mm_unpackhi_epi8(u, v);
                let dst_ptr = out_row.as_mut_ptr().add(x * 2);
                _mm_storeu_si128(dst_ptr as *mut __m128i, lo);
                _mm_storeu_si128(dst_ptr.add(16) as *mut __m128i, hi);
                x += 16;
            }
        }
        while x < cw {
            out_row[x * 2] = u_row[x];
            out_row[x * 2 + 1] = v_row[x];
            x += 1;
        }
    }
}

/// Invierte horizontalmente un frame NV12 compacto (plano Y byte a byte, plano UV por pares [U,V]).
pub fn flip_nv12_horizontal_into(width: usize, height: usize, src: &[u8], dst: &mut Vec<u8>) {
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    let uv_row = cw * 2;
    let y_bytes = width * height;
    let need = y_bytes + uv_row * ch;
    if width == 0 || height == 0 || src.len() < need {
        dst.clear();
        dst.extend_from_slice(src);
        return;
    }
    if dst.len() != need {
        dst.resize(need, 128);
    }
    let (src_y, src_uv) = src[..need].split_at(y_bytes);
    let (dst_y, dst_uv) = dst.split_at_mut(y_bytes);

    for row in 0..height {
        let off = row * width;
        let s = &src_y[off..off + width];
        let d = &mut dst_y[off..off + width];
        for (dp, sp) in d.iter_mut().zip(s.iter().rev()) {
            *dp = *sp;
        }
    }
    for row in 0..ch {
        let off = row * uv_row;
        let (src_pairs, _) = src_uv[off..off + uv_row].as_chunks::<2>();
        let (dst_pairs, _) = dst_uv[off..off + uv_row].as_chunks_mut::<2>();
        for (dp, sp) in dst_pairs.iter_mut().zip(src_pairs.iter().rev()) {
            *dp = *sp;
        }
    }
}

/// Convierte NV12 compacto a RGBA8 bajo demanda (usado solo si Unity Capture o la vista previa GDI lo necesitan).
pub fn nv12_to_rgba_into(
    w: u32,
    h: u32,
    nv12: &[u8],
    color: Nv12Color,
    rgba: &mut Vec<u8>,
) -> Result<(), String> {
    let y_bytes = (w as usize) * (h as usize);
    let uv_stride = (w.div_ceil(2) * 2) as usize;
    let need_nv12 = y_bytes + uv_stride * (h.div_ceil(2) as usize);
    if nv12.len() < need_nv12 {
        return Err("Buffer NV12 incompleto".into());
    }
    let need_rgba = (w as usize) * (h as usize) * 4;
    if rgba.len() != need_rgba {
        rgba.resize(need_rgba, 0);
    }
    let (y_plane, uv_plane) = nv12[..need_nv12].split_at(y_bytes);
    let img = YuvBiPlanarImage {
        y_plane,
        y_stride: w,
        uv_plane,
        uv_stride: uv_stride as u32,
        width: w,
        height: h,
    };
    let (range, matrix) = color.to_yuvutils();
    yuv_nv12_to_rgba(&img, rgba, w * 4, range, matrix, YuvConversionMode::Balanced)
        .map_err(|e| format!("Conversión NV12→RGBA: {e:?}"))
}

/// Convierte un frame RGBA8 compacto a NV12 compacto (BT.709 rango limitado, usado para cachear el frame de privacidad).
pub fn rgba_to_nv12_into(w: u32, h: u32, rgba: &[u8], nv12: &mut Vec<u8>) -> Result<(), String> {
    let y_bytes = (w as usize) * (h as usize);
    let uv_stride = (w.div_ceil(2) * 2) as usize;
    let need = y_bytes + uv_stride * (h.div_ceil(2) as usize);
    if nv12.len() != need {
        nv12.resize(need, 128);
    }
    let (y_plane, uv_plane) = nv12.split_at_mut(y_bytes);
    let mut img = YuvBiPlanarImageMut {
        y_plane: BufferStoreMut::Borrowed(y_plane),
        y_stride: w,
        uv_plane: BufferStoreMut::Borrowed(uv_plane),
        uv_stride: uv_stride as u32,
        width: w,
        height: h,
    };
    rgba_to_yuv_nv12(
        &mut img,
        rgba,
        w * 4,
        YuvRange::Limited,
        YuvStandardMatrix::Bt709,
        YuvConversionMode::Balanced,
    )
    .map_err(|e| format!("Conversión RGBA→NV12: {e:?}"))
}

// Disposición pública y estable de AVFrame (los primeros campos no cambian
// entre versiones mayores): data[8], linesize[8], extended_data, width, height,
// nb_samples, format.
const FRAME_DATA: usize = 0;
const FRAME_LINESIZE: usize = 64;
const FRAME_WIDTH: usize = 104;
const FRAME_HEIGHT: usize = 108;
const FRAME_FORMAT: usize = 116;

// Versiones mayores de FFmpeg en las que se ha comprobado la disposición de
// AVFrame de arriba y los ID de códec/formato: avutil 57-60 (FFmpeg 5.x-8.x)
// y avcodec 59-62. Con otra versión no se lee memoria a ciegas: se avisa.
const AVUTIL_MAJORS: std::ops::RangeInclusive<u32> = 57..=60;
const AVCODEC_MAJORS: std::ops::RangeInclusive<u32> = 59..=62;

fn check_ffmpeg_versions(avutil: u32, avcodec: u32) -> Result<(), String> {
    let (u, c) = (avutil >> 16, avcodec >> 16);
    if AVUTIL_MAJORS.contains(&u) && AVCODEC_MAJORS.contains(&c) {
        Ok(())
    } else {
        Err(format!(
            "Versión de FFmpeg no compatible (avutil {u}, avcodec {c}). \
             La cámara virtual está probada con avutil {}-{} y avcodec {}-{}: \
             usa el FFmpeg que trae scrcpy o actualiza scrcpy GUI.",
            AVUTIL_MAJORS.start(), AVUTIL_MAJORS.end(),
            AVCODEC_MAJORS.start(), AVCODEC_MAJORS.end()
        ))
    }
}

type Ptr = *mut c_void;

struct Api {
    _avutil: Library,
    _avcodec: Library,
    find_decoder: unsafe extern "C" fn(c_int) -> Ptr,
    alloc_context3: unsafe extern "C" fn(Ptr) -> Ptr,
    open2: unsafe extern "C" fn(Ptr, Ptr, *mut Ptr) -> c_int,
    send_packet: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    receive_frame: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    free_context: unsafe extern "C" fn(*mut Ptr),
    packet_alloc: unsafe extern "C" fn() -> Ptr,
    packet_free: unsafe extern "C" fn(*mut Ptr),
    packet_unref: unsafe extern "C" fn(Ptr),
    packet_from_data: unsafe extern "C" fn(Ptr, *mut u8, c_int) -> c_int,
    malloc: unsafe extern "C" fn(usize) -> Ptr,
    free: unsafe extern "C" fn(Ptr),
    frame_alloc: unsafe extern "C" fn() -> Ptr,
    frame_free: unsafe extern "C" fn(*mut Ptr),
    frame_unref: unsafe extern "C" fn(Ptr),
    opt_set: unsafe extern "C" fn(Ptr, *const c_char, *const c_char, c_int) -> c_int,
    opt_set_int: unsafe extern "C" fn(Ptr, *const c_char, i64, c_int) -> c_int,
    opt_get_int: unsafe extern "C" fn(Ptr, *const c_char, c_int, *mut i64) -> c_int,
}

// Las funciones de FFmpeg son reentrantes por contexto.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

#[cfg(target_os = "windows")]
fn find_dll(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".dll"))
        })
        .collect();
    found.sort();
    found.pop()
}

/// Pares compatibles `(libavcodec, libavutil)` en Linux (FFmpeg 8.x -> 5.x).
#[cfg(any(not(target_os = "windows"), test))]
const LINUX_FFMPEG_PAIRS: &[(&str, &str)] = &[
    ("libavcodec.so.62", "libavutil.so.60"),
    ("libavcodec.so.61", "libavutil.so.59"),
    ("libavcodec.so.60", "libavutil.so.58"),
    ("libavcodec.so.59", "libavutil.so.57"),
    ("libavcodec.so", "libavutil.so"),
];

#[cfg(not(target_os = "windows"))]
fn open_linux_so(dir: &Path, soname: &str) -> Option<Library> {
    let local = dir.join(soname);
    if local.is_file()
        && let Ok(lib) = unsafe { Library::new(&local) }
    {
        return Some(lib);
    }
    if let Ok(lib) = unsafe { Library::new(soname) } {
        return Some(lib);
    }
    for sys_dir in [
        "/usr/lib/x86_64-linux-gnu",
        "/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
    ] {
        let p = Path::new(sys_dir).join(soname);
        if p.is_file()
            && let Ok(lib) = unsafe { Library::new(&p) }
        {
            return Some(lib);
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn load_ffmpeg_libs(dir: &Path) -> Result<(Library, Library), String> {
    for &(codec_so, util_so) in LINUX_FFMPEG_PAIRS {
        if let (Some(avutil), Some(avcodec)) = (open_linux_so(dir, util_so), open_linux_so(dir, codec_so)) {
            return Ok((avutil, avcodec));
        }
    }
    Err(
        "No se encontraron las librerías FFmpeg (libavcodec/libavutil 59-62) en el sistema"
            .into(),
    )
}

#[cfg(target_os = "windows")]
fn load_ffmpeg_libs(dir: &Path) -> Result<(Library, Library), String> {
    let avutil_path = find_dll(dir, "avutil-").ok_or("No se encontró avutil-*.dll junto a scrcpy")?;
    let avcodec_path = find_dll(dir, "avcodec-").ok_or("No se encontró avcodec-*.dll junto a scrcpy")?;
    unsafe {
        // LOAD_WITH_ALTERED_SEARCH_PATH: resolver dependencias (avutil,
        // swresample) desde la carpeta de la DLL, no la del .exe.
        let avutil = Library::load_with_flags(&avutil_path, LOAD_WITH_ALTERED_SEARCH_PATH)
            .map_err(|e| format!("No se pudo cargar {}: {e}", avutil_path.display()))?;
        let avcodec = Library::load_with_flags(&avcodec_path, LOAD_WITH_ALTERED_SEARCH_PATH)
            .map_err(|e| format!("No se pudo cargar {}: {e}", avcodec_path.display()))?;
        Ok((avutil, avcodec))
    }
}

impl Api {
    fn load(dir: &Path) -> Result<Self, String> {
        let (avutil, avcodec) = load_ffmpeg_libs(dir)?;
        unsafe {
            macro_rules! sym {
                ($lib:expr, $name:literal) => {
                    *$lib
                        .get(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("Falta {} en FFmpeg: {e}", $name))?
                };
            }
            let avutil_version: unsafe extern "C" fn() -> u32 = sym!(avutil, "avutil_version");
            let avcodec_version: unsafe extern "C" fn() -> u32 = sym!(avcodec, "avcodec_version");
            check_ffmpeg_versions(avutil_version(), avcodec_version())?;
            Ok(Self {
                find_decoder: sym!(avcodec, "avcodec_find_decoder"),
                alloc_context3: sym!(avcodec, "avcodec_alloc_context3"),
                open2: sym!(avcodec, "avcodec_open2"),
                send_packet: sym!(avcodec, "avcodec_send_packet"),
                receive_frame: sym!(avcodec, "avcodec_receive_frame"),
                free_context: sym!(avcodec, "avcodec_free_context"),
                packet_alloc: sym!(avcodec, "av_packet_alloc"),
                packet_free: sym!(avcodec, "av_packet_free"),
                packet_unref: sym!(avcodec, "av_packet_unref"),
                packet_from_data: sym!(avcodec, "av_packet_from_data"),
                malloc: sym!(avutil, "av_malloc"),
                free: sym!(avutil, "av_free"),
                frame_alloc: sym!(avutil, "av_frame_alloc"),
                frame_free: sym!(avutil, "av_frame_free"),
                frame_unref: sym!(avutil, "av_frame_unref"),
                opt_set: sym!(avutil, "av_opt_set"),
                opt_set_int: sym!(avutil, "av_opt_set_int"),
                opt_get_int: sym!(avutil, "av_opt_get_int"),
                _avutil: avutil,
                _avcodec: avcodec,
            })
        }
    }
}

/// Carga (una vez) las librerías de FFmpeg de la carpeta indicada.
fn api(dir: &Path) -> Result<Arc<Api>, String> {
    static API: OnceLock<Result<Arc<Api>, String>> = OnceLock::new();
    API.get_or_init(|| Api::load(dir).map(Arc::new)).clone()
}

/// ¿Están disponibles las librerías? (para avisar antes de arrancar)
pub fn available(scrcpy_dir: &Path) -> Result<(), String> {
    api(scrcpy_dir).map(|_| ())
}

pub struct Decoder {
    api: Arc<Api>,
    ctx: Ptr,
    frame: Ptr,
    pkt: Ptr,
    nv12: Vec<u8>,
    color: Option<Nv12Color>,
}

// El decodificador vive y se usa en un único hilo.
unsafe impl Send for Decoder {}

impl Decoder {
    /// `codec`: "h264" o "h265". `threads`: 1 = mínima latencia.
    pub fn new(scrcpy_dir: &Path, codec: &str, threads: u32) -> Result<Self, String> {
        let api = api(scrcpy_dir)?;
        let id = if codec == "h265" { AV_CODEC_ID_HEVC } else { AV_CODEC_ID_H264 };
        unsafe {
            let dec = (api.find_decoder)(id);
            if dec.is_null() {
                return Err(format!("FFmpeg no tiene decodificador para {codec}"));
            }
            let mut ctx = (api.alloc_context3)(dec);
            if ctx.is_null() {
                return Err("No se pudo crear el contexto del decodificador".into());
            }
            let flags = CString::new("flags").unwrap();
            let low_delay = CString::new("+low_delay").unwrap();
            let threads_k = CString::new("threads").unwrap();
            let ttype = CString::new("thread_type").unwrap();
            let frame_v = CString::new("frame").unwrap();
            (api.opt_set)(ctx, flags.as_ptr(), low_delay.as_ptr(), 0);
            (api.opt_set_int)(ctx, threads_k.as_ptr(), threads.max(1) as i64, 0);
            (api.opt_set)(ctx, ttype.as_ptr(), frame_v.as_ptr(), 0);
            if (api.open2)(ctx, dec, std::ptr::null_mut()) < 0 {
                (api.free_context)(&mut ctx);
                return Err("No se pudo abrir el decodificador".into());
            }
            let frame = (api.frame_alloc)();
            let pkt = (api.packet_alloc)();
            if frame.is_null() || pkt.is_null() {
                let mut f = frame;
                let mut p = pkt;
                (api.frame_free)(&mut f);
                (api.packet_free)(&mut p);
                (api.free_context)(&mut ctx);
                return Err("Memoria insuficiente para el decodificador".into());
            }
            Ok(Self { api, ctx, frame, pkt, nv12: Vec::new(), color: None })
        }
    }

    /// Decodifica un paquete y llama a `on_frame(ancho, alto, nv12, color)` por cada
    /// frame que salga (normalmente 0 o 1), sin convertir a RGBA.
    pub fn decode(
        &mut self,
        data: &[u8],
        mut on_frame: impl FnMut(u32, u32, &[u8], Nv12Color),
    ) -> Result<(), String> {
        let a = self.api.clone();
        unsafe {
            // FFmpeg exige un buffer propio con relleno a ceros al final.
            let buf = (a.malloc)(data.len() + AV_INPUT_BUFFER_PADDING_SIZE) as *mut u8;
            if buf.is_null() {
                return Err("Memoria insuficiente".into());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
            std::ptr::write_bytes(buf.add(data.len()), 0, AV_INPUT_BUFFER_PADDING_SIZE);
            if (a.packet_from_data)(self.pkt, buf, data.len() as c_int) < 0 {
                (a.free)(buf as Ptr);
                return Err("No se pudo preparar el paquete".into());
            }
            let r = (a.send_packet)(self.ctx, self.pkt);
            (a.packet_unref)(self.pkt);
            if r < 0 && r != AVERROR_EAGAIN {
                // Paquete corrupto: se descarta y se sigue (el siguiente
                // keyframe recupera la imagen).
                return Ok(());
            }
            loop {
                let r = (a.receive_frame)(self.ctx, self.frame);
                if r < 0 {
                    break; // EAGAIN (necesita más datos) o EOF
                }
                let res = self.pack_current_nv12();
                (a.frame_unref)(self.frame);
                let (w, h, color) = res?;
                on_frame(w, h, &self.nv12, color);
            }
        }
        Ok(())
    }

    unsafe fn pack_current_nv12(&mut self) -> Result<(u32, u32, Nv12Color), String> {
        unsafe {
            let base = self.frame as *const u8;
            let rd_i32 = |off: usize| *(base.add(off) as *const i32);
            let rd_ptr = |i: usize| *(base.add(FRAME_DATA + i * 8) as *const *const u8);
            let w = rd_i32(FRAME_WIDTH);
            let h = rd_i32(FRAME_HEIGHT);
            let fmt = rd_i32(FRAME_FORMAT);
            if w <= 0 || h <= 0 {
                return Err("Frame sin dimensiones".into());
            }
            let (w, h) = (w as u32, h as u32);
            let color = match self.color {
                Some(c) => c,
                None => {
                    let c = self.color_info(fmt, h);
                    self.color = Some(c);
                    c
                }
            };

            if fmt == AV_PIX_FMT_NV12 {
                let ls0 = rd_i32(FRAME_LINESIZE);
                let ls1 = rd_i32(FRAME_LINESIZE + 4);
                if ls0 <= 0 || ls1 <= 0 {
                    return Err("Stride NV12 no soportado".into());
                }
                let width = w as usize;
                let height = h as usize;
                let ch = height.div_ceil(2);
                let uv_w = width.div_ceil(2) * 2;
                let y_bytes = width * height;
                let need = y_bytes + uv_w * ch;
                if self.nv12.len() != need {
                    self.nv12.resize(need, 128);
                }
                let src_y = std::slice::from_raw_parts(rd_ptr(0), ls0 as usize * height);
                let src_uv = std::slice::from_raw_parts(rd_ptr(1), ls1 as usize * ch);
                let (dst_y, dst_uv) = self.nv12.split_at_mut(y_bytes);
                for row in 0..height {
                    dst_y[row * width..(row + 1) * width]
                        .copy_from_slice(&src_y[row * ls0 as usize..row * ls0 as usize + width]);
                }
                for row in 0..ch {
                    dst_uv[row * uv_w..(row + 1) * uv_w]
                        .copy_from_slice(&src_uv[row * ls1 as usize..row * ls1 as usize + uv_w]);
                }
                return Ok((w, h, color));
            }

            if fmt != AV_PIX_FMT_YUV420P && fmt != AV_PIX_FMT_YUVJ420P {
                return Err(format!("Formato de píxel no soportado ({fmt})"));
            }
            let ls: [i32; 3] = [rd_i32(FRAME_LINESIZE), rd_i32(FRAME_LINESIZE + 4), rd_i32(FRAME_LINESIZE + 8)];
            if ls.iter().any(|l| *l <= 0) {
                return Err("Stride no soportado".into());
            }
            let ch = h.div_ceil(2) as usize;
            let y = std::slice::from_raw_parts(rd_ptr(0), ls[0] as usize * h as usize);
            let u = std::slice::from_raw_parts(rd_ptr(1), ls[1] as usize * ch);
            let v = std::slice::from_raw_parts(rd_ptr(2), ls[2] as usize * ch);

            pack_yuv420_to_nv12(
                w,
                h,
                y,
                ls[0] as usize,
                u,
                ls[1] as usize,
                v,
                ls[2] as usize,
                &mut self.nv12,
            );
            Ok((w, h, color))
        }
    }

    /// Rango y matriz de color que declara el propio flujo de vídeo.
    fn color_info(&self, fmt: c_int, h: u32) -> Nv12Color {
        let get = |name: &str| -> Option<i64> {
            let k = CString::new(name).ok()?;
            let mut v = 0i64;
            let r = unsafe { (self.api.opt_get_int)(self.ctx, k.as_ptr(), 0, &mut v) };
            (r >= 0).then_some(v)
        };
        // AVColorRange: 1 = MPEG (limitado), 2 = JPEG (completo)
        let full_range = fmt == AV_PIX_FMT_YUVJ420P || get("color_range") == Some(2);
        // AVColorSpace: 1 BT709, 5/6 BT601, 9/10 BT2020, 2 = sin especificar
        let bt709 = match get("colorspace") {
            Some(1) => true,
            Some(5) | Some(6) => false,
            _ => h >= 720,
        };
        Nv12Color { full_range, bt709 }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            (self.api.frame_free)(&mut self.frame);
            (self.api.packet_free)(&mut self.pkt);
            (self.api.free_context)(&mut self.ctx);
        }
    }
}

/// Lee paquetes del socket del servidor, los decodifica y entrega cada frame
/// NV12 compacto a `sink`. Termina cuando el socket se cierra o hay un error.
pub fn run_stream(
    mut sock: impl Read,
    decoder: &mut Decoder,
    mut sink: impl FnMut(u32, u32, &[u8], Nv12Color),
) -> Result<u64, String> {
    let mut header = [0u8; 12];
    let mut payload: Vec<u8> = Vec::new();
    let mut config: Vec<u8> = Vec::new();
    let mut frames = 0u64;
    loop {
        if let Err(e) = sock.read_exact(&mut header) {
            return match e.kind() {
                std::io::ErrorKind::UnexpectedEof => Err("El teléfono cerró la conexión".into()),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                    Err("El vídeo dejó de enviar fotogramas (pantalla apagada/bloqueada o corte de red)".into())
                }
                _ => Err(format!("Error de transmisión: {e}")),
            };
        }
        let pts_flags = u64::from_be_bytes(header[0..8].try_into().unwrap());
        let size = u32::from_be_bytes(header[8..12].try_into().unwrap()) as usize;
        if size == 0 || size > MAX_PACKET {
            return Err(format!("Paquete de vídeo inválido ({size} bytes)"));
        }
        payload.resize(size, 0);
        if let Err(e) = sock.read_exact(&mut payload) {
            return match e.kind() {
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                    Err("El vídeo dejó de enviar fotogramas (pantalla apagada/bloqueada o corte de red)".into())
                }
                _ => Err(format!("Error de transmisión: {e}")),
            };
        }

        if pts_flags & PACKET_FLAG_CONFIG != 0 {
            config.clear();
            config.extend_from_slice(&payload);
            continue;
        }
        if !config.is_empty() {
            // SPS/PPS + primer frame en el mismo paquete, como hace scrcpy.
            let mut merged = std::mem::take(&mut config);
            merged.extend_from_slice(&payload);
            payload = merged;
        }
        decoder.decode(&payload, |w, h, nv12, color| {
            frames += 1;
            sink(w, h, nv12, color);
        })?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_version_guard() {
        let v = |major: u32, minor: u32| (major << 16) | (minor << 8);
        // Las DLL de scrcpy 4.1: avutil 60, avcodec 62.
        assert!(check_ffmpeg_versions(v(60, 8), v(62, 28)).is_ok());
        assert!(check_ffmpeg_versions(v(57, 0), v(59, 0)).is_ok());
        assert!(check_ffmpeg_versions(v(61, 0), v(62, 0)).is_err());
        assert!(check_ffmpeg_versions(v(60, 0), v(63, 0)).is_err());
        assert!(check_ffmpeg_versions(v(56, 0), v(58, 0)).is_err());
    }

    #[test]
    fn bundled_ffmpeg_passes_guard() {
        // Con vendor/scrcpy presente, sus DLL reales deben cargar y pasar el control.
        let Some(dir) = scrcpy_dir() else { return };
        available(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_ffmpeg_loads_and_opens_h264_decoder() {
        // En CI Ubuntu 24.04 con libavcodec-dev instalado, debe cargar vía dlopen y abrir H.264.
        let dir = Path::new("/usr/bin");
        available(dir).expect("libavcodec/libavutil del sistema debe cargar dinámicamente");
        let _dec = Decoder::new(dir, "h264", 1).expect("Decoder H.264 debe inicializarse en Linux");
    }

    fn scrcpy_dir() -> Option<PathBuf> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("vendor").join("scrcpy");
        p.join("scrcpy.exe").is_file().then_some(p)
    }

    /// Fragmenta un flujo Annex-B en NAL units y las empaqueta como lo haría
    /// el servidor (cabecera de 12 bytes). Agrupa SPS/PPS como config.
    fn packetize_h264(stream: &[u8]) -> Vec<u8> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 < stream.len() {
            if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
                let s = if i > 0 && stream[i - 1] == 0 { i - 1 } else { i };
                starts.push(s);
                i += 3;
            } else {
                i += 1;
            }
        }
        starts.push(stream.len());
        let mut out = Vec::new();
        let emit = |out: &mut Vec<u8>, flags: u64, data: &[u8]| {
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(data);
        };
        // Como el servidor: SPS+PPS consecutivos van en UN paquete de config.
        let mut cfg: Vec<u8> = Vec::new();
        for w in starts.windows(2) {
            let nal = &stream[w[0]..w[1]];
            let off = if nal[2] == 1 { 3 } else { 4 };
            let t = nal[off] & 0x1f;
            if t == 7 || t == 8 {
                cfg.extend_from_slice(nal);
                continue;
            }
            if !cfg.is_empty() {
                emit(&mut out, PACKET_FLAG_CONFIG, &cfg);
                cfg.clear();
            }
            emit(&mut out, 0, nal);
        }
        out
    }

    #[test]
    fn decodes_real_stream() {
        let Some(dir) = scrcpy_dir() else { return };
        let Ok(path) = std::env::var("VCAM_TEST_H264") else { return };
        let data = std::fs::read(path).unwrap();
        let data = &data[1..data.len().min(8_000_000)]; // saltar el byte "dummy"
        let packets = packetize_h264(data);
        let mut dec = Decoder::new(&dir, "h264", 1).unwrap();
        let mut n = 0;
        let mut size = (0, 0);
        let mut center = [0u8; 4];
        let t = std::time::Instant::now();
        let mut rgba = Vec::new();
        let _ = run_stream(&packets[..], &mut dec, |w, h, nv12, color| {
            n += 1;
            size = (w, h);
            let _ = nv12_to_rgba_into(w, h, nv12, color, &mut rgba);
            let i = ((h / 2 * w + w / 2) * 4) as usize;
            center.copy_from_slice(&rgba[i..i + 4]);
        });
        eprintln!("{n} frames {size:?} en {:?}, centro RGBA {center:?}", t.elapsed());
        assert!(n > 10);
        assert_eq!(size, (1920, 1080));
        assert_eq!(center[3], 255);
    }

    #[test]
    fn packs_yuv420_to_nv12_and_flips_cleanly() {
        // 4x2 YUV420P: Y = [1,2,3,4 / 5,6,7,8], U = [10,20], V = [30,40]
        let y = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let u = [10u8, 20];
        let v = [30u8, 40];
        let mut nv12 = Vec::new();
        pack_yuv420_to_nv12(4, 2, &y, 4, &u, 2, &v, 2, &mut nv12);
        assert_eq!(nv12, vec![1, 2, 3, 4, 5, 6, 7, 8, 10, 30, 20, 40]);

        let mut flipped = Vec::new();
        flip_nv12_horizontal_into(4, 2, &nv12, &mut flipped);
        assert_eq!(flipped, vec![4, 3, 2, 1, 8, 7, 6, 5, 20, 40, 10, 30]);

        let mut rgba = Vec::new();
        nv12_to_rgba_into(4, 2, &nv12, Nv12Color::default(), &mut rgba).unwrap();
        assert_eq!(rgba.len(), 4 * 2 * 4);
        assert_eq!(rgba[3], 255);

        let mut roundtrip = Vec::new();
        rgba_to_nv12_into(4, 2, &rgba, &mut roundtrip).unwrap();
        assert_eq!(roundtrip.len(), nv12_byte_len(4, 2));

        // 36x4 ejercita el bucle SSE2 de 16 muestras UV + cola escalar de 2 muestras.
        let y36: Vec<u8> = (0..(36 * 4)).map(|i| (i & 0xFF) as u8).collect();
        let u36: Vec<u8> = (0..(18 * 2)).map(|i| (100 + i) as u8).collect();
        let v36: Vec<u8> = (0..(18 * 2)).map(|i| (200 + i) as u8).collect();
        let mut nv36 = Vec::new();
        pack_yuv420_to_nv12(36, 4, &y36, 36, &u36, 18, &v36, 18, &mut nv36);
        assert_eq!(&nv36[..36 * 4], &y36[..]);
        let uv36 = &nv36[36 * 4..];
        for i in 0..(18 * 2) {
            assert_eq!(uv36[i * 2], u36[i]);
            assert_eq!(uv36[i * 2 + 1], v36[i]);
        }
    }

    #[test]
    fn linux_ffmpeg_pair_table_matches_version_guard() {
        for &(codec_so, util_so) in LINUX_FFMPEG_PAIRS {
            if let (Some(c), Some(u)) = (
                codec_so.strip_prefix("libavcodec.so.").and_then(|s| s.parse::<u32>().ok()),
                util_so.strip_prefix("libavutil.so.").and_then(|s| s.parse::<u32>().ok()),
            ) {
                assert!(check_ffmpeg_versions(u << 16, c << 16).is_ok());
            }
        }
    }

    fn flip_rgba_ref(width: usize, height: usize, src: &[u8], dst: &mut Vec<u8>) {
        let row_bytes = width * 4;
        if dst.len() != src.len() {
            dst.resize(src.len(), 0);
        }
        for y in 0..height {
            let off = y * row_bytes;
            let (src_px, _) = src[off..off + row_bytes].as_chunks::<4>();
            let (dst_px, _) = dst[off..off + row_bytes].as_chunks_mut::<4>();
            for (d, s) in dst_px.iter_mut().zip(src_px.iter().rev()) {
                *d = *s;
            }
        }
    }

    #[test]
    fn bench_nv12_vs_legacy_rgba_pipeline() {
        use std::time::Instant;
        use yuvutils_rs::{yuv420_to_rgba, YuvPlanarImage};

        for (w, h, iters) in [(1920u32, 1080u32, 40usize), (3840u32, 2160u32, 15usize)] {
            let y_len = (w * h) as usize;
            let c_len = ((w / 2) * (h / 2)) as usize;
            let y = vec![120u8; y_len];
            let u = vec![110u8; c_len];
            let v = vec![140u8; c_len];
            let img = YuvPlanarImage {
                y_plane: &y,
                y_stride: w,
                u_plane: &u,
                u_stride: w / 2,
                v_plane: &v,
                v_stride: w / 2,
                width: w,
                height: h,
            };
            let mut rgba = vec![0u8; y_len * 4];
            let mut rgba_flip = vec![0u8; y_len * 4];
            let mut nv12 = Vec::new();
            let mut nv12_flip = Vec::new();

            // Warmup
            yuv420_to_rgba(&img, &mut rgba, w * 4, YuvRange::Limited, YuvStandardMatrix::Bt709).unwrap();
            pack_yuv420_to_nv12(w, h, &y, w as usize, &u, (w / 2) as usize, &v, (w / 2) as usize, &mut nv12);

            let t0 = Instant::now();
            for _ in 0..iters {
                yuv420_to_rgba(&img, &mut rgba, w * 4, YuvRange::Limited, YuvStandardMatrix::Bt709).unwrap();
            }
            let legacy_conv_us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;

            let t1 = Instant::now();
            for _ in 0..iters {
                pack_yuv420_to_nv12(w, h, &y, w as usize, &u, (w / 2) as usize, &v, (w / 2) as usize, &mut nv12);
            }
            let nv12_pack_us = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;

            let t2 = Instant::now();
            for _ in 0..iters {
                flip_rgba_ref(w as usize, h as usize, &rgba, &mut rgba_flip);
            }
            let legacy_flip_us = t2.elapsed().as_secs_f64() * 1e6 / iters as f64;

            let t3 = Instant::now();
            for _ in 0..iters {
                flip_nv12_horizontal_into(w as usize, h as usize, &nv12, &mut nv12_flip);
            }
            let nv12_flip_us = t3.elapsed().as_secs_f64() * 1e6 / iters as f64;

            assert_eq!(nv12.len(), nv12_byte_len(w, h));
            assert_eq!(nv12_flip.len(), nv12.len());
            eprintln!(
                "[BENCH {w}x{h}] legacy_yuv_to_rgba={legacy_conv_us:.1}us vs nv12_pack={nv12_pack_us:.1}us ({:.1}x) | legacy_flip_rgba={legacy_flip_us:.1}us vs flip_nv12={nv12_flip_us:.1}us ({:.1}x) | frame_bytes: {} -> {} (-62.5%)",
                legacy_conv_us / nv12_pack_us.max(0.1),
                legacy_flip_us / nv12_flip_us.max(0.1),
                rgba.len(),
                nv12.len()
            );
        }
    }
}
