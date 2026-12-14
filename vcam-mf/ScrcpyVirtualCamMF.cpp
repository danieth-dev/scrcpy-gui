// ScrcpyVirtualCamMF.cpp
// Windows 11 Media Foundation Virtual Camera COM Media Source ("scrcpy Camera").
// Exposes IMFActivate -> IMFMediaSourceEx + IMFMediaStream2 + IMFSampleAllocatorControl + IKsControl.
// Receives RGBA frames from scrcpy-gui.exe (Session 1) over Named Pipe \\.\pipe\ScrcpyGuiCamMF
// into Windows Camera Frame Server (Session 0, NT AUTHORITY\LOCAL SERVICE).
// License: Apache-2.0

#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <windows.h>
#include <initguid.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <mfreadwrite.h>
#include <ks.h>
#include <ksproxy.h>
#include <ksmedia.h>
#include <shlwapi.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <new>
#include <vector>

using Microsoft::WRL::ComPtr;

// Unique CLSID for scrcpy GUI Windows 11 Media Foundation Virtual Camera:
// {7D3E4A10-9B2C-4E5F-8A11-5C72C9F00101}
DEFINE_GUID(CLSID_ScrcpyVirtualCamMF,
    0x7d3e4a10, 0x9b2c, 0x4e5f, 0x8a, 0x11, 0x5c, 0x72, 0xc9, 0xf0, 0x01, 0x01);

static constexpr wchar_t kClsidStr[] = L"{7D3E4A10-9B2C-4E5F-8A11-5C72C9F00101}";
static constexpr wchar_t kFriendlyName[] = L"scrcpy Camera";
static constexpr wchar_t kPipeName[] = L"\\\\.\\pipe\\ScrcpyGuiCamMF";
static constexpr uint32_t kFrameMagic = 0x464D4353u; // "SCMF"
static constexpr uint32_t kMaxFrameBytes = 3840u * 2160u * 4u;

static HMODULE g_hModule = nullptr;
static std::atomic<long> g_dllRefCount{0};

struct PipeFrameHeader {
    uint32_t magic;
    uint32_t width;
    uint32_t height;
    uint32_t payloadBytes;
};

// ── Pipe IPC Client (FrameServer Session 0 -> scrcpy-gui.exe Session 1) ───

class PipeFrameClient {
public:
    ~PipeFrameClient() { Disconnect(); }

    void Disconnect() {
        if (m_pipe != INVALID_HANDLE_VALUE) {
            CloseHandle(m_pipe);
            m_pipe = INVALID_HANDLE_VALUE;
        }
    }

    // Pulls the latest RGBA frame from scrcpy-gui.exe. Returns false if unavailable.
    bool PullFrame(uint32_t& outW, uint32_t& outH, std::vector<uint8_t>& outRgba) {
        if (m_pipe == INVALID_HANDLE_VALUE) {
            ULONGLONG now = GetTickCount64();
            if (now - m_lastConnectTry < 200) {
                return false;
            }
            m_lastConnectTry = now;
            m_pipe = CreateFileW(
                kPipeName,
                GENERIC_READ | GENERIC_WRITE,
                0,
                nullptr,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                nullptr);
            if (m_pipe == INVALID_HANDLE_VALUE) {
                return false;
            }
        }

        uint8_t req = 1;
        DWORD written = 0;
        if (!WriteFile(m_pipe, &req, 1, &written, nullptr) || written != 1) {
            Disconnect();
            return false;
        }

        PipeFrameHeader hdr{};
        if (!ReadExact(&hdr, sizeof(hdr))) {
            Disconnect();
            return false;
        }
        if (hdr.magic != kFrameMagic || hdr.payloadBytes == 0 ||
            hdr.payloadBytes > kMaxFrameBytes || hdr.width == 0 || hdr.height == 0 ||
            static_cast<uint64_t>(hdr.width) * hdr.height * 4u != hdr.payloadBytes) {
            if (hdr.magic != kFrameMagic || hdr.payloadBytes > kMaxFrameBytes) {
                Disconnect();
            }
            return false;
        }

        outRgba.resize(hdr.payloadBytes);
        if (!ReadExact(outRgba.data(), hdr.payloadBytes)) {
            Disconnect();
            return false;
        }
        outW = hdr.width;
        outH = hdr.height;
        return true;
    }

private:
    bool ReadExact(void* dst, size_t len) {
        uint8_t* p = static_cast<uint8_t*>(dst);
        size_t total = 0;
        while (total < len) {
            DWORD got = 0;
            DWORD chunk = static_cast<DWORD>(std::min<size_t>(len - total, 1024u * 1024u));
            if (!ReadFile(m_pipe, p + total, chunk, &got, nullptr) || got == 0) {
                return false;
            }
            total += got;
        }
        return true;
    }

    HANDLE m_pipe = INVALID_HANDLE_VALUE;
    ULONGLONG m_lastConnectTry = 0;
};

// ── Color Conversion & Aspect-Preserving Scaling (RGBA -> NV12 / RGB32) ───

static inline uint8_t ClampU8(int v) {
    return static_cast<uint8_t>(v < 0 ? 0 : (v > 255 ? 255 : v));
}

// Computes centered letterbox/pillarbox destination rectangle preserving aspect ratio.
static void FitAspectRect(uint32_t dstW, uint32_t dstH, uint32_t srcW, uint32_t srcH,
                          uint32_t& ox, uint32_t& oy, uint32_t& rw, uint32_t& rh) {
    if (dstW == 0 || dstH == 0 || srcW == 0 || srcH == 0) {
        ox = oy = 0;
        rw = dstW;
        rh = dstH;
        return;
    }
    uint64_t lhs = static_cast<uint64_t>(dstW) * srcH;
    uint64_t rhs = static_cast<uint64_t>(dstH) * srcW;
    if (lhs > rhs) {
        rh = dstH;
        rw = std::max<uint32_t>(2u, static_cast<uint32_t>((static_cast<uint64_t>(dstH) * srcW) / srcH) & ~1u);
    } else {
        rw = dstW;
        rh = std::max<uint32_t>(2u, static_cast<uint32_t>((static_cast<uint64_t>(dstW) * srcH) / srcW) & ~1u);
    }
    rw = std::min(rw, dstW);
    rh = std::min(rh, dstH);
    ox = ((dstW - rw) / 2u) & ~1u;
    oy = ((dstH - rh) / 2u) & ~1u;
}

