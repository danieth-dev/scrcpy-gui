// nv12_preview.hlsl
// Direct3D 11 native NV12 -> RGB shader for scrcpy Camara preview window.
// Precompiled to DXBC (vs_4_0 / ps_4_0) via gui/scripts/compile-shaders.js so runtime has
// zero dependency on d3dcompiler_47.dll and runs on any D3D11 GPU (FL 10.0+ and WARP).

cbuffer PreviewParams : register(b0) {
    // x = full_range (0.0 limited 16-235, 1.0 full 0-255)
    // y = bt709      (0.0 BT.601,         1.0 BT.709)
    // z = mirror     (0.0 normal,         1.0 flip X)
    // w = reserved
    float4 u_flags;
};

Texture2D<float>  texY  : register(t0);
Texture2D<float2> texUV : register(t1);
SamplerState      samp  : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

// Fullscreen triangle (Draw(3, 0), no vertex buffer or input layout required).
VSOut vs_main(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id == 1) ? 2.0 : 0.0, (id == 2) ? 2.0 : 0.0);
    o.uv = uv;
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}

float4 ps_main(VSOut i) : SV_Target {
    float2 uv = i.uv;
    if (u_flags.z > 0.5) {
        uv.x = 1.0 - uv.x;
    }

    float ySample   = texY.Sample(samp, uv);
    float2 uvSample = texUV.Sample(samp, uv);

    bool fullRange = (u_flags.x > 0.5);
    bool bt709     = (u_flags.y > 0.5);

    float y = fullRange ? ySample : ((ySample - (16.0 / 255.0)) * (255.0 / 219.0));
    float u = (uvSample.x - (128.0 / 255.0)) * (fullRange ? 1.0 : (255.0 / 224.0));
    float v = (uvSample.y - (128.0 / 255.0)) * (fullRange ? 1.0 : (255.0 / 224.0));

    float3 rgb;
    if (bt709) {
        // ITU-R BT.709 (Kr = 0.2126, Kb = 0.0722)
        rgb.r = y + 1.5748 * v;
        rgb.g = y - 0.187324 * u - 0.468124 * v;
        rgb.b = y + 1.8556 * u;
    } else {
        // ITU-R BT.601 (Kr = 0.299, Kb = 0.114)
        rgb.r = y + 1.402 * v;
        rgb.g = y - 0.344136 * u - 0.714136 * v;
        rgb.b = y + 1.772 * u;
    }

    return float4(saturate(rgb), 1.0);
}
