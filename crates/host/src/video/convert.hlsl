// Draws the desktop as NV12: first the brightness plane, then the colour plane at half size.
// BT.709, limited range. Scaling comes from the sampler.

Texture2D<float4> desktop : register(t0);
SamplerState smooth : register(s0);

cbuffer Settings : register(b0) {
    // Width of one brightness pixel, where the whole picture is 1.
    float pixel_width;
    // What ordinary white is in an HDR image, or 0 for an ordinary image.
    float white;
};

struct Place {
    float4 position : SV_Position;
    float2 at : TEXCOORD;
};

// One triangle that covers the picture. No vertex buffer is needed.
Place whole_picture(uint id : SV_VertexID) {
    Place p;
    p.at = float2((id << 1) & 2, id & 2);
    p.position = float4(p.at * float2(2, -2) + float2(-1, 1), 0, 1);
    return p;
}

float3 colour(float2 at) {
    float3 c = desktop.Sample(smooth, at).rgb;
    if (white > 0) {
        // HDR images hold linear light. Anything brighter than ordinary white becomes white.
        c = saturate(c / white);
        c = c <= 0.0031308 ? 12.92 * c : 1.055 * pow(c, 1 / 2.4) - 0.055;
    }
    return c;
}

static const float3 BRIGHTNESS = float3(0.2126, 0.7152, 0.0722);

float luma(Place p) : SV_Target {
    return (16 + 219 * dot(colour(p.at), BRIGHTNESS)) / 255;
}

float2 chroma(Place p) : SV_Target {
    // H.264 places a colour sample on the left one of its two brightness columns, so weigh the
    // columns around that one 1:2:1. Each of the two samples lies between two columns.
    float3 c = (colour(p.at) + colour(p.at - float2(pixel_width, 0))) / 2;
    float y = dot(c, BRIGHTNESS);
    return (128 + 224 * float2((c.b - y) / 1.8556, (c.r - y) / 1.5748)) / 255;
}