static void FillIdleNV12(uint8_t* yPlane, uint8_t* uvPlane, LONG stride, uint32_t w, uint32_t h) {
    // Dark #0b1512 in BT.709 limited-range YUV: Y ≈ 28, U ≈ 126, V ≈ 121
    for (uint32_t y = 0; y < h; ++y) {
        std::memset(yPlane + static_cast<size_t>(y) * stride, 28, w);
    }
    for (uint32_t y = 0; y < h / 2; ++y) {
        uint8_t* row = uvPlane + static_cast<size_t>(y) * stride;
        for (uint32_t x = 0; x < w; x += 2) {
            row[x] = 126;
            row[x + 1] = 121;
        }
    }
}

static void FillIdleRGB32(uint8_t* dst, LONG stride, uint32_t w, uint32_t h) {
    // BGRA for #0b1512
    const uint32_t px = 0xFF0B1512u;
    for (uint32_t y = 0; y < h; ++y) {
        uint32_t* row = reinterpret_cast<uint32_t*>(dst + static_cast<size_t>(y) * stride);
        std::fill(row, row + w, px);
    }
}

static void ConvertRgbaToNV12Fit(
    const uint8_t* src, uint32_t srcW, uint32_t srcH,
    uint8_t* yPlane, uint8_t* uvPlane, LONG stride, uint32_t dstW, uint32_t dstH) {

    uint32_t ox = 0, oy = 0, rw = dstW, rh = dstH;
    FitAspectRect(dstW, dstH, srcW, srcH, ox, oy, rw, rh);

    if (ox > 0 || oy > 0 || rw < dstW || rh < dstH) {
        FillIdleNV12(yPlane, uvPlane, stride, dstW, dstH);
    }

    // Precompute X source lookup for fast nearest/bilinear-free scaling with zero allocs on common widths.
    std::vector<uint32_t> xMap(rw);
    for (uint32_t x = 0; x < rw; ++x) {
        xMap[x] = (srcW == rw) ? x : static_cast<uint32_t>((static_cast<uint64_t>(x) * srcW) / rw);
    }

    // BT.709 RGB -> Limited Range YUV (fast integer coefficients):
    // Y = (( 47*R + 157*G +  16*B + 128) >> 8) + 16
    // U = ((-26*R -  87*G + 112*B + 128) >> 8) + 128
    // V = ((112*R - 102*G -  10*B + 128) >> 8) + 128
    for (uint32_t y = 0; y < rh; ++y) {
        uint32_t sy = (srcH == rh) ? y : static_cast<uint32_t>((static_cast<uint64_t>(y) * srcH) / rh);
        const uint8_t* srcRow = src + static_cast<size_t>(sy) * srcW * 4u;
        uint8_t* dstY = yPlane + static_cast<size_t>(oy + y) * stride + ox;
        bool writeUV = ((y & 1u) == 0u) && ((oy + y) / 2u < dstH / 2u);
        uint8_t* dstUV = writeUV ? (uvPlane + static_cast<size_t>((oy + y) / 2u) * stride + ox) : nullptr;

        for (uint32_t x = 0; x < rw; x += 2) {
            const uint8_t* p0 = srcRow + static_cast<size_t>(xMap[x]) * 4u;
            int r0 = p0[0], g0 = p0[1], b0 = p0[2];
            dstY[x] = ClampU8(((47 * r0 + 157 * g0 + 16 * b0 + 128) >> 8) + 16);

            if (x + 1 < rw) {
                const uint8_t* p1 = srcRow + static_cast<size_t>(xMap[x + 1]) * 4u;
                int r1 = p1[0], g1 = p1[1], b1 = p1[2];
                dstY[x + 1] = ClampU8(((47 * r1 + 157 * g1 + 16 * b1 + 128) >> 8) + 16);
                if (dstUV) {
                    int r = (r0 + r1) >> 1;
                    int g = (g0 + g1) >> 1;
                    int b = (b0 + b1) >> 1;
                    dstUV[x]     = ClampU8(((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128);
                    dstUV[x + 1] = ClampU8(((112 * r - 102 * g - 10 * b + 128) >> 8) + 128);
                }
            } else if (dstUV) {
                dstUV[x]     = ClampU8(((-26 * r0 - 87 * g0 + 112 * b0 + 128) >> 8) + 128);
                dstUV[x + 1] = ClampU8(((112 * r0 - 102 * g0 - 10 * b0 + 128) >> 8) + 128);
            }
        }
    }
}

static void ConvertRgbaToRGB32Fit(
    const uint8_t* src, uint32_t srcW, uint32_t srcH,
    uint8_t* dst, LONG stride, uint32_t dstW, uint32_t dstH) {

    uint32_t ox = 0, oy = 0, rw = dstW, rh = dstH;
    FitAspectRect(dstW, dstH, srcW, srcH, ox, oy, rw, rh);

    if (ox > 0 || oy > 0 || rw < dstW || rh < dstH) {
        FillIdleRGB32(dst, stride, dstW, dstH);
    }

    std::vector<uint32_t> xMap(rw);
    for (uint32_t x = 0; x < rw; ++x) {
        xMap[x] = (srcW == rw) ? x : static_cast<uint32_t>((static_cast<uint64_t>(x) * srcW) / rw);
    }

    for (uint32_t y = 0; y < rh; ++y) {
        uint32_t sy = (srcH == rh) ? y : static_cast<uint32_t>((static_cast<uint64_t>(y) * srcH) / rh);
        const uint8_t* srcRow = src + static_cast<size_t>(sy) * srcW * 4u;
        uint8_t* dstRow = dst + static_cast<size_t>(oy + y) * stride + static_cast<size_t>(ox) * 4u;
        for (uint32_t x = 0; x < rw; ++x) {
            const uint8_t* sp = srcRow + static_cast<size_t>(xMap[x]) * 4u;
            uint8_t* dp = dstRow + static_cast<size_t>(x) * 4u;
            dp[0] = sp[2]; // B
            dp[1] = sp[1]; // G
            dp[2] = sp[0]; // R
            dp[3] = 255;   // A
        }
    }
}

// ── Media Type Helper ──────────────────────────────────────────────────────

static HRESULT CreateVideoMediaType(const GUID& subtype, uint32_t width, uint32_t height,
                                    uint32_t fps, IMFMediaType** ppType) {
    ComPtr<IMFMediaType> mt;
    HRESULT hr = MFCreateMediaType(&mt);
    if (FAILED(hr)) return hr;

    const bool isNV12 = (subtype == MFVideoFormat_NV12);
    const uint32_t stride = isNV12 ? width : width * 4u;
    const uint32_t sampleSize = isNV12 ? (width * height * 3u / 2u) : (width * height * 4u);

    mt->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    mt->SetGUID(MF_MT_SUBTYPE, subtype);
    mt->SetUINT32(MF_MT_ALL_SAMPLES_INDEPENDENT, TRUE);
    mt->SetUINT32(MF_MT_FIXED_SIZE_SAMPLES, TRUE);
    mt->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    mt->SetUINT32(MF_MT_DEFAULT_STRIDE, stride);
    mt->SetUINT32(MF_MT_SAMPLE_SIZE, sampleSize);
    MFSetAttributeSize(mt.Get(), MF_MT_FRAME_SIZE, width, height);
    MFSetAttributeRatio(mt.Get(), MF_MT_FRAME_RATE, fps, 1);
    MFSetAttributeRatio(mt.Get(), MF_MT_FRAME_RATE_RANGE_MIN, 15, 1);
    MFSetAttributeRatio(mt.Get(), MF_MT_FRAME_RATE_RANGE_MAX, fps, 1);
    MFSetAttributeRatio(mt.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
    if (isNV12) {
        mt->SetUINT32(MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709);
        mt->SetUINT32(MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709);
        mt->SetUINT32(MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235);
    }

    *ppType = mt.Detach();
    return S_OK;
}

// Forward declarations
class ScrcpyMediaSource;

// ── ScrcpyMediaStream (IMFMediaStream2 + IMFGetService + IKsControl) ──────

class ScrcpyMediaStream final : public IMFMediaStream2, public IMFGetService, public IKsControl {
public:
    ScrcpyMediaStream() { g_dllRefCount++; }
    ~ScrcpyMediaStream() {
        m_pipe.Disconnect();
        g_dllRefCount--;
    }

    HRESULT Initialize(IMFMediaSource* parent, IMFStreamDescriptor* sd) {
        std::lock_guard<std::mutex> lock(m_mtx);
        m_parent = parent;
        m_sd = sd;
        HRESULT hr = MFCreateEventQueue(&m_queue);
        if (FAILED(hr)) return hr;

        ComPtr<IMFMediaTypeHandler> handler;
        hr = m_sd->GetMediaTypeHandler(&handler);
        if (SUCCEEDED(hr)) {
            handler->GetCurrentMediaType(&m_mediaType);
        }
        return S_OK;
    }

    // IUnknown
    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (riid == IID_IUnknown || riid == IID_IMFMediaEventGenerator ||
            riid == IID_IMFMediaStream || riid == IID_IMFMediaStream2) {
            *ppv = static_cast<IMFMediaStream2*>(this);
        } else if (riid == IID_IMFGetService) {
            *ppv = static_cast<IMFGetService*>(this);
        } else if (riid == __uuidof(IKsControl)) {
            *ppv = static_cast<IKsControl*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }

    STDMETHODIMP_(ULONG) AddRef() override { return ++m_refCount; }
    STDMETHODIMP_(ULONG) Release() override {
        ULONG c = --m_refCount;
        if (c == 0) delete this;
        return c;
    }

    // IMFMediaEventGenerator
    STDMETHODIMP GetEvent(DWORD dwFlags, IMFMediaEvent** ppEvent) override {
        ComPtr<IMFMediaEventQueue> q;
        {
            std::lock_guard<std::mutex> lock(m_mtx);
            if (m_shutdown) return MF_E_SHUTDOWN;
            q = m_queue;
        }
        return q ? q->GetEvent(dwFlags, ppEvent) : MF_E_SHUTDOWN;
    }

    STDMETHODIMP BeginGetEvent(IMFAsyncCallback* pCallback, IUnknown* punkState) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        return m_queue->BeginGetEvent(pCallback, punkState);
    }

    STDMETHODIMP EndGetEvent(IMFAsyncResult* pResult, IMFMediaEvent** ppEvent) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        return m_queue->EndGetEvent(pResult, ppEvent);
    }

    STDMETHODIMP QueueEvent(MediaEventType met, REFGUID guidExtendedType,
                            HRESULT hrStatus, const PROPVARIANT* pvValue) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        return m_queue->QueueEventParamVar(met, guidExtendedType, hrStatus, pvValue);
    }

    // IMFMediaStream
    STDMETHODIMP GetMediaSource(IMFMediaSource** ppMediaSource) override {
        if (!ppMediaSource) return E_POINTER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_parent) return MF_E_SHUTDOWN;
        *ppMediaSource = m_parent.Get();
        (*ppMediaSource)->AddRef();
        return S_OK;
    }

    STDMETHODIMP GetStreamDescriptor(IMFStreamDescriptor** ppStreamDescriptor) override {
        if (!ppStreamDescriptor) return E_POINTER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_sd) return MF_E_SHUTDOWN;
        *ppStreamDescriptor = m_sd.Get();
        (*ppStreamDescriptor)->AddRef();
        return S_OK;
    }

    STDMETHODIMP RequestSample(IUnknown* pToken) override {
        ComPtr<IMFMediaType> mt;
        ComPtr<IMFMediaEventQueue> queue;
        ComPtr<IMFVideoSampleAllocatorEx> allocEx;
        uint32_t w = 1920, h = 1080, fps = 30;
        GUID subtype = MFVideoFormat_NV12;

        {
            std::lock_guard<std::mutex> lock(m_mtx);
            if (m_shutdown) return MF_E_SHUTDOWN;
            if (m_state == MF_STREAM_STATE_STOPPED) return MF_E_INVALIDREQUEST;
            mt = m_mediaType;
            queue = m_queue;
            allocEx = m_allocator;
        }

        if (mt) {
            UINT32 tw = 1920, th = 1080, num = 30, den = 1;
            if (SUCCEEDED(MFGetAttributeSize(mt.Get(), MF_MT_FRAME_SIZE, &tw, &th)) && tw > 0 && th > 0) {
                w = tw;
                h = th;
            }
            if (SUCCEEDED(MFGetAttributeRatio(mt.Get(), MF_MT_FRAME_RATE, &num, &den)) && num > 0 && den > 0) {
                fps = std::clamp(num / den, 15u, 60u);
            }
            mt->GetGUID(MF_MT_SUBTYPE, &subtype);
        }

        // Gentle pacing so idle / pull loops match negotiated frame rate without spinning CPU.
        const LONGLONG duration100ns = 10'000'000LL / static_cast<LONGLONG>(fps);
        const ULONGLONG frameMs = std::max<ULONGLONG>(16, 1000u / fps);
        {
            std::lock_guard<std::mutex> pLock(m_sampleMtx);
            ULONGLONG now = GetTickCount64();
            if (m_lastFrameMs != 0 && now < m_lastFrameMs + frameMs) {
                DWORD waitMs = static_cast<DWORD>(std::min<ULONGLONG>(33, (m_lastFrameMs + frameMs) - now));
                Sleep(waitMs);
            }
            m_lastFrameMs = GetTickCount64();

            // Pull latest RGBA frame from scrcpy-gui.exe (or use dark idle frame).
            uint32_t srcW = 0, srcH = 0;
            bool hasFrame = m_pipe.PullFrame(srcW, srcH, m_rgbaScratch);

            ComPtr<IMFSample> sample;
            HRESULT hr = E_FAIL;
            if (allocEx) {
                hr = allocEx->AllocateSample(&sample);
            }
            if (FAILED(hr) || !sample) {
                hr = MFCreateSample(&sample);
                if (FAILED(hr)) return hr;
                const bool isNV12 = (subtype == MFVideoFormat_NV12);
                const DWORD cb = isNV12 ? (w * h * 3u / 2u) : (w * h * 4u);
                ComPtr<IMFMediaBuffer> buf;
                hr = MFCreateMemoryBuffer(cb, &buf);
                if (FAILED(hr)) return hr;
                hr = sample->AddBuffer(buf.Get());
                if (FAILED(hr)) return hr;
            }

            ComPtr<IMFMediaBuffer> buf;
            hr = sample->GetBufferByIndex(0, &buf);
            if (FAILED(hr)) return hr;

            const bool isNV12 = (subtype == MFVideoFormat_NV12);
            const DWORD expectedLen = isNV12 ? (w * h * 3u / 2u) : (w * h * 4u);

            ComPtr<IMF2DBuffer> buf2d;
            if (SUCCEEDED(buf.As(&buf2d))) {
                BYTE* scan0 = nullptr;
                LONG pitch = 0;
                hr = buf2d->Lock2D(&scan0, &pitch);
                if (SUCCEEDED(hr) && scan0 && pitch > 0) {
                    if (isNV12) {
                        uint8_t* uvPlane = scan0 + static_cast<size_t>(pitch) * h;
                        if (hasFrame) {
                            ConvertRgbaToNV12Fit(m_rgbaScratch.data(), srcW, srcH, scan0, uvPlane, pitch, w, h);
                        } else {
                            FillIdleNV12(scan0, uvPlane, pitch, w, h);
                        }
                    } else {
                        if (hasFrame) {
                            ConvertRgbaToRGB32Fit(m_rgbaScratch.data(), srcW, srcH, scan0, pitch, w, h);
                        } else {
                            FillIdleRGB32(scan0, pitch, w, h);
                        }
                    }
                    buf2d->Unlock2D();
                    buf->SetCurrentLength(isNV12 ? static_cast<DWORD>(pitch * (h * 3 / 2)) : static_cast<DWORD>(pitch * h));
                }
            } else {
                BYTE* data = nullptr;
                DWORD maxLen = 0, curLen = 0;
                hr = buf->Lock(&data, &maxLen, &curLen);
                if (SUCCEEDED(hr) && data && maxLen >= expectedLen) {
                    if (isNV12) {
                        LONG stride = static_cast<LONG>(w);
                        uint8_t* uvPlane = data + static_cast<size_t>(w) * h;
                        if (hasFrame) {
                            ConvertRgbaToNV12Fit(m_rgbaScratch.data(), srcW, srcH, data, uvPlane, stride, w, h);
                        } else {
                            FillIdleNV12(data, uvPlane, stride, w, h);
                        }
                    } else {
                        LONG stride = static_cast<LONG>(w * 4u);
                        if (hasFrame) {
                            ConvertRgbaToRGB32Fit(m_rgbaScratch.data(), srcW, srcH, data, stride, w, h);
                        } else {
                            FillIdleRGB32(data, stride, w, h);
                        }
                    }
                    buf->Unlock();
                    buf->SetCurrentLength(expectedLen);
                }
            }

            LONGLONG pts = MFGetSystemTime();
            sample->SetSampleTime(pts);
            sample->SetSampleDuration(duration100ns);
            if (pToken) {
                sample->SetUnknown(MFSampleExtension_Token, pToken);
            }

            return queue->QueueEventParamUnk(MEMediaSample, GUID_NULL, S_OK, sample.Get());
        }
    }

    // IMFMediaStream2
    STDMETHODIMP SetStreamState(MF_STREAM_STATE value) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown) return MF_E_SHUTDOWN;
        if (m_state == value) return S_OK;
        m_state = value;
        if (m_queue) {
            if (value == MF_STREAM_STATE_RUNNING) {
                PROPVARIANT v;
                PropVariantInit(&v);
                v.vt = VT_I8;
                v.hVal.QuadPart = MFGetSystemTime();
                m_queue->QueueEventParamVar(MEStreamStarted, GUID_NULL, S_OK, &v);
            } else if (value == MF_STREAM_STATE_STOPPED) {
                m_queue->QueueEventParamVar(MEStreamStopped, GUID_NULL, S_OK, nullptr);
            } else if (value == MF_STREAM_STATE_PAUSED) {
                m_queue->QueueEventParamVar(MEStreamPaused, GUID_NULL, S_OK, nullptr);
            }
        }
        return S_OK;
    }

    STDMETHODIMP GetStreamState(MF_STREAM_STATE* value) override {
        if (!value) return E_POINTER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown) return MF_E_SHUTDOWN;
        *value = m_state;
        return S_OK;
    }

    // IMFGetService
    STDMETHODIMP GetService(REFGUID, REFIID riid, LPVOID* ppvObject) override {
        return QueryInterface(riid, ppvObject);
    }

    // IKsControl
    STDMETHODIMP KsProperty(PKSPROPERTY, ULONG, LPVOID, ULONG, ULONG* BytesReturned) override {
        if (BytesReturned) *BytesReturned = 0;
        return HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND);
    }
    STDMETHODIMP KsMethod(PKSMETHOD, ULONG, LPVOID, ULONG, ULONG* BytesReturned) override {
        if (BytesReturned) *BytesReturned = 0;
        return HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND);
    }
    STDMETHODIMP KsEvent(PKSEVENT, ULONG, LPVOID, ULONG, ULONG* BytesReturned) override {
        if (BytesReturned) *BytesReturned = 0;
        return HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND);
    }

    // Internal control methods called by ScrcpyMediaSource
    HRESULT SetAllocator(IUnknown* pAllocator) {
        std::lock_guard<std::mutex> lock(m_mtx);
        m_allocator.Reset();
        if (pAllocator) {
            pAllocator->QueryInterface(IID_PPV_ARGS(&m_allocator));
        }
        return S_OK;
    }

    bool HasAllocator() {
        std::lock_guard<std::mutex> lock(m_mtx);
        return m_allocator != nullptr;
    }

    HRESULT StartStream(IMFMediaType* currentType, const PROPVARIANT* startPos) {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        if (currentType) {
            m_mediaType = currentType;
        }
        if (m_allocator && m_mediaType) {
            ComPtr<IMFAttributes> allocAttrs;
            MFCreateAttributes(&allocAttrs, 2);
            if (allocAttrs) {
                allocAttrs->SetUINT32(MF_SA_BUFFERS_PER_SAMPLE, 1);
            }
            HRESULT hrAlloc = m_allocator->InitializeSampleAllocatorEx(1, 8, allocAttrs.Get(), m_mediaType.Get());
            if (FAILED(hrAlloc)) {
                m_allocator.Reset();
            }
        }
        m_state = MF_STREAM_STATE_RUNNING;
        return m_queue->QueueEventParamVar(MEStreamStarted, GUID_NULL, S_OK, startPos);
    }

    HRESULT StopStream() {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        m_state = MF_STREAM_STATE_STOPPED;
        return m_queue->QueueEventParamVar(MEStreamStopped, GUID_NULL, S_OK, nullptr);
    }

    void Shutdown() {
        std::lock_guard<std::mutex> lock(m_mtx);
        m_shutdown = true;
        m_state = MF_STREAM_STATE_STOPPED;
        if (m_queue) {
            m_queue->Shutdown();
            m_queue.Reset();
        }
        if (m_allocator) {
            m_allocator->UninitializeSampleAllocator();
            m_allocator.Reset();
        }
        m_parent.Reset();
        m_sd.Reset();
        m_mediaType.Reset();
    }

