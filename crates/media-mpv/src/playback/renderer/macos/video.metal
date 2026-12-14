#include <metal_stdlib>
using namespace metal;

kernel void mirror(texture2d<float, access::read> input [[texture(0)]],
                   texture2d<float, access::write> output [[texture(1)]],
                   uint2 p [[thread_position_in_grid]]) {
    output.write(input.read(uint2(input.get_width() - 1 - p.x, p.y)), p);
}

constexpr sampler linear_filter(coord::normalized, address::clamp_to_edge, filter::linear);

kernel void convert_yuv(texture2d<float> luma [[texture(0)]],
                        texture2d<float> chroma [[texture(1)]],
                        texture2d<half, access::write> output [[texture(2)]],
                        constant float4 *matrix [[buffer(0)]],
                        constant float2 &offset [[buffer(1)]],
                        uint2 p [[thread_position_in_grid]]) {
    float2 uv = (float2(p) + 0.5 - offset) / float2(luma.get_width(), luma.get_height());
    float4 signal(luma.read(p).r, chroma.sample(linear_filter, uv).rg, 1.0);
    output.write(half4(dot(signal, matrix[0]), dot(signal, matrix[1]), dot(signal, matrix[2]), 1.0), p);
}

kernel void convolve(texture2d<half, access::read> input [[texture(0)]],
                     texture2d<half, access::write> output [[texture(1)]],
                     constant half4 *weights [[buffer(0)]],
                     constant float &first [[buffer(1)]],
                     uint2 p [[thread_position_in_grid]]) {
    int2 end = int2(input.get_width(), input.get_height()) - 1;
    half4 sum = weights[first != 0 ? 36 : 72];
    for (int i = 0; i < 9; ++i) {
        int2 pos = clamp(int2(p) + int2(i / 3, i % 3) - 1, int2(0), end);
        half4 x = input.read(uint2(pos));
        constant half4 *w = weights + 4 * i;
        sum += half4x4(w[0], w[1], w[2], w[3]) * (first != 0 ? x : max(x, 0.0h));
        if (first == 0) {
            sum += half4x4(w[36], w[37], w[38], w[39]) * max(-x, 0.0h);
        }
    }
    output.write(sum, p);
}

void write_block(texture2d<float> luma, texture2d<float> chroma,
                 texture2d<float, access::write> out_y, texture2d<float, access::write> out_uv,
                 float4 params, float4 residual, uint2 p) {
    uint2 size(luma.get_width(), luma.get_height());
    float2 inv = 1.0 / float2(size);
    uint2 dst = p;
    if (params.y != 0) dst.x = size.x - 1 - p.x;
    out_uv.write(chroma.sample(linear_filter, (float2(p) + 0.5 - params.zw) * inv), dst);
    for (uint i = 0; i < 4; ++i) {
        uint2 offset(i & 1, i >> 1);
        float2 uv = (float2(p * 2 + offset) + 0.5) * (0.5 * inv);
        float y = luma.sample(linear_filter, uv).r + residual[i] / params.x;
        if (params.y != 0) offset.x ^= 1;
        out_y.write(float4(saturate(y)), dst * 2 + offset);
    }
}

kernel void project(texture2d<float> luma [[texture(0)]],
                    texture2d<float> chroma [[texture(1)]],
                    texture2d<float, access::write> out_y [[texture(2)]],
                    array<texture2d<half, access::read>, 7> layers [[texture(3)]],
                    texture2d<float, access::write> out_uv [[texture(10)]],
                    constant float4 &params [[buffer(0)]],
                    constant half4 *weights [[buffer(1)]],
                    uint2 p [[thread_position_in_grid]]) {
    half4 sum = weights[56];
    for (int i = 0; i < 7; ++i) {
        half4 x = layers[i].read(p);
        constant half4 *w = weights + 8 * i;
        sum += half4x4(w[0], w[1], w[2], w[3]) * max(x, 0.0h);
        sum += half4x4(w[4], w[5], w[6], w[7]) * max(-x, 0.0h);
    }
    write_block(luma, chroma, out_y, out_uv, params, float4(sum), p);
}

