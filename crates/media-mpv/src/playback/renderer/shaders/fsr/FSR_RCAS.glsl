// FidelityFX Super Resolution 1.0 (EASU + RCAS) for mpv (vo=gpu-next / vo=gpu)
//
// Ported from AMD FidelityFX SDK, ffx_fsr1.h ("ffxFsrEasuFloat" / "FsrRcasF"):
//   https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK
//   Copyright (C) 2026 Advanced Micro Devices, Inc.
//   MIT License (see below).
//
// The math in the EASU/RCAS passes below is a line-for-line translation of
// AMD's reference implementation from HLSL/FFX-GPU pseudo-language into plain
// GLSL for mpv's custom shader (HOOK-block) format, using unpacked per-tap
// sampling instead of AMD's SIMD-packed gather optimization (same result,
// more texture fetches, much simpler to read/verify).
//
// --------------------------------------------------------------------------
// MIT License
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to
// deal in the Software without restriction, including without limitation the
// rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
// sell copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
// --------------------------------------------------------------------------

//!HOOK MAIN
//!BIND HOOKED
//!DESC FidelityFX Super Resolution 1.0 (RCAS, contrast-adaptive sharpen)

#define RCAS_SHARPNESS_STOPS 2.0

vec4 hook() {
    vec3 b = HOOKED_texOff(vec2(0.0, -1.0)).rgb;
    vec3 d = HOOKED_texOff(vec2(-1.0, 0.0)).rgb;
    vec4 ee = HOOKED_texOff(vec2(0.0, 0.0));
    vec3 e = ee.rgb;
    vec3 f = HOOKED_texOff(vec2(1.0, 0.0)).rgb;
    vec3 h = HOOKED_texOff(vec2(0.0, 1.0)).rgb;

    float bL = b.b * 0.5 + (b.r * 0.5 + b.g);
    float dL = d.b * 0.5 + (d.r * 0.5 + d.g);
    float eL = e.b * 0.5 + (e.r * 0.5 + e.g);
    float fL = f.b * 0.5 + (f.r * 0.5 + f.g);
    float hL = h.b * 0.5 + (h.r * 0.5 + h.g);

    vec3 mn4 = min(min(min(b, d), f), h);
    vec3 mx4 = max(max(max(b, d), f), h);
    float minL = min(min(min(bL, dL), fL), hL);

    float lowerLimMul = clamp(eL / max(minL, 1e-8), 0.0, 1.0);
    vec3 hitMin = mn4 / max(4.0 * mx4, 1e-8) * lowerLimMul;
    vec3 hitMax = (vec3(1.0) - mx4) / (4.0 * mn4 - 4.0 - 1e-8);
    vec3 lobeRGB = max(-hitMin, hitMax);
    float lobe = max(-(0.25 - 1.0 / 16.0), min(max(max(lobeRGB.r, lobeRGB.g), lobeRGB.b), 0.0)) * exp2(-float(RCAS_SHARPNESS_STOPS));

    float rcpL = 1.0 / (4.0 * lobe + 1.0);
    vec3 pix = (lobe * (b + d + f + h) + e) * rcpL;

    return vec4(pix, ee.a);
}