private:
    std::atomic<ULONG> m_refCount{1};
    std::mutex m_mtx;
    std::mutex m_sampleMtx;
    bool m_shutdown = false;
    MF_STREAM_STATE m_state = MF_STREAM_STATE_STOPPED;
    ComPtr<IMFMediaSource> m_parent;
    ComPtr<IMFStreamDescriptor> m_sd;
    ComPtr<IMFMediaType> m_mediaType;
    ComPtr<IMFMediaEventQueue> m_queue;
    ComPtr<IMFVideoSampleAllocatorEx> m_allocator;
    PipeFrameClient m_pipe;
    std::vector<uint8_t> m_rgbaScratch;
    ULONGLONG m_lastFrameMs = 0;
};

// ── ScrcpyMediaSource (IMFMediaSourceEx + IMFGetService + IKsControl + IMFSampleAllocatorControl) ──

class ScrcpyMediaSource final
    : public IMFMediaSourceEx
    , public IMFGetService
    , public IKsControl
    , public IMFSampleAllocatorControl {
public:
    ScrcpyMediaSource() { g_dllRefCount++; }
    ~ScrcpyMediaSource() { g_dllRefCount--; }

    HRESULT Initialize(IMFAttributes* activateAttrs) {
        std::lock_guard<std::mutex> lock(m_mtx);
        HRESULT hr = MFCreateEventQueue(&m_queue);
        if (FAILED(hr)) return hr;

        hr = MFCreateAttributes(&m_sourceAttrs, 8);
        if (FAILED(hr)) return hr;

        if (activateAttrs) {
            activateAttrs->CopyAllItems(m_sourceAttrs.Get());
        }
        m_sourceAttrs->SetGUID(MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID);
        m_sourceAttrs->SetGUID(MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_CATEGORY, KSCATEGORY_VIDEO_CAMERA);
        UINT32 len = 0;
        if (FAILED(m_sourceAttrs->GetStringLength(MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &len))) {
            m_sourceAttrs->SetString(MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, kFriendlyName);
        }

        // Media types: NV12 preferred (Windows Camera, Teams, Chrome, OBS) + RGB32 fallback
        struct Mode { GUID fmt; uint32_t w, h, fps; };
        const Mode modes[] = {
            { MFVideoFormat_NV12,  1920, 1080, 30 },
            { MFVideoFormat_NV12,  1280,  720, 30 },
            { MFVideoFormat_NV12,  1920, 1080, 60 },
            { MFVideoFormat_NV12,  1280,  720, 60 },
            { MFVideoFormat_NV12,  1080, 1920, 30 },
            { MFVideoFormat_NV12,   720, 1280, 30 },
            { MFVideoFormat_RGB32, 1920, 1080, 30 },
            { MFVideoFormat_RGB32, 1280,  720, 30 },
        };
        std::vector<ComPtr<IMFMediaType>> types;
        std::vector<IMFMediaType*> rawTypes;
        for (const auto& m : modes) {
            ComPtr<IMFMediaType> mt;
            hr = CreateVideoMediaType(m.fmt, m.w, m.h, m.fps, &mt);
            if (FAILED(hr)) return hr;
            rawTypes.push_back(mt.Get());
            types.push_back(mt);
        }

        ComPtr<IMFStreamDescriptor> sd;
        hr = MFCreateStreamDescriptor(0, static_cast<DWORD>(rawTypes.size()), rawTypes.data(), &sd);
        if (FAILED(hr)) return hr;

        sd->SetGUID(MF_DEVICESTREAM_STREAM_CATEGORY, PINNAME_VIDEO_CAPTURE);
        sd->SetUINT32(MF_DEVICESTREAM_STREAM_ID, 0);
        sd->SetUINT32(MF_DEVICESTREAM_FRAMESERVER_SHARED, 1);
        sd->SetUINT32(MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES, 0x0001u /* MFFrameSourceTypes_Color */);
        sd->SetString(MF_SD_STREAM_NAME, L"Video");

        ComPtr<IMFMediaTypeHandler> handler;
        hr = sd->GetMediaTypeHandler(&handler);
        if (FAILED(hr)) return hr;
        hr = handler->SetCurrentMediaType(types[0].Get());
        if (FAILED(hr)) return hr;

        IMFStreamDescriptor* sdArr[1] = { sd.Get() };
        hr = MFCreatePresentationDescriptor(1, sdArr, &m_pd);
        if (FAILED(hr)) return hr;
        hr = m_pd->SelectStream(0);
        if (FAILED(hr)) return hr;

        m_stream.Attach(new (std::nothrow) ScrcpyMediaStream());
        if (!m_stream) return E_OUTOFMEMORY;
        return m_stream->Initialize(this, sd.Get());
    }

    // IUnknown
    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (riid == IID_IUnknown || riid == IID_IMFMediaEventGenerator ||
            riid == IID_IMFMediaSource || riid == IID_IMFMediaSourceEx) {
            *ppv = static_cast<IMFMediaSourceEx*>(this);
        } else if (riid == IID_IMFGetService) {
            *ppv = static_cast<IMFGetService*>(this);
        } else if (riid == __uuidof(IKsControl)) {
            *ppv = static_cast<IKsControl*>(this);
        } else if (riid == __uuidof(IMFSampleAllocatorControl)) {
            *ppv = static_cast<IMFSampleAllocatorControl*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }

    STDMETHODIMP_(ULONG) AddRef() override { return ++m_refCount; }
    STDMETHODIMP_(ULONG) Release() override {
        ULONG c = --m_refCount;
        if (c == 0) delete this;
        return c;
    }

    // IMFMediaEventGenerator
    STDMETHODIMP GetEvent(DWORD dwFlags, IMFMediaEvent** ppEvent) override {
        ComPtr<IMFMediaEventQueue> q;
        {
            std::lock_guard<std::mutex> lock(m_mtx);
            if (m_shutdown) return MF_E_SHUTDOWN;
            q = m_queue;
        }
        return q ? q->GetEvent(dwFlags, ppEvent) : MF_E_SHUTDOWN;
    }

    STDMETHODIMP BeginGetEvent(IMFAsyncCallback* pCallback, IUnknown* punkState) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        return m_queue->BeginGetEvent(pCallback, punkState);
    }

    STDMETHODIMP EndGetEvent(IMFAsyncResult* pResult, IMFMediaEvent** ppEvent) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        return m_queue->EndGetEvent(pResult, ppEvent);
    }

    STDMETHODIMP QueueEvent(MediaEventType met, REFGUID guidExtendedType,
                            HRESULT hrStatus, const PROPVARIANT* pvValue) override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue) return MF_E_SHUTDOWN;
        return m_queue->QueueEventParamVar(met, guidExtendedType, hrStatus, pvValue);
    }

    // IMFMediaSource
    STDMETHODIMP GetCharacteristics(DWORD* pdwCharacteristics) override {
        if (!pdwCharacteristics) return E_POINTER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown) return MF_E_SHUTDOWN;
        *pdwCharacteristics = MFMEDIASOURCE_IS_LIVE;
        return S_OK;
    }

    STDMETHODIMP CreatePresentationDescriptor(IMFPresentationDescriptor** ppPD) override {
        if (!ppPD) return E_POINTER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_pd) return MF_E_SHUTDOWN;
        return m_pd->Clone(ppPD);
    }

    STDMETHODIMP Start(IMFPresentationDescriptor* pPD, const GUID* pguidTimeFormat,
                       const PROPVARIANT* pvarStartPosition) override {
        if (pguidTimeFormat && *pguidTimeFormat != GUID_NULL) {
            return MF_E_UNSUPPORTED_TIME_FORMAT;
        }
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue || !m_stream) return MF_E_SHUTDOWN;

        ComPtr<IMFMediaType> chosenType;
        if (pPD) {
            BOOL selected = FALSE;
            ComPtr<IMFStreamDescriptor> sd;
            if (SUCCEEDED(pPD->GetStreamDescriptorByIndex(0, &selected, &sd)) && sd) {
                ComPtr<IMFMediaTypeHandler> handler;
                if (SUCCEEDED(sd->GetMediaTypeHandler(&handler)) && handler) {
                    handler->GetCurrentMediaType(&chosenType);
                }
            }
        }

        PROPVARIANT startVar;
        PropVariantInit(&startVar);
        if (pvarStartPosition && pvarStartPosition->vt != VT_EMPTY) {
            startVar = *pvarStartPosition;
        } else {
            startVar.vt = VT_I8;
            startVar.hVal.QuadPart = MFGetSystemTime();
        }

        HRESULT hr = m_queue->QueueEventParamVar(MESourceStarted, GUID_NULL, S_OK, &startVar);
        if (FAILED(hr)) return hr;

        MediaEventType ev = m_streamSent ? MEUpdatedStream : MENewStream;
        m_streamSent = true;
        hr = m_queue->QueueEventParamUnk(ev, GUID_NULL, S_OK, static_cast<IMFMediaStream2*>(m_stream.Get()));
        if (FAILED(hr)) return hr;

        return m_stream->StartStream(chosenType.Get(), &startVar);
    }

    STDMETHODIMP Stop() override {
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_queue || !m_stream) return MF_E_SHUTDOWN;
        m_stream->StopStream();
        return m_queue->QueueEventParamVar(MESourceStopped, GUID_NULL, S_OK, nullptr);
    }

    STDMETHODIMP Pause() override {
        return MF_E_INVALID_STATE_TRANSITION;
    }

    STDMETHODIMP Shutdown() override {
        std::lock_guard<std::mutex> lock(m_mtx);
        m_shutdown = true;
        if (m_stream) {
            m_stream->Shutdown();
            m_stream.Reset();
        }
        if (m_queue) {
            m_queue->Shutdown();
            m_queue.Reset();
        }
        m_pd.Reset();
        m_sourceAttrs.Reset();
        return S_OK;
    }

    // IMFMediaSourceEx
    STDMETHODIMP GetSourceAttributes(IMFAttributes** ppAttributes) override {
        if (!ppAttributes) return E_POINTER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_sourceAttrs) return MF_E_SHUTDOWN;
        *ppAttributes = m_sourceAttrs.Get();
        (*ppAttributes)->AddRef();
        return S_OK;
    }

    STDMETHODIMP GetStreamAttributes(DWORD dwStreamIdentifier, IMFAttributes** ppAttributes) override {
        if (!ppAttributes) return E_POINTER;
        if (dwStreamIdentifier != 0) return MF_E_INVALIDSTREAMNUMBER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_stream) return MF_E_SHUTDOWN;
        ComPtr<IMFStreamDescriptor> sd;
        HRESULT hr = m_stream->GetStreamDescriptor(&sd);
        if (FAILED(hr)) return hr;
        return sd.CopyTo(ppAttributes);
    }

    STDMETHODIMP SetD3DManager(IUnknown*) override {
        return S_OK;
    }

    // IMFGetService
    STDMETHODIMP GetService(REFGUID, REFIID riid, LPVOID* ppvObject) override {
        return QueryInterface(riid, ppvObject);
    }

    // IKsControl
    STDMETHODIMP KsProperty(PKSPROPERTY, ULONG, LPVOID, ULONG, ULONG* BytesReturned) override {
        if (BytesReturned) *BytesReturned = 0;
        return HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND);
    }
    STDMETHODIMP KsMethod(PKSMETHOD, ULONG, LPVOID, ULONG, ULONG* BytesReturned) override {
        if (BytesReturned) *BytesReturned = 0;
        return HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND);
    }
    STDMETHODIMP KsEvent(PKSEVENT, ULONG, LPVOID, ULONG, ULONG* BytesReturned) override {
        if (BytesReturned) *BytesReturned = 0;
        return HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND);
    }

    // IMFSampleAllocatorControl
    STDMETHODIMP SetDefaultAllocator(DWORD dwOutputStreamID, IUnknown* pAllocator) override {
        if (dwOutputStreamID != 0) return MF_E_INVALIDSTREAMNUMBER;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_stream) return MF_E_SHUTDOWN;
        return m_stream->SetAllocator(pAllocator);
    }

    STDMETHODIMP GetAllocatorUsage(DWORD dwOutputStreamID, DWORD* pdwInputStreamID,
                                   MFSampleAllocatorUsage* peUsage) override {
        if (dwOutputStreamID != 0) return MF_E_INVALIDSTREAMNUMBER;
        if (!peUsage) return E_POINTER;
        if (pdwInputStreamID) *pdwInputStreamID = 0;
        std::lock_guard<std::mutex> lock(m_mtx);
        if (m_shutdown || !m_stream) return MF_E_SHUTDOWN;
        *peUsage = m_stream->HasAllocator()
            ? MFSampleAllocatorUsage_UsesProvidedAllocator
            : MFSampleAllocatorUsage_UsesCustomAllocator;
        return S_OK;
    }