kernel void upscale(texture2d<float> luma [[texture(0)]],
                    texture2d<float> chroma [[texture(1)]],
                    texture2d<float, access::write> out_y [[texture(2)]],
                    texture2d<half, access::read> residual [[texture(3)]],
                    texture2d<float, access::write> out_uv [[texture(4)]],
                    constant float4 &params [[buffer(0)]],
                    uint2 p [[thread_position_in_grid]]) {
    write_block(luma, chroma, out_y, out_uv, params, float4(residual.read(p)), p);
}

float4 cubic_weights(float t) {
    float t2 = t * t, t3 = t2 * t;
    return float4(-0.5*t + t2 - 0.5*t3, 1.0 - 2.5*t2 + 1.5*t3,
                  0.5*t + 2.0*t2 - 1.5*t3, -0.5*t2 + 0.5*t3);
}

kernel void spatial(texture2d<float> luma [[texture(0)]],
                    texture2d<float> chroma [[texture(1)]],
                    texture2d<float, access::write> out_uv [[texture(2)]],
                    texture2d<float, access::write> out_y [[texture(3)]],
                    constant float4 &params [[buffer(0)]],
                    uint2 p [[thread_position_in_grid]]) {
    uint2 size(out_y.get_width(), out_y.get_height());
    int2 source(luma.get_width(), luma.get_height());
    float2 pos = (float2(p) + 0.5) * float2(source) / float2(size) - 0.5;
    int2 base = int2(floor(pos));
    float4 wx = cubic_weights(fract(pos.x)), wy = cubic_weights(fract(pos.y));
    float2 step = 1.0 / float2(source);
    float2 start = float2(base) * step;
    float4 a = luma.gather(linear_filter, start);
    float4 b = luma.gather(linear_filter, start + float2(2.0 * step.x, 0.0));
    float4 c = luma.gather(linear_filter, start + float2(0.0, 2.0 * step.y));
    float4 d = luma.gather(linear_filter, start + 2.0 * step);
    float4 rows(dot(wx, float4(a.wz, b.wz)), dot(wx, float4(a.xy, b.xy)),
                dot(wx, float4(c.wz, d.wz)), dot(wx, float4(c.xy, d.xy)));
    float y = dot(wy, rows);
    float lo = min(min(a.y, b.x), min(c.z, d.w));
    float hi = max(max(a.y, b.x), max(c.z, d.w));
    uint2 dst = p;
    if (params.z != 0) dst.x = size.x - 1 - p.x;
    out_y.write(float4(clamp(y,lo,hi)),dst);
    if ((p.x | p.y) % 2 == 0) {
        float2 uv = (float2(p) + 1.0) / float2(size) - params.xy / float2(source);
        out_uv.write(chroma.sample(linear_filter,uv),dst / 2);
    }
}

kernel void restore_color(texture2d<float> luma [[texture(0)]],
                          texture2d<float> chroma [[texture(1)]],
                          texture2d<float> enhanced [[texture(2)]],
                          texture2d<float, access::write> out_uv [[texture(3)]],
                          texture2d<float, access::write> out_y [[texture(4)]],
                          constant float4 &params [[buffer(0)]],
                          uint2 p [[thread_position_in_grid]]) {
    uint2 size(out_y.get_width(), out_y.get_height());
    float2 source(luma.get_width(), luma.get_height());
    float2 uv = (float2(p) + 0.5) / float2(size);
    float4 local = luma.gather(linear_filter, uv);
    float lo = min(min(local.x,local.y), min(local.z,local.w));
    float hi = max(max(local.x,local.y), max(local.z,local.w));
    uint2 dst = p;
    if (params.z != 0) dst.x = size.x - 1 - p.x;
    float y = enhanced.read(p).r;
    if (size.x == luma.get_width() * 2) {
        float2 center = (float2(p / 2) + 0.5) / source;
        y += 0.75 * (luma.read(p / 2).r - enhanced.sample(linear_filter, center).r);
    }
    out_y.write(float4(clamp(y, lo, hi)), dst);
    if ((p.x | p.y) % 2 == 0) {
        float2 pos = (float2(p) + 1.0) / float2(size) - params.xy / source;
        out_uv.write(chroma.sample(linear_filter,pos),dst / 2);
    }
}
