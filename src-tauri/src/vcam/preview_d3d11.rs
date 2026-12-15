//! Renderizador GPU Direct3D 11 nativo en `NV12` para la ventana `scrcpy Cámara`.
//!
//! - Sube planos `Y` (`DXGI_FORMAT_R8_UNORM`) y `UV` (`DXGI_FORMAT_R8G8_UNORM`)
//!   directamente a texturas dinámicas en GPU (`D3D11_MAP_WRITE_DISCARD`),
//!   eliminando por completo las conversiones `NV12 → RGBA → BGRA` y `StretchDIBits` en CPU.
//! - Ejecuta la conversión BT.709/BT.601 (rango limitado o completo), espejo opcional
//!   y escalado bilineal con *letterbox/pillarbox* en hardware mediante shaders DXBC
//!   precompilados (`nv12_vs.cso` / `nv12_ps.cso`, cero dependencia de `d3dcompiler_47.dll`).
//! - Presentación moderna `DXGI_SWAP_EFFECT_FLIP_DISCARD` con VSync (`Present(1, 0)`).
//! - Si el dispositivo GPU no está disponible (RDP/VM antigua) o se reinicia el driver
//!   (`DXGI_ERROR_DEVICE_REMOVED`), devuelve error limpio para que `preview_win.rs`
//!   reintente o caiga automáticamente al respaldo GDI.

use std::ffi::c_void;

use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_CULL_NONE,
    D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD,
    D3D11_MAPPED_SUBRESOURCE, D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8_UNORM,
    DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT, DXGI_SWAP_EFFECT_DISCARD,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use super::preview_win::fit_aspect_rect;
use crate::decoder::Nv12Color;

pub const VS_BYTECODE: &[u8] = include_bytes!("shaders/nv12_vs.cso");
pub const PS_BYTECODE: &[u8] = include_bytes!("shaders/nv12_ps.cso");

/// Color de fondo `#0b1512` (mismo tono que `BG_COLORREF` en GDI y el tema de la app).
const BG_CLEAR_RGBA: [f32; 4] = [11.0 / 255.0, 21.0 / 255.0, 18.0 / 255.0, 1.0];

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct ShaderParams {
    full_range: f32,
    bt709: f32,
    mirror: f32,
    _pad: f32,
}

/// Estado del renderer Direct3D 11 ligado a un único `HWND` (hilo `vcam-preview`).
pub struct D3d11Preview {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuffer: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,

    tex_y: Option<ID3D11Texture2D>,
    srv_y: Option<ID3D11ShaderResourceView>,
    tex_uv: Option<ID3D11Texture2D>,
    srv_uv: Option<ID3D11ShaderResourceView>,

    bb_w: u32,
    bb_h: u32,
    vid_w: u32,
    vid_h: u32,
    has_frame: bool,
    last_params: Option<ShaderParams>,
    is_hardware: bool,
}

fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext, bool), String> {
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
    let levels_full = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let levels_compat = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];

    let try_driver = |driver: D3D_DRIVER_TYPE, levels: &[D3D_FEATURE_LEVEL]| -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        let hr = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE(std::ptr::null_mut()),
                flags,
                Some(levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if hr.is_ok() {
            Some((dev?, ctx?))
        } else {
            None
        }
    };

    if let Some((d, c)) = try_driver(D3D_DRIVER_TYPE_HARDWARE, &levels_full)
        .or_else(|| try_driver(D3D_DRIVER_TYPE_HARDWARE, &levels_compat))
    {
        return Ok((d, c, true));
    }
    if let Some((d, c)) = try_driver(D3D_DRIVER_TYPE_WARP, &levels_full)
        .or_else(|| try_driver(D3D_DRIVER_TYPE_WARP, &levels_compat))
    {
        return Ok((d, c, false));
    }
    Err("D3D11CreateDevice no encontró adaptador hardware ni WARP".into())
}

fn create_swap_chain(
    device: &ID3D11Device,
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<IDXGISwapChain1, String> {
    unsafe {
        let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| format!("IDXGIDevice: {e}"))?;
        let adapter = dxgi_dev.GetAdapter().map_err(|e| format!("GetAdapter: {e}"))?;
        let factory: IDXGIFactory2 = adapter.GetParent().map_err(|e| format!("IDXGIFactory2: {e}"))?;

        let candidates: &[(DXGI_SWAP_EFFECT, u32)] = &[
            (DXGI_SWAP_EFFECT_FLIP_DISCARD, 2),
            (DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, 2),
            (DXGI_SWAP_EFFECT_DISCARD, 1),
        ];

        let mut last_err = String::new();
        for &(swap_effect, buf_count) in candidates {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width.max(1),
                Height: height.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: buf_count,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: swap_effect,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            match factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None) {
                Ok(sc) => {
                    let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
                    return Ok(sc);
                }
                Err(e) => last_err = format!("CreateSwapChainForHwnd: {e}"),
            }
        }
        Err(last_err)
    }
}