private:
    std::atomic<ULONG> m_refCount{1};
    std::mutex m_mtx;
    bool m_shutdown = false;
    bool m_streamSent = false;
    ComPtr<IMFAttributes> m_sourceAttrs;
    ComPtr<IMFPresentationDescriptor> m_pd;
    ComPtr<IMFMediaEventQueue> m_queue;
    ComPtr<ScrcpyMediaStream> m_stream;
};

// ── ScrcpyMediaSourceActivate (IMFActivate + IMFAttributes) ───────────────

class ScrcpyMediaSourceActivate final : public IMFActivate {
public:
    ScrcpyMediaSourceActivate() {
        g_dllRefCount++;
        MFCreateAttributes(&m_attrs, 8);
    }
    ~ScrcpyMediaSourceActivate() { g_dllRefCount--; }

    // IUnknown
    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (riid == IID_IUnknown || riid == IID_IMFAttributes || riid == IID_IMFActivate) {
            *ppv = static_cast<IMFActivate*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return ++m_refCount; }
    STDMETHODIMP_(ULONG) Release() override {
        ULONG c = --m_refCount;
        if (c == 0) delete this;
        return c;
    }

    // IMFActivate
    STDMETHODIMP ActivateObject(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        ComPtr<ScrcpyMediaSource> src;
        src.Attach(new (std::nothrow) ScrcpyMediaSource());
        if (!src) return E_OUTOFMEMORY;
        HRESULT hr = src->Initialize(m_attrs.Get());
        if (FAILED(hr)) return hr;
        return src->QueryInterface(riid, ppv);
    }

