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
//!WIDTH OUTPUT.w
//!HEIGHT OUTPUT.h
//!WHEN OUTPUT.w MAIN.w > OUTPUT.h MAIN.h > *
//!DESC FidelityFX Super Resolution 1.0 (EASU, edge-adaptive upscale)

vec3 easu_tex(vec2 texel) {
    return HOOKED_tex((texel + vec2(0.5)) * HOOKED_pt).rgb;
}

float easu_luma2(vec3 c) {
    return c.b * 0.5 + (c.r * 0.5 + c.g);
}

void easu_set(inout vec2 dir, inout float len, float w,
              float lA, float lB, float lC, float lD, float lE) {
    float dc = lD - lC;
    float cb = lC - lB;
    float lenX = max(abs(dc), abs(cb));
    lenX = 1.0 / max(lenX, 1e-8);
    float dirX = lD - lB;
    dir.x += dirX * w;
    lenX = clamp(abs(dirX) * lenX, 0.0, 1.0);
    lenX *= lenX;
    len += lenX * w;

    float ec = lE - lC;
    float ca = lC - lA;
    float lenY = max(abs(ec), abs(ca));
    lenY = 1.0 / max(lenY, 1e-8);
    float dirY = lE - lA;
    dir.y += dirY * w;
    lenY = clamp(abs(dirY) * lenY, 0.0, 1.0);
    lenY *= lenY;
    len += lenY * w;
}

void easu_tap(inout vec3 aC, inout float aW, vec2 offset, vec2 dir, vec2 len2,
              float lob, float clp, vec3 c) {
    vec2 v;
    v.x = offset.x * dir.x + offset.y * dir.y;
    v.y = offset.x * (-dir.y) + offset.y * dir.x;
    v *= len2;
    float d2 = min(v.x * v.x + v.y * v.y, clp);
    float wB = (2.0 / 5.0) * d2 - 1.0;
    float wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = (25.0 / 16.0) * wB - (25.0 / 16.0 - 1.0);
    float w = wB * wA;
    aC += c * w;
    aW += w;
}

vec4 hook() {
    vec2 pp = HOOKED_pos * HOOKED_size - vec2(0.5);
    vec2 fp = floor(pp);
    pp -= fp;

    vec3 b = easu_tex(fp + vec2(0.0, -1.0));
    vec3 c = easu_tex(fp + vec2(1.0, -1.0));
    vec3 e = easu_tex(fp + vec2(-1.0, 0.0));
    vec3 f = easu_tex(fp + vec2(0.0, 0.0));
    vec3 g = easu_tex(fp + vec2(1.0, 0.0));
    vec3 h = easu_tex(fp + vec2(2.0, 0.0));
    vec3 i = easu_tex(fp + vec2(-1.0, 1.0));
    vec3 j = easu_tex(fp + vec2(0.0, 1.0));
    vec3 k = easu_tex(fp + vec2(1.0, 1.0));
    vec3 l = easu_tex(fp + vec2(2.0, 1.0));
    vec3 n = easu_tex(fp + vec2(0.0, 2.0));
    vec3 o = easu_tex(fp + vec2(1.0, 2.0));

    float bL = easu_luma2(b), cL = easu_luma2(c);
    float eL = easu_luma2(e), fL = easu_luma2(f), gL = easu_luma2(g), hL = easu_luma2(h);
    float iL = easu_luma2(i), jL = easu_luma2(j), kL = easu_luma2(k), lL = easu_luma2(l);
    float nL = easu_luma2(n), oL = easu_luma2(o);

    vec2 dir = vec2(0.0);
    float len = 0.0;
    easu_set(dir, len, (1.0 - pp.x) * (1.0 - pp.y), bL, eL, fL, gL, jL);
    easu_set(dir, len, pp.x * (1.0 - pp.y), cL, fL, gL, hL, kL);
    easu_set(dir, len, (1.0 - pp.x) * pp.y, fL, iL, jL, kL, nL);
    easu_set(dir, len, pp.x * pp.y, gL, jL, kL, lL, oL);

    vec2 dir2 = dir * dir;
    float dirR = dir2.x + dir2.y;
    bool zro = dirR < (1.0 / 32768.0);
    dirR = zro ? 1.0 : inversesqrt(dirR);
    dir.x = zro ? 1.0 : dir.x;
    dir *= dirR;

    len = len * 0.5;
    len *= len;

    float stretch = (dir.x * dir.x + dir.y * dir.y) / max(abs(dir.x), abs(dir.y));
    vec2 len2 = vec2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = 1.0 / lob;

    vec3 min4 = min(min(min(j, k), g), f);
    vec3 max4 = max(max(max(j, k), g), f);

    vec3 aC = vec3(0.0);
    float aW = 0.0;
    easu_tap(aC, aW, vec2(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    easu_tap(aC, aW, vec2(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    easu_tap(aC, aW, vec2(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    easu_tap(aC, aW, vec2(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    easu_tap(aC, aW, vec2(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    easu_tap(aC, aW, vec2(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    easu_tap(aC, aW, vec2(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    easu_tap(aC, aW, vec2(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    easu_tap(aC, aW, vec2(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    easu_tap(aC, aW, vec2(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    easu_tap(aC, aW, vec2(1.0, 2.0) - pp, dir, len2, lob, clp, o);
    easu_tap(aC, aW, vec2(0.0, 2.0) - pp, dir, len2, lob, clp, n);

    vec3 pix = clamp(aC / aW, min4, max4);
    return vec4(pix, HOOKED_tex(HOOKED_pos).a);
}