impl D3d11Preview {
    /// Inicializa Direct3D 11 + DXGI SwapChain + shaders precompilados para un `HWND`.
    pub fn new(hwnd_raw: *mut c_void, width: u32, height: u32) -> Result<Self, String> {
        let hwnd = HWND(hwnd_raw);
        let (device, ctx, is_hardware) = create_d3d_device()?;
        let bb_w = width.max(1);
        let bb_h = height.max(1);
        let swap_chain = create_swap_chain(&device, hwnd, bb_w, bb_h)?;

        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(VS_BYTECODE, None, Some(&mut vs))
                .map_err(|e| format!("CreateVertexShader: {e}"))?;
            let vs = vs.ok_or_else(|| "Vertex shader vacío".to_string())?;

            let mut ps: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(PS_BYTECODE, None, Some(&mut ps))
                .map_err(|e| format!("CreatePixelShader: {e}"))?;
            let ps = ps.ok_or_else(|| "Pixel shader vacío".to_string())?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cbuffer: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cbuffer))
                .map_err(|e| format!("CreateBuffer: {e}"))?;
            let cbuffer = cbuffer.ok_or_else(|| "Constant buffer vacío".to_string())?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&samp_desc, Some(&mut sampler))
                .map_err(|e| format!("CreateSamplerState: {e}"))?;
            let sampler = sampler.ok_or_else(|| "Sampler vacío".to_string())?;

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: true.into(),
                ScissorEnable: false.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
            };
            let mut rasterizer: Option<ID3D11RasterizerState> = None;
            device
                .CreateRasterizerState(&rast_desc, Some(&mut rasterizer))
                .map_err(|e| format!("CreateRasterizerState: {e}"))?;
            let rasterizer = rasterizer.ok_or_else(|| "Rasterizer vacío".to_string())?;

            let mut preview = Self {
                device,
                ctx,
                swap_chain,
                rtv: None,
                vs,
                ps,
                cbuffer,
                sampler,
                rasterizer,
                tex_y: None,
                srv_y: None,
                tex_uv: None,
                srv_uv: None,
                bb_w,
                bb_h,
                vid_w: 0,
                vid_h: 0,
                has_frame: false,
                last_params: None,
                is_hardware,
            };
            preview.create_rtv()?;
            Ok(preview)
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_hardware(&self) -> bool {
        self.is_hardware
    }

    fn create_rtv(&mut self) -> Result<(), String> {
        unsafe {
            let backbuf: ID3D11Texture2D = self
                .swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("GetBuffer(0): {e}"))?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            self.device
                .CreateRenderTargetView(&backbuf, None, Some(&mut rtv))
                .map_err(|e| format!("CreateRenderTargetView: {e}"))?;
            self.rtv = rtv;
            Ok(())
        }
    }

    pub fn resize_if_needed(&mut self, width: u32, height: u32) -> Result<(), String> {
        let w = width.max(1);
        let h = height.max(1);
        if self.bb_w == w && self.bb_h == h && self.rtv.is_some() {
            return Ok(());
        }
        unsafe {
            self.ctx.OMSetRenderTargets(None, None);
            self.rtv = None;
            self.swap_chain
                .ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))
                .map_err(|e| format!("ResizeBuffers: {e}"))?;
            self.bb_w = w;
            self.bb_h = h;
            self.create_rtv()
        }
    }

    fn ensure_nv12_textures(&mut self, w: u32, h: u32) -> Result<(), String> {
        if self.vid_w == w && self.vid_h == h && self.tex_y.is_some() && self.tex_uv.is_some() {
            return Ok(());
        }
        let cw = w.div_ceil(2).max(1);
        let ch = h.div_ceil(2).max(1);
        unsafe {
            let y_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
            };
            let mut tex_y: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&y_desc, None, Some(&mut tex_y))
                .map_err(|e| format!("CreateTexture2D(Y): {e}"))?;
            let tex_y = tex_y.ok_or_else(|| "tex_y vacía".to_string())?;
            let mut srv_y: Option<ID3D11ShaderResourceView> = None;
            self.device
                .CreateShaderResourceView(&tex_y, None, Some(&mut srv_y))
                .map_err(|e| format!("CreateSRV(Y): {e}"))?;

            let uv_desc = D3D11_TEXTURE2D_DESC {
                Width: cw,
                Height: ch,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
            };
            let mut tex_uv: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&uv_desc, None, Some(&mut tex_uv))
                .map_err(|e| format!("CreateTexture2D(UV): {e}"))?;
            let tex_uv = tex_uv.ok_or_else(|| "tex_uv vacía".to_string())?;
            let mut srv_uv: Option<ID3D11ShaderResourceView> = None;
            self.device
                .CreateShaderResourceView(&tex_uv, None, Some(&mut srv_uv))
                .map_err(|e| format!("CreateSRV(UV): {e}"))?;

            self.tex_y = Some(tex_y);
            self.srv_y = srv_y;
            self.tex_uv = Some(tex_uv);
            self.srv_uv = srv_uv;
            self.vid_w = w;
            self.vid_h = h;
            Ok(())
        }
    }

    /// Sube un frame NV12 compacto a las texturas `R8_UNORM` y `R8G8_UNORM` en GPU.
    pub fn upload_nv12(&mut self, w: u32, h: u32, nv12: &[u8], color: Nv12Color) -> Result<(), String> {
        let width = w as usize;
        let height = h as usize;
        let uv_w = width.div_ceil(2) * 2;
        let uv_h = height.div_ceil(2);
        let y_bytes = width * height;
        let need = y_bytes + uv_w * uv_h;
        if width == 0 || height == 0 || nv12.len() < need {
            return Err("Buffer NV12 incompleto".into());
        }

        self.ensure_nv12_textures(w, h)?;

        let params = ShaderParams {
            full_range: if color.full_range { 1.0 } else { 0.0 },
            bt709: if color.bt709 { 1.0 } else { 0.0 },
            mirror: 0.0,
            _pad: 0.0,
        };

        unsafe {
            // 1. Subir plano Y (R8_UNORM)
            if let Some(ref tex_y) = self.tex_y {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx
                    .Map(tex_y, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .map_err(|e| format!("Map(Y): {e}"))?;
                let pitch = mapped.RowPitch as usize;
                let dst = mapped.pData as *mut u8;
                if pitch == width {
                    std::ptr::copy_nonoverlapping(nv12.as_ptr(), dst, y_bytes);
                } else {
                    for row in 0..height {
                        std::ptr::copy_nonoverlapping(
                            nv12.as_ptr().add(row * width),
                            dst.add(row * pitch),
                            width,
                        );
                    }
                }
                self.ctx.Unmap(tex_y, 0);
            }

            // 2. Subir plano UV intercalado (R8G8_UNORM)
            if let Some(ref tex_uv) = self.tex_uv {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx
                    .Map(tex_uv, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .map_err(|e| format!("Map(UV): {e}"))?;
                let pitch = mapped.RowPitch as usize;
                let dst = mapped.pData as *mut u8;
                let src_uv = nv12.as_ptr().add(y_bytes);
                if pitch == uv_w {
                    std::ptr::copy_nonoverlapping(src_uv, dst, uv_w * uv_h);
                } else {
                    for row in 0..uv_h {
                        std::ptr::copy_nonoverlapping(
                            src_uv.add(row * uv_w),
                            dst.add(row * pitch),
                            uv_w,
                        );
                    }
                }
                self.ctx.Unmap(tex_uv, 0);
            }

            // 3. Actualizar constant buffer solo cuando cambia la matriz/rango de color
            if self.last_params != Some(params) {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx
                    .Map(&self.cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .map_err(|e| format!("Map(cbuffer): {e}"))?;
                std::ptr::copy_nonoverlapping(
                    &params as *const ShaderParams as *const u8,
                    mapped.pData as *mut u8,
                    std::mem::size_of::<ShaderParams>(),
                );
                self.ctx.Unmap(&self.cbuffer, 0);
                self.last_params = Some(params);
            }
        }

        self.has_frame = true;
        Ok(())
    }

    /// Dibuja el último frame NV12 (o fondo `#0b1512` si aún no llegó el primero) y presenta.
    /// Devuelve `Err(true)` si el dispositivo D3D11 se perdió (`DEVICE_REMOVED`/`DEVICE_RESET`).
    pub fn draw_and_present(
        &mut self,
        client_w: u32,
        client_h: u32,
        sync_interval: u32,
    ) -> Result<(), bool> {
        if client_w == 0 || client_h == 0 {
            return Ok(());
        }
        if self.resize_if_needed(client_w, client_h).is_err() {
            return Err(true);
        }
        let Some(ref rtv) = self.rtv else {
            return Err(true);
        };

        unsafe {
            self.ctx.ClearRenderTargetView(rtv, &BG_CLEAR_RGBA);

            if self.has_frame && self.vid_w > 0 && self.vid_h > 0 {
                let (dx, dy, dw, dh) =
                    fit_aspect_rect(self.bb_w as i32, self.bb_h as i32, self.vid_w, self.vid_h);
                let vp = D3D11_VIEWPORT {
                    TopLeftX: dx as f32,
                    TopLeftY: dy as f32,
                    Width: dw.max(1) as f32,
                    Height: dh.max(1) as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                self.ctx.RSSetViewports(Some(&[vp]));
                self.ctx.RSSetState(&self.rasterizer);
                self.ctx.IASetInputLayout(None);
                self.ctx
                    .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx.VSSetShader(&self.vs, None);
                self.ctx.PSSetShader(&self.ps, None);
                self.ctx
                    .PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                self.ctx
                    .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                self.ctx.PSSetShaderResources(
                    0,
                    Some(&[self.srv_y.clone(), self.srv_uv.clone()]),
                );
                self.ctx.Draw(3, 0);
                // Liberar bindings SRV antes de futuros Map/Resize.
                self.ctx.PSSetShaderResources(0, Some(&[None, None]));
            }

            let hr = self.swap_chain.Present(sync_interval, DXGI_PRESENT(0));
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                return Err(true);
            }
            if hr.is_err() {
                return Err(false);
            }
        }
        Ok(())
    }
}

/// Comprueba de forma ligera si Direct3D 11 (hardware o WARP) está disponible para diagnóstico.
pub fn probe_backend() -> &'static str {
    match create_d3d_device() {
        Ok((_, _, true)) => "Direct3D 11 (GPU)",
        Ok((_, _, false)) => "Direct3D 11 (WARP)",
        Err(_) => "GDI (respaldo CPU)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn shader_bytecode_has_valid_dxbc_header_and_params_alignment() {
        assert!(VS_BYTECODE.len() > 32);
        assert!(PS_BYTECODE.len() > 32);
        assert_eq!(&VS_BYTECODE[..4], b"DXBC");
        assert_eq!(&PS_BYTECODE[..4], b"DXBC");
        assert_eq!(std::mem::size_of::<ShaderParams>(), 16);
    }

    #[test]
    fn d3d11_initializes_uploads_and_benchmarks_against_gdi() {
        // Crea una ventana Win32 oculta real para probar D3D11 + SwapChain + render NV12
        // tanto en GPU real local como en WARP (CI windows-latest) y medir D3D11 vs GDI.
        use crate::decoder::{nv12_byte_len, nv12_to_rgba_into, Nv12Color};
        use crate::vcam::preview_win::{
            BitmapInfo, BitmapInfoHeader, DeleteObject, SetStretchBltMode, StretchDIBits,
        };

        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateWindowExW(
                ex_style: u32,
                class_name: *const u16,
                window_name: *const u16,
                style: u32,
                x: i32,
                y: i32,
                w: i32,
                h: i32,
                parent: *mut c_void,
                menu: *mut c_void,
                inst: *mut c_void,
                param: *mut c_void,
            ) -> *mut c_void;
            fn DestroyWindow(hwnd: *mut c_void) -> i32;
            fn GetDC(hwnd: *mut c_void) -> *mut c_void;
            fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
        }
        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
            fn CreateCompatibleBitmap(hdc: *mut c_void, cx: i32, cy: i32) -> *mut c_void;
            fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
            fn DeleteDC(hdc: *mut c_void) -> i32;
        }

        let static_cls: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let title: Vec<u16> = "D3D11Bench\0".encode_utf16().collect();
        let dst_w = 1280u32;
        let dst_h = 720u32;
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                title.as_ptr(),
                0x8000_0000u32, // WS_POPUP (hidden, no WS_VISIBLE)
                0,
                0,
                dst_w as i32,
                dst_h as i32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert!(!hwnd.is_null(), "CreateWindowExW falló");

        let mut d3d = D3d11Preview::new(hwnd, dst_w, dst_h).expect("D3D11Preview::new debe funcionar en GPU o WARP");
        let w = 1920u32;
        let h = 1080u32;
        let color = Nv12Color { full_range: false, bt709: true };
        let nv12 = vec![128u8; nv12_byte_len(w, h)];

        // Verificar cambio de resolución (16:9 -> 9:16 -> 16:9) y resize del swapchain.
        d3d.upload_nv12(w, h, &nv12, color).unwrap();
        d3d.draw_and_present(dst_w, dst_h, 0).unwrap();
        let nv12_vert = vec![128u8; nv12_byte_len(1080, 1920)];
        d3d.upload_nv12(1080, 1920, &nv12_vert, color).unwrap();
        d3d.draw_and_present(720, 1280, 0).unwrap();
        d3d.upload_nv12(w, h, &nv12, color).unwrap();
        d3d.draw_and_present(dst_w, dst_h, 0).unwrap();

        // Benchmark real 1080p -> 1280x720:
        //   ANTES (v2.3.0 GDI): nv12_to_rgba_into + rgba_to_bgra + StretchDIBits(HALFTONE)
        //   DESPUÉS (v2.4.0 D3D11): upload_nv12(R8+R8G8) + draw_and_present(0)
        let iters = 30usize;
        let mut rgba = Vec::new();
        let mut bgra = Vec::new();
        let mut slot_rgba = Vec::new();
        let mut slot_nv12 = Vec::new();

        let (gdi_total_us, gdi_stretch_us) = unsafe {
            let hdc = GetDC(hwnd);
            let mem_dc = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, dst_w as i32, dst_h as i32);
            let old = SelectObject(mem_dc, bmp);
            SetStretchBltMode(mem_dc, 4); // HALFTONE

            // Warmup
            nv12_to_rgba_into(w, h, &nv12, color, &mut rgba).unwrap();
            crate::vcam::preview_win::rgba_to_bgra(&rgba, &mut bgra);
            let bmi = BitmapInfo {
                header: BitmapInfoHeader {
                    bi_size: 40,
                    bi_width: w as i32,
                    bi_height: -(h as i32),
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0,
                    bi_size_image: bgra.len() as u32,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                colors: [0],
            };
            StretchDIBits(
                mem_dc,
                0,
                0,
                dst_w as i32,
                dst_h as i32,
                0,
                0,
                w as i32,
                h as i32,
                bgra.as_ptr() as *const c_void,
                &bmi,
                0,
                0x00CC_0020,
            );

            let t0 = Instant::now();
            for _ in 0..iters {
                nv12_to_rgba_into(w, h, &nv12, color, &mut rgba).unwrap();
                slot_rgba.resize(rgba.len(), 0);
                slot_rgba.copy_from_slice(&rgba);
                crate::vcam::preview_win::rgba_to_bgra(&slot_rgba, &mut bgra);
                StretchDIBits(
                    mem_dc,
                    0,
                    0,
                    dst_w as i32,
                    dst_h as i32,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    bgra.as_ptr() as *const c_void,
                    &bmi,
                    0,
                    0x00CC_0020,
                );
            }
            let total = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;

            let t1 = Instant::now();
            for _ in 0..iters {
                StretchDIBits(
                    mem_dc,
                    0,
                    0,
                    dst_w as i32,
                    dst_h as i32,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    bgra.as_ptr() as *const c_void,
                    &bmi,
                    0,
                    0x00CC_0020,
                );
            }
            let stretch = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;

            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(hwnd, hdc);
            (total, stretch)
        };

        // Warmup D3D11
        for _ in 0..5 {
            d3d.upload_nv12(w, h, &nv12, color).unwrap();
            d3d.draw_and_present(dst_w, dst_h, 0).unwrap();
        }
        let t2 = Instant::now();
        for _ in 0..iters {
            slot_nv12.resize(nv12.len(), 0);
            slot_nv12.copy_from_slice(&nv12);
            d3d.upload_nv12(w, h, &slot_nv12, color).unwrap();
            d3d.draw_and_present(dst_w, dst_h, 0).unwrap();
        }
        let d3d_total_us = t2.elapsed().as_secs_f64() * 1e6 / iters as f64;

        eprintln!(
            "[BENCH PREVIEW 1080p->720p ({})] GDI_total={gdi_total_us:.1}us (StretchDIBits={gdi_stretch_us:.1}us) vs D3D11_NV12_total={d3d_total_us:.1}us ({:.1}x faster) | slot_copy: {} -> {} bytes (-62.5%)",
            if d3d.is_hardware() { "GPU HW" } else { "WARP" },
            gdi_total_us / d3d_total_us.max(0.1),
            slot_rgba.len(),
            slot_nv12.len()
        );

        drop(d3d);
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}