    STDMETHODIMP ShutdownObject() override { return S_OK; }
    STDMETHODIMP DetachObject() override { return E_NOTIMPL; }

    // IMFAttributes delegation
    STDMETHODIMP GetItem(REFGUID k, PROPVARIANT* v) override { return m_attrs->GetItem(k, v); }
    STDMETHODIMP GetItemType(REFGUID k, MF_ATTRIBUTE_TYPE* t) override { return m_attrs->GetItemType(k, t); }
    STDMETHODIMP CompareItem(REFGUID k, REFPROPVARIANT v, BOOL* r) override { return m_attrs->CompareItem(k, v, r); }
    STDMETHODIMP Compare(IMFAttributes* a, MF_ATTRIBUTES_MATCH_TYPE t, BOOL* r) override { return m_attrs->Compare(a, t, r); }
    STDMETHODIMP GetUINT32(REFGUID k, UINT32* v) override { return m_attrs->GetUINT32(k, v); }
    STDMETHODIMP GetUINT64(REFGUID k, UINT64* v) override { return m_attrs->GetUINT64(k, v); }
    STDMETHODIMP GetDouble(REFGUID k, double* v) override { return m_attrs->GetDouble(k, v); }
    STDMETHODIMP GetGUID(REFGUID k, GUID* v) override { return m_attrs->GetGUID(k, v); }
    STDMETHODIMP GetStringLength(REFGUID k, UINT32* l) override { return m_attrs->GetStringLength(k, l); }
    STDMETHODIMP GetString(REFGUID k, LPWSTR v, UINT32 c, UINT32* l) override { return m_attrs->GetString(k, v, c, l); }
    STDMETHODIMP GetAllocatedString(REFGUID k, LPWSTR* v, UINT32* l) override { return m_attrs->GetAllocatedString(k, v, l); }
    STDMETHODIMP GetBlobSize(REFGUID k, UINT32* s) override { return m_attrs->GetBlobSize(k, s); }
    STDMETHODIMP GetBlob(REFGUID k, UINT8* b, UINT32 s, UINT32* o) override { return m_attrs->GetBlob(k, b, s, o); }
    STDMETHODIMP GetAllocatedBlob(REFGUID k, UINT8** b, UINT32* s) override { return m_attrs->GetAllocatedBlob(k, b, s); }
    STDMETHODIMP GetUnknown(REFGUID k, REFIID r, LPVOID* p) override { return m_attrs->GetUnknown(k, r, p); }
    STDMETHODIMP SetItem(REFGUID k, REFPROPVARIANT v) override { return m_attrs->SetItem(k, v); }
    STDMETHODIMP DeleteItem(REFGUID k) override { return m_attrs->DeleteItem(k); }
    STDMETHODIMP DeleteAllItems() override { return m_attrs->DeleteAllItems(); }
    STDMETHODIMP SetUINT32(REFGUID k, UINT32 v) override { return m_attrs->SetUINT32(k, v); }
    STDMETHODIMP SetUINT64(REFGUID k, UINT64 v) override { return m_attrs->SetUINT64(k, v); }
    STDMETHODIMP SetDouble(REFGUID k, double v) override { return m_attrs->SetDouble(k, v); }
    STDMETHODIMP SetGUID(REFGUID k, REFGUID v) override { return m_attrs->SetGUID(k, v); }
    STDMETHODIMP SetString(REFGUID k, LPCWSTR v) override { return m_attrs->SetString(k, v); }
    STDMETHODIMP SetBlob(REFGUID k, const UINT8* b, UINT32 s) override { return m_attrs->SetBlob(k, b, s); }
    STDMETHODIMP SetUnknown(REFGUID k, IUnknown* u) override { return m_attrs->SetUnknown(k, u); }
    STDMETHODIMP LockStore() override { return m_attrs->LockStore(); }
    STDMETHODIMP UnlockStore() override { return m_attrs->UnlockStore(); }
    STDMETHODIMP GetCount(UINT32* c) override { return m_attrs->GetCount(c); }
    STDMETHODIMP GetItemByIndex(UINT32 i, GUID* k, PROPVARIANT* v) override { return m_attrs->GetItemByIndex(i, k, v); }
    STDMETHODIMP CopyAllItems(IMFAttributes* d) override { return m_attrs->CopyAllItems(d); }

private:
    std::atomic<ULONG> m_refCount{1};
    ComPtr<IMFAttributes> m_attrs;
};

// ── COM Class Factory & DLL Exports ───────────────────────────────────────

class ScrcpyClassFactory final : public IClassFactory {
public:
    ScrcpyClassFactory() { g_dllRefCount++; }
    ~ScrcpyClassFactory() { g_dllRefCount--; }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (riid == IID_IUnknown || riid == IID_IClassFactory) {
            *ppv = static_cast<IClassFactory*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return ++m_refCount; }
    STDMETHODIMP_(ULONG) Release() override {
        ULONG c = --m_refCount;
        if (c == 0) delete this;
        return c;
    }

    STDMETHODIMP CreateInstance(IUnknown* pUnkOuter, REFIID riid, void** ppv) override {
        if (pUnkOuter) return CLASS_E_NOAGGREGATION;
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        ComPtr<ScrcpyMediaSourceActivate> act;
        act.Attach(new (std::nothrow) ScrcpyMediaSourceActivate());
        if (!act) return E_OUTOFMEMORY;
        return act->QueryInterface(riid, ppv);
    }

    STDMETHODIMP LockServer(BOOL fLock) override {
        if (fLock) g_dllRefCount++; else g_dllRefCount--;
        return S_OK;
    }

private:
    std::atomic<ULONG> m_refCount{1};
};

BOOL APIENTRY DllMain(HMODULE hModule, DWORD ul_reason_for_call, LPVOID) {
    if (ul_reason_for_call == DLL_PROCESS_ATTACH) {
        g_hModule = hModule;
        DisableThreadLibraryCalls(hModule);
    }
    return TRUE;
}

STDAPI DllCanUnloadNow() {
    return g_dllRefCount.load() == 0 ? S_OK : S_FALSE;
}

STDAPI DllGetClassObject(REFCLSID rclsid, REFIID riid, LPVOID* ppv) {
    if (!ppv) return E_POINTER;
    *ppv = nullptr;
    if (rclsid != CLSID_ScrcpyVirtualCamMF) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ComPtr<ScrcpyClassFactory> factory;
    factory.Attach(new (std::nothrow) ScrcpyClassFactory());
    if (!factory) return E_OUTOFMEMORY;
    return factory->QueryInterface(riid, ppv);
}

STDAPI DllRegisterServer() {
    wchar_t dllPath[MAX_PATH]{};
    DWORD len = GetModuleFileNameW(g_hModule, dllPath, MAX_PATH);
    if (len == 0 || len >= MAX_PATH) return HRESULT_FROM_WIN32(GetLastError());

    wchar_t clsidKey[256]{};
    wsprintfW(clsidKey, L"SOFTWARE\\Classes\\CLSID\\%s", kClsidStr);

    HKEY hKey = nullptr;
    LONG err = RegCreateKeyExW(HKEY_LOCAL_MACHINE, clsidKey, 0, nullptr, 0, KEY_WRITE, nullptr, &hKey, nullptr);
    if (err != ERROR_SUCCESS) return HRESULT_FROM_WIN32(err);
    RegSetValueExW(hKey, nullptr, 0, REG_SZ,
                   reinterpret_cast<const BYTE*>(kFriendlyName),
                   static_cast<DWORD>((wcslen(kFriendlyName) + 1) * sizeof(wchar_t)));

    HKEY hInproc = nullptr;
    err = RegCreateKeyExW(hKey, L"InprocServer32", 0, nullptr, 0, KEY_WRITE, nullptr, &hInproc, nullptr);
    if (err == ERROR_SUCCESS) {
        RegSetValueExW(hInproc, nullptr, 0, REG_SZ,
                       reinterpret_cast<const BYTE*>(dllPath),
                       static_cast<DWORD>((wcslen(dllPath) + 1) * sizeof(wchar_t)));
        const wchar_t* model = L"Both";
        RegSetValueExW(hInproc, L"ThreadingModel", 0, REG_SZ,
                       reinterpret_cast<const BYTE*>(model),
                       static_cast<DWORD>((wcslen(model) + 1) * sizeof(wchar_t)));
        RegCloseKey(hInproc);
    }
    RegCloseKey(hKey);
    return HRESULT_FROM_WIN32(err);
}

STDAPI DllUnregisterServer() {
    wchar_t clsidKey[256]{};
    wsprintfW(clsidKey, L"SOFTWARE\\Classes\\CLSID\\%s", kClsidStr);
    LONG err = SHDeleteKeyW(HKEY_LOCAL_MACHINE, clsidKey);
    if (err == ERROR_FILE_NOT_FOUND) return S_OK;
    return HRESULT_FROM_WIN32(err);
}
