import * as React from 'react';
import { cn } from '@/lib/utils';

function prefersReducedMotion(): boolean {
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(prefers-reduced-motion: reduce)').matches
  );
}

function supportsFinePointer(): boolean {
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(hover: hover) and (pointer: fine)').matches &&
    !prefersReducedMotion()
  );
}

const VERT_SRC = `#version 300 es
precision highp float;
const vec2 POS[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
out vec2 v_uv;
void main() {
  vec2 p = POS[gl_VertexID];
  v_uv = p * 0.5 + 0.5;
  gl_Position = vec4(p, 0.0, 1.0);
}
`;

function compileShader(
  gl: WebGL2RenderingContext,
  type: number,
  source: string,
): WebGLShader | null {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    gl.deleteShader(shader);
    return null;
  }
  return shader;
}

export function Magnetic(p: {
  children: React.ReactNode;
  className?: string;
  strength?: number;
  maxOffset?: number;
}) {
  const ref = React.useRef<HTMLSpanElement | null>(null);
  const strength = p.strength ?? 0.22;
  const maxOffset = p.maxOffset ?? 10;

  React.useEffect(() => {
    const el = ref.current;
    if (!el || !supportsFinePointer()) return;

    let tx = 0;
    let ty = 0;
    let x = 0;
    let y = 0;
    let rafId = 0;

    const tick = () => {
      rafId = 0;
      x += (tx - x) * 0.16;
      y += (ty - y) * 0.16;
      if (Math.hypot(tx - x, ty - y) < 0.08 && tx === 0 && ty === 0) {
        x = 0;
        y = 0;
        el.style.transform = '';
        return;
      }
      el.style.transform = `translate3d(${x.toFixed(2)}px, ${y.toFixed(2)}px, 0)`;
      if (Math.hypot(tx - x, ty - y) >= 0.08) {
        rafId = window.requestAnimationFrame(tick);
      }
    };

    const start = () => {
      if (!rafId) rafId = window.requestAnimationFrame(tick);
    };

    const onMove = (e: PointerEvent) => {
      const r = el.getBoundingClientRect();
      const dx = (e.clientX - (r.left + r.width * 0.5)) * strength;
      const dy = (e.clientY - (r.top + r.height * 0.5)) * strength;
      tx = Math.max(-maxOffset, Math.min(maxOffset, dx));
      ty = Math.max(-maxOffset, Math.min(maxOffset, dy));
      start();
    };
    const onLeave = () => {
      tx = 0;
      ty = 0;
      start();
    };

    el.addEventListener('pointermove', onMove, { passive: true });
    el.addEventListener('pointerleave', onLeave, { passive: true });
    return () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      el.removeEventListener('pointermove', onMove);
      el.removeEventListener('pointerleave', onLeave);
      el.style.transform = '';
    };
  }, [strength, maxOffset]);

  return (
    <span ref={ref} className={cn('inline-flex will-change-transform', p.className)}>
      {p.children}
    </span>
  );
}

export function TiltPlate(p: { children: React.ReactNode; className?: string; maxTilt?: number }) {
  const ref = React.useRef<HTMLDivElement | null>(null);
  const sheenRef = React.useRef<HTMLDivElement | null>(null);
  const maxTilt = p.maxTilt ?? 3.2;

  React.useEffect(() => {
    const el = ref.current;
    const sheen = sheenRef.current;
    if (!el || !sheen || !supportsFinePointer()) return;

    let trx = 0;
    let tryY = 0;
    let rx = 0;
    let ry = 0;
    let tsx = 0;
    let tsy = 0;
    let sx = 0;
    let sy = 0;
    let active = false;
    let rafId = 0;

    const tick = () => {
      rafId = 0;
      rx += (trx - rx) * 0.12;
      ry += (tryY - ry) * 0.12;
      sx += (tsx - sx) * 0.14;
      sy += (tsy - sy) * 0.14;
      const settled = Math.hypot(trx - rx, tryY - ry) < 0.04;
      if (settled && !active) {
        rx = 0;
        ry = 0;
        el.style.transform = '';
        return;
      }
      el.style.transform = `perspective(1200px) rotateX(${rx.toFixed(2)}deg) rotateY(${ry.toFixed(2)}deg)`;
      sheen.style.transform = `translate3d(${sx.toFixed(1)}px, ${sy.toFixed(1)}px, 0)`;
      if (!settled || active) {
        rafId = window.requestAnimationFrame(tick);
      }
    };

    const start = () => {
      if (!rafId) rafId = window.requestAnimationFrame(tick);
    };

    const onEnter = (e: PointerEvent) => {
      const r = el.getBoundingClientRect();
      active = true;
      sx = e.clientX - r.left;
      sy = e.clientY - r.top;
      tsx = sx;
      tsy = sy;
      sheen.style.opacity = '1';
      start();
    };
    const onMove = (e: PointerEvent) => {
      const r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) return;
      const px = (e.clientX - r.left) / r.width;
      const py = (e.clientY - r.top) / r.height;
      tryY = (px - 0.5) * 2 * maxTilt;
      trx = (0.5 - py) * 2 * maxTilt;
      tsx = e.clientX - r.left;
      tsy = e.clientY - r.top;
      start();
    };
    const onLeave = () => {
      active = false;
      trx = 0;
      tryY = 0;
      sheen.style.opacity = '0';
      start();
    };

    el.addEventListener('pointerenter', onEnter, { passive: true });
    el.addEventListener('pointermove', onMove, { passive: true });
    el.addEventListener('pointerleave', onLeave, { passive: true });
    return () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      el.removeEventListener('pointerenter', onEnter);
      el.removeEventListener('pointermove', onMove);
      el.removeEventListener('pointerleave', onLeave);
      el.style.transform = '';
    };
  }, [maxTilt]);

  return (
    <div ref={ref} className={cn('relative overflow-hidden', p.className)}>
      {p.children}
      <div
        ref={sheenRef}
        aria-hidden="true"
        className="optical-sheen pointer-events-none absolute -top-48 -left-48 h-96 w-96 rounded-full opacity-0 transition-opacity duration-300"
      />
    </div>
  );
}

const APERTURE_PATH_D =
  'M11.83 8.4L21.86 8.4A10.5 10.5 0 0 0 15.47 2.09ZM15.03 10.05L20.05 18.74A10.5 10.5 0 0 0 22.32 10.05ZM15.2 13.65L10.19 22.34A10.5 10.5 0 0 0 18.85 19.96ZM12.17 15.6L2.14 15.6A10.5 10.5 0 0 0 8.53 21.91ZM8.97 13.95L3.95 5.26A10.5 10.5 0 0 0 1.68 13.95ZM8.8 10.35L13.81 1.66A10.5 10.5 0 0 0 5.15 4.04Z';

const SHUTTER_FRAG_SRC = `#version 300 es
precision highp float;

in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_cssRes;
uniform float u_dpr;
uniform vec2 u_pointer;
uniform float u_hover;
uniform float u_dark;
uniform float u_reduced;
uniform vec4 u_anchor;
uniform float u_cyFrac;
uniform float u_aperture;
uniform float u_shutter;
uniform float u_pulse;

const float PI = 3.14159265359;
const float TAU = 6.28318530718;

float hash12(vec2 p) {
  vec3 p3 = fract(vec3(p.xyx) * 0.1031);
  p3 += dot(p3, p3.yzx + 33.33);
  return fract((p3.x + p3.y) * p3.z);
}

float wrapPi(float a) {
  return mod(a + PI, TAU) - PI;
}

float hairline(float d, float width, float aa) {
  float halfW = width * 0.5;
  return 1.0 - smoothstep(max(0.0, halfW - aa * 0.5), halfW + aa * 0.5, d);
}

float dashedLine(float dPerp, float along, float period, float duty, float width, float aa) {
  float phase = abs(fract(along / period + 0.5) - 0.5) * period;
  float dash = 1.0 - smoothstep(period * duty * 0.5 - aa * 0.5, period * duty * 0.5 + aa * 0.5, phase);
  return hairline(dPerp, width, aa) * dash;
}

void main() {
  vec2 res = max(u_cssRes, vec2(1.0));
  float dpr = max(u_dpr, 1.0);
  float aa = 1.0 / dpr;
  float lwFine = 0.92 / (1.0 + 0.22 * (dpr - 1.0));
  vec2 cssPx = gl_FragCoord.xy / dpr;
  float aspect = res.x / res.y;

  // Align lens cleanly inside prismAnchorRef when supplied, else the 5 / 3 / 4 window or center.
  float wide = smoothstep(1.10, 1.48, aspect);
  float narrowScale = mix(0.80, 1.0, smoothstep(420.0, 680.0, res.x));
  float rDesktop = min(res.x * 0.082, res.y * 0.178);
  if (u_anchor.z > 1.0 && wide >= 0.5) {
    rDesktop = min(rDesktop, u_anchor.z * 0.42);
  }
  float rNarrow = min(res.x * 0.22, res.y * 0.155) * narrowScale;
  if (u_anchor.w > 1.0 && wide < 0.5) {
    rNarrow = min(rNarrow, u_anchor.w * 0.34);
  }
  float R = clamp(mix(rNarrow, rDesktop, wide), 54.0, 118.0);

  vec2 ptrCss = u_pointer * res;
  vec2 ptrNorm = (u_pointer - 0.5) * 2.0;
  vec2 parallax = (ptrNorm * vec2(7.0, 5.5) * u_hover) * (1.0 - u_reduced);

  float cxFrac = u_anchor.x >= 0.0 ? u_anchor.x : mix(0.50, 0.538, smoothstep(1.15, 1.50, aspect));
  float cyFrac = u_anchor.x >= 0.0 ? u_anchor.y : u_cyFrac;
  vec2 lensCenter = vec2(res.x * cxFrac, res.y * cyFrac) + parallax;

  // Pixel-snapped 64px mathematical drafting grid with 128px major '+' registration ticks.
  vec2 gridOrigin = floor(res * 0.5);
  vec2 gPos = cssPx - gridOrigin;
  vec2 gCell = abs(fract(gPos / 64.0 + 0.5) - 0.5) * 64.0;
  float gridLine = max(hairline(gCell.x, lwFine, aa), hairline(gCell.y, lwFine, aa));

  vec2 mCell = abs(fract(gPos / 128.0 + 0.5) - 0.5) * 128.0;
  float tickArm = 4.5;
  float tickH = hairline(mCell.y, lwFine, aa) * (1.0 - smoothstep(tickArm - aa, tickArm, mCell.x));
  float tickV = hairline(mCell.x, lwFine, aa) * (1.0 - smoothstep(tickArm - aa, tickArm, mCell.y));
  float tickMask = max(tickH, tickV);

  // Base canvas & grid tone.
  vec3 bg = mix(vec3(0.98039), vec3(0.03922), u_dark);
  vec3 gridCol = mix(vec3(0.92157), vec3(0.13333), u_dark);
  vec3 tickCol = mix(vec3(0.75), vec3(0.25), u_dark);
  vec3 inkMono = mix(vec3(0.09020), vec3(0.98039), u_dark);

  // Subtle proximity response on drafting grid around the pointer and optical bench.
  float ptrDistPx = length(cssPx - ptrCss);
  float ptrGlow = exp(-(ptrDistPx * ptrDistPx) / (190.0 * 190.0)) * u_hover;
  float benchDist = length(cssPx - lensCenter);
  float benchLift = exp(-(benchDist * benchDist) / (R * R * 5.0));
  float leftQuiet = mix(1.0, 0.78 + 0.22 * smoothstep(0.08, 0.42, v_uv.x), wide);

  vec3 col = bg;
  float gridAlpha = clamp((0.88 + benchLift * 0.12) * leftQuiet, 0.0, 1.0);
  col = mix(col, gridCol, gridLine * gridAlpha);
  col = mix(col, mix(gridCol, inkMono, 0.28), gridLine * ptrGlow * 0.48);

  float tickBaseAlpha = clamp((0.68 + benchLift * 0.22) * leftQuiet, 0.0, 1.0);
  col = mix(col, tickCol, tickMask * tickBaseAlpha);
  col = mix(col, inkMono, tickMask * ptrGlow * 0.58);

  // Lens local coordinates & soft directional studio key light (upper-left, guided by pointer).
  vec2 p = cssPx - lensCenter;
  float rFrag = length(p);
  float fragAng = atan(p.y, p.x);

  vec2 toPtr = ptrCss - lensCenter;
  float toPtrLen = length(toPtr);
  vec2 ptrDir = toPtrLen > 2.0 ? toPtr / toPtrLen : vec2(-0.58, 0.81);
  vec2 restLight = normalize(vec2(-0.58, 0.81));
  vec2 lightDir = normalize(mix(restLight, ptrDir, u_hover * 0.58));

  float ap = clamp(u_aperture, 0.0, 1.0);
  float rBarrelOut = R;
  float rBezelIn = R * 0.912;
  float rIrisOut = R * 0.842;
  float rGonio = R * 1.175;
  float rRefDash = R * 1.068;

  // Delicate ambient contact shadow beneath the circular barrel on the drafting paper.
  if (rFrag > rBarrelOut - 1.0 && rFrag < rBarrelOut + 24.0) {
    float drop = exp(-pow(max(rFrag - rBarrelOut, 0.0) / 11.0, 1.55));
    col = mix(col, vec3(0.0), drop * mix(0.065, 0.0, u_dark));
  }

  // Subtle dashed focal-plane reference ring outside the lens barrel.
  if (abs(rFrag - rRefDash) < 4.0) {
    float refArc = dashedLine(abs(rFrag - rRefDash), fragAng * rRefDash, 6.5, 0.42, lwFine * 0.9, aa);
    col = mix(col, inkMono, refArc * mix(0.14, 0.18, u_dark));
  }

  // Outer 72-tick monochrome aperture goniometer ring (5 deg minor, 30 deg major).
  float arcCenter = PI * 0.5;
  if (rFrag > rGonio - 15.0 && rFrag < rGonio + 8.0) {
    float sector = TAU / 72.0;
    float nearestIdx = floor(fragAng / sector + 0.5);
    float nearestAng = nearestIdx * sector;
    float angDistPx = abs(wrapPi(fragAng - nearestAng)) * rFrag;
    bool isMajor = mod(nearestIdx + 72.0, 6.0) < 0.5;
    float tickLen = isMajor ? 7.5 : 3.2;
    float tickRadial =
      smoothstep(rGonio - tickLen - aa, rGonio - tickLen, rFrag) *
      (1.0 - smoothstep(rGonio, rGonio + aa, rFrag));
    float tickLine = hairline(angDistPx, isMajor ? lwFine * 1.15 : lwFine * 0.85, aa) * tickRadial;

    float nearPtr = u_hover * exp(-pow(wrapPi(fragAng - atan(ptrDir.y, ptrDir.x)) / 0.28, 2.0));
    float tickAlpha = clamp(mix(0.18, 0.28, isMajor ? 1.0 : 0.0) + nearPtr * 0.42, 0.0, 0.78);
    col = mix(col, inkMono, tickLine * tickAlpha);

    // Crisp 12 o'clock focus index tick and matching 6 o'clock registration tick.
    float topDist = abs(wrapPi(fragAng - arcCenter)) * rFrag;
    float botDist = abs(wrapPi(fragAng + arcCenter)) * rFrag;
    float idxRadial =
      smoothstep(rGonio - 10.5 - aa, rGonio - 10.5, rFrag) *
      (1.0 - smoothstep(rGonio + 5.0, rGonio + 5.0 + aa, rFrag));
    col = mix(col, inkMono, hairline(topDist, lwFine * 1.35, aa) * idxRadial * 0.72);
    float botRadial =
      smoothstep(rGonio - 9.0 - aa, rGonio - 9.0, rFrag) *
      (1.0 - smoothstep(rGonio + 1.5, rGonio + 1.5 + aa, rFrag));
    col = mix(col, inkMono, hairline(botDist, lwFine * 1.1, aa) * botRadial * 0.48);

    // Subtle pointer-tracking index tick sliding smoothly along rGonio when hovering.
    if (u_hover > 0.01) {
      float pTickDist = abs(wrapPi(fragAng - atan(ptrDir.y, ptrDir.x))) * rFrag;
      float pTickRad =
        smoothstep(rGonio - 10.0 - aa, rGonio - 10.0, rFrag) *
        (1.0 - smoothstep(rGonio + 2.0, rGonio + 2.0 + aa, rFrag));
      col = mix(col, inkMono, hairline(pTickDist, lwFine * 1.25, aa) * pTickRad * 0.68 * u_hover);
    }
  }

  // Expanding monochrome hairline shutter-release pulse wave on click/tap.
  if (u_pulse > 0.001) {
    float pulseR = R * (1.02 + u_pulse * 0.62);
    float pulseAlpha = (1.0 - u_pulse) * (1.0 - u_pulse) * smoothstep(0.0, 0.12, u_pulse);
    float pulseRing = hairline(abs(rFrag - pulseR), 1.25 * lwFine, aa) * pulseAlpha;
    col = mix(col, inkMono, pulseRing * mix(0.45, 0.58, u_dark));
  }

  // Circular machined lens barrel & 6-blade interlocking mechanical iris shutter.
  // Blade angle is strictly bound to ap so blades remain completely still when pointer is idle.
  float bladeRot = 0.24 + ap * 0.94;
  float barrelMask = 1.0 - smoothstep(rBarrelOut - aa * 0.5, rBarrelOut + aa * 0.5, rFrag);
  if (barrelMask > 0.001) {
    vec2 radDir = rFrag > 0.001 ? p / rFrag : vec2(0.0, 1.0);
    float dirLight = dot(radDir, lightDir);
    float aniso = pow(abs(sin((fragAng - atan(lightDir.y, lightDir.x)) * 2.0)), 3.0);

    // Outer anodized knurled bezel (rotates subtly in lockstep with aperture blades).
    float knurl = 0.5 + 0.5 * cos((fragAng - bladeRot * 0.36) * 96.0);
    float inBezel = smoothstep(rBezelIn - aa, rBezelIn + aa, rFrag);
    vec3 barrelLight = vec3(0.045) + vec3(0.048) * (0.5 + 0.5 * dirLight) + vec3(0.032) * aniso;
    vec3 barrelDark = vec3(0.088) + vec3(0.068) * (0.5 + 0.5 * dirLight) + vec3(0.055) * aniso;
    vec3 lensCol = mix(barrelLight, barrelDark, u_dark);
    lensCol += vec3(mix(0.052, 0.068, u_dark)) * knurl * inBezel;

    // Stepped inner housing chamfer ring between rIrisOut and rBezelIn.
    float inStep = (1.0 - inBezel) * smoothstep(rIrisOut - aa, rIrisOut + aa, rFrag);
    float stepSlope = 0.5 - 0.5 * dirLight;
    vec3 stepLight = vec3(0.095) + vec3(0.09) * stepSlope;
    vec3 stepDark = vec3(0.145) + vec3(0.105) * stepSlope;
    lensCol = mix(lensCol, mix(stepLight, stepDark, u_dark), inStep);

    // Hairline machined ring grooves at rBezelIn and rIrisOut.
    float bezelGroove = hairline(abs(rFrag - rBezelIn), lwFine * 1.15, aa);
    float irisLip = hairline(abs(rFrag - rIrisOut), lwFine * 1.25, aa);
    lensCol = mix(lensCol, vec3(mix(0.32, 0.58, u_dark)), bezelGroove * 0.72);
    lensCol = mix(lensCol, vec3(mix(0.42, 0.76, u_dark)), irisLip * 0.82);

    // Subtle achromatic metallic glint on the upper machined chamfer.
    float rimGlint = hairline(abs(rFrag - mix(rIrisOut, rBezelIn, 0.5)), 2.0 * lwFine, aa * 1.4);
    float rimAng = exp(-pow(wrapPi(fragAng - atan(lightDir.y, lightDir.x)) / 0.55, 2.0));
    lensCol += vec3(1.0) * rimGlint * rimAng * mix(0.18, 0.28, u_dark);

    // Interior iris + achromatic optical glass element (rFrag <= rIrisOut).
    float irisMask = 1.0 - smoothstep(rIrisOut - aa * 0.5, rIrisOut + aa * 0.5, rFrag);
    if (irisMask > 0.001) {
      // Allow complete closure at ap = 0 and full retraction past rIrisOut at ap = 1.
      float rAp = max(0.0001, ap * (rIrisOut * 1.02));

      // Exact half-plane partition of the 6 interlocking iris blades (no dynamic array indexing).
      float th5 = bladeRot + 5.0 * (TAU / 6.0);
      float prevD = dot(p, vec2(cos(th5), sin(th5))) - rAp;
      float apSdf = prevD;
      float dOwner = 0.0;
      float dPrev = -1.0;
      vec2 nOwner = vec2(cos(bladeRot), sin(bladeRot));
      bool foundOwner = false;

      for (int k = 0; k < 6; k++) {
        float th = bladeRot + float(k) * (TAU / 6.0);
        vec2 nk = vec2(cos(th), sin(th));
        float dk = dot(p, nk) - rAp;
        apSdf = max(apSdf, dk);
        if (!foundOwner && dk >= 0.0 && prevD < 0.0) {
          foundOwner = true;
          dOwner = dk;
          dPrev = prevD;
          nOwner = nk;
        }
        prevD = dk;
      }

      // Deep multi-element photorealistic achromatic camera objective (in both light & dark modes).
      // Layered counter-parallax depth mimics looking down a stepped Leica/Zeiss glass barrel.
      float rO = rIrisOut;
      float lAng = atan(lightDir.y, lightDir.x);

      // Layer 0: Outer matte-black baffled lens tube with fine anti-glare light-trap grooves.
      vec2 gp0 = p + parallax * 0.25;
      float r0 = length(gp0);
      vec2 dir0 = r0 > 0.001 ? gp0 / r0 : vec2(0.0, 1.0);
      float baffle = 0.5 + 0.5 * cos(r0 * 1.95);
      vec3 glassCol =
        vec3(0.028, 0.030, 0.035) +
        vec3(0.026) * (0.5 - 0.5 * dot(dir0, lightDir)) +
        vec3(0.014) * baffle;

      // Layer 1: Primary convex front objective element (r <= 0.78 * rO).
      vec2 gp1 = p + parallax * 0.52;
      float r1 = length(gp1);
      float ang1 = atan(gp1.y, gp1.x);
      vec2 dir1 = r1 > 0.001 ? gp1 / r1 : vec2(0.0, 1.0);
      float norm1 = clamp(r1 / max(rO * 0.78, 1.0), 0.0, 1.0);
      float m1 = 1.0 - smoothstep(rO * 0.78 - aa, rO * 0.78 + aa, r1);
      vec3 dome1 = mix(vec3(0.056, 0.062, 0.074), vec3(0.018, 0.021, 0.027), norm1 * norm1);
      float fresnel1 = pow(norm1, 2.8) * (0.28 + 0.72 * max(dot(dir1, lightDir), 0.0));
      dome1 += vec3(0.14, 0.16, 0.19) * fresnel1;
      glassCol = mix(glassCol, dome1, m1);

      // Machined retaining ring & secondary stepped baffle ring.
      float ring1 = hairline(abs(r1 - rO * 0.78), lwFine * 1.35, aa);
      float ring1Lit = 0.35 + 0.65 * (0.5 + 0.5 * dot(dir1, lightDir));
      glassCol = mix(glassCol, vec3(0.58, 0.62, 0.68), ring1 * 0.62 * ring1Lit);
      float ringMid = hairline(abs(r1 - rO * 0.66), lwFine * 0.9, aa);
      glassCol = mix(glassCol, vec3(0.42, 0.46, 0.52), ringMid * 0.28);

      // Layer 2: Recessed inner meniscus lens group (r <= 0.52 * rO).
      vec2 gp2 = p + parallax * 0.90;
      float r2 = length(gp2);
      float ang2 = atan(gp2.y, gp2.x);
      vec2 dir2 = r2 > 0.001 ? gp2 / r2 : vec2(0.0, 1.0);
      float norm2 = clamp(r2 / max(rO * 0.52, 1.0), 0.0, 1.0);
      float m2 = 1.0 - smoothstep(rO * 0.52 - aa, rO * 0.52 + aa, r2);
      vec3 dome2 = mix(vec3(0.028, 0.033, 0.042), vec3(0.008, 0.010, 0.014), norm2 * norm2);
      glassCol = mix(glassCol, dome2, m2);
      float ring2 = hairline(abs(r2 - rO * 0.52), lwFine * 1.2, aa);
      float ring2Lit = 0.32 + 0.68 * (0.5 - 0.5 * dot(dir2, lightDir));
      glassCol = mix(glassCol, vec3(0.66, 0.70, 0.76), ring2 * 0.58 * ring2Lit);

      // Layer 3: Deep optical pupil & recessed condenser aperture (r <= 0.29 * rO).
      vec2 gp3 = p + parallax * 1.28;
      float r3 = length(gp3);
      vec2 dir3 = r3 > 0.001 ? gp3 / r3 : vec2(0.0, 1.0);
      float m3 = 1.0 - smoothstep(rO * 0.29 - aa, rO * 0.29 + aa, r3);
      glassCol = mix(glassCol, vec3(0.004, 0.005, 0.008), m3);
      float ring3 = hairline(abs(r3 - rO * 0.29), lwFine * 1.1, aa);
      float ring3Lit = 0.30 + 0.70 * (0.5 + 0.5 * dot(dir3, lightDir));
      glassCol = mix(glassCol, vec3(0.54, 0.58, 0.65), ring3 * 0.52 * ring3Lit);

      // Layer 4: Faint recessed optical sensor sheen at the very core of the pupil.
      vec2 gp4 = p + parallax * 1.60;
      float r4 = length(gp4);
      float coreSheen = exp(-(r4 * r4) / (rO * rO * 0.018)) * m3;
      glassCol += vec3(0.065, 0.078, 0.098) * coreSheen;
      float ring4 = hairline(abs(r4 - rO * 0.135), lwFine * 0.85, aa) * m3;
      glassCol = mix(glassCol, vec3(0.45, 0.50, 0.58), ring4 * 0.32);

      // Glossy curved studio softbox reflection & multi-element catchlights across the convex dome.
      float domeMask = 1.0 - smoothstep(rO * 0.94 - aa, rO * 0.94 + aa, rFrag);
      float glintBoost = 1.0 + u_shutter * 0.75;
      float dAng1 = wrapPi(ang1 - lAng);
      float softBand =
        smoothstep(rO * 0.50, rO * 0.56, r1) *
        (1.0 - smoothstep(rO * 0.68, rO * 0.74, r1)) *
        exp(-pow(dAng1 / 0.56, 2.0));
      glassCol = mix(glassCol, vec3(0.90, 0.94, 0.99), softBand * 0.34 * domeMask * glintBoost);

      // Razor-sharp outer specular streak along the curved front element lip.
      float rimStreak =
        hairline(abs(r1 - rO * 0.695), 2.2 * lwFine, aa * 1.5) *
        exp(-pow(dAng1 / 0.42, 2.0));
      glassCol = mix(glassCol, vec3(0.97, 0.98, 1.0), rimStreak * 0.72 * domeMask * glintBoost);

      // Secondary opposite-side inverted meniscus reflection (classic multi-element lens cue).
      float dAng2 = wrapPi(ang2 - (lAng + PI));
      float oppArc =
        exp(-pow((r2 - rO * 0.41) / (rO * 0.042), 2.0)) *
        exp(-pow(dAng2 / 0.48, 2.0));
      glassCol += vec3(0.72, 0.78, 0.88) * oppArc * 0.24 * m1 * glintBoost;

      // Dual crisp glossy catchlight dots (primary upper-left + tiny inverted opposite pinpoint).
      vec2 catch1 = lightDir * (rO * 0.28) - parallax * 0.20;
      float c1Core = exp(-dot(p - catch1, p - catch1) / (rO * rO * 0.0042));
      float c1Halo = exp(-dot(p - catch1, p - catch1) / (rO * rO * 0.022));
      glassCol += vec3(0.92, 0.95, 1.0) * (c1Halo * 0.16 + c1Core * 0.72) * domeMask * glintBoost;

      vec2 catch2 = -lightDir * (rO * 0.17) - parallax * 0.55;
      float c2Core = exp(-dot(p - catch2, p - catch2) / (rO * rO * 0.0014));
      glassCol += vec3(0.88, 0.92, 0.98) * c2Core * 0.56 * m2 * glintBoost;

      // Deep inner barrel seating vignette around rIrisOut so glass sits recessed below the bezel.
      float glassRimAo = smoothstep(rO - 16.0, rO, rFrag);
      glassCol = mix(glassCol, vec3(0.0), glassRimAo * 0.62);

      // Ambient occlusion shadow cast onto the recessed glass directly beneath the 6 iris blades.
      float cavityAo = exp(min(apSdf, 0.0) / 11.0) * (1.0 - smoothstep(0.92, 1.0, ap));
      glassCol = mix(glassCol, vec3(0.0), cavityAo * 0.62);

      // Brief crisp exposure glint across the optical dome during shutter snap.
      glassCol += vec3(0.94, 0.96, 1.0) * u_shutter * 0.16;

      // Compute satin anodized graphite 6-blade shading (distinct from both black barrel and pitch-black glass).
      float bladeLightDot = 0.5 + 0.5 * dot(nOwner, lightDir);
      vec2 tOwner = vec2(-nOwner.y, nOwner.x);
      float brush = 0.5 + 0.5 * sin(dot(p, tOwner) * 1.45 + dot(p, nOwner) * 0.25);
      float radShade = smoothstep(rIrisOut, rIrisOut * 0.28, rFrag);

      vec3 bLight = vec3(0.112, 0.115, 0.122) + vec3(0.068) * bladeLightDot + vec3(0.016) * brush + vec3(0.018) * radShade;
      vec3 bDark = vec3(0.132, 0.136, 0.146) + vec3(0.072) * bladeLightDot + vec3(0.018) * brush + vec3(0.022) * radShade;
      vec3 bladeCol = mix(bLight, bDark, u_dark);

      // Subtle overlapping contact shadow behind the adjacent blade's leading lip + edge chamfer bevel.
      float underDist = max(-dPrev, 0.0);
      float overShadow = exp(-underDist / 7.5);
      bladeCol *= 1.0 - overShadow * 0.48;

      float leadBevel = exp(-max(dOwner, 0.0) / 2.6) * (0.45 + 0.55 * max(dot(nOwner, -lightDir), 0.0));
      bladeCol += vec3(0.17) * leadBevel;

      // Crisp recessed housing vignette right where blades tuck into rIrisOut.
      float pocketAo = smoothstep(rIrisOut - 9.0, rIrisOut, rFrag);
      bladeCol *= 1.0 - pocketAo * 0.36;

      // Crisp anti-aliased tangent seam separating every adjacent overlapping blade
      // (mirrors the BrandLogo negative-space seam grammar and hides the discrete owner switch).
      float seamDist = min(dOwner, underDist);
      float seamHalfW = 0.88 * lwFine + 0.14;
      float seamMask = (1.0 - smoothstep(seamHalfW - aa * 0.5, seamHalfW + aa * 0.5, seamDist)) *
        smoothstep(0.0, aa * 1.5, apSdf);
      vec3 seamCol = vec3(0.84, 0.86, 0.89);
      bladeCol = mix(bladeCol, seamCol, seamMask * 0.90);

      // Composite blades cleanly over the recessed optical glass cavity; seal completely at ap = 0.
      float openVis = smoothstep(0.002, 0.018, ap);
      float bladeMask = mix(1.0, smoothstep(-aa * 0.5, aa * 0.5, apSdf), openVis);
      vec3 innerCol = mix(glassCol, bladeCol, bladeMask);

      // Razor-sharp machined metallic bevel right along the hexagonal aperture opening rim.
      float hexRim = hairline(abs(apSdf), lwFine * 1.3, aa) * openVis;
      innerCol = mix(innerCol, vec3(0.92, 0.94, 0.96), hexRim * 0.86);

      lensCol = mix(lensCol, innerCol, irisMask);
    }

    col = mix(col, lensCol, barrelMask);
  }

  // Razor-sharp outer lens barrel perimeter stroke (pure #000000 in light, crisp #fafafa in dark).
  float rimMask = hairline(abs(rFrag - rBarrelOut), mix(1.1, 1.55, u_dark) * lwFine + mix(0.0, 0.18, u_dark), aa);
  col = mix(col, mix(vec3(0.0), vec3(0.98039), u_dark), rimMask);

  // Subtle 1-LSB dither to prevent 8-bit banding on delicate gradients.
  float dither = (hash12(gl_FragCoord.xy) - 0.5) / 255.0 * 1.4;
  fragColor = vec4(clamp(col + dither, 0.0, 1.0), 1.0);
}
`;

interface PrismFallbackLayout {
  xPct: number;
  yPct: number;
  radiusPx: number;
}

const DEFAULT_FALLBACK_LAYOUT: PrismFallbackLayout = {
  xPct: 53.8,
  yPct: 50,
  radiusPx: 108,
};

function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = Math.min(1, Math.max(0, (x - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

function easeInOutSine(t: number): number {
  return 0.5 - 0.5 * Math.cos(Math.PI * Math.min(1, Math.max(0, t)));
}

function computeFallbackLayout(
  cssW: number,
  cssH: number,
  hasAnchor: boolean,
  anchorX: number,
  anchorYTop: number,
  anchorW: number,
  anchorH: number,
  cyFrac: number | undefined,
): PrismFallbackLayout {
  const aspect = cssW / Math.max(cssH, 1);
  const wide = smoothstep(1.1, 1.48, aspect);
  const narrowScale = 0.8 + 0.2 * smoothstep(420, 680, cssW);
  let rDesktop = Math.min(cssW * 0.082, cssH * 0.178);
  if (hasAnchor && anchorW > 1 && wide >= 0.5) {
    rDesktop = Math.min(rDesktop, anchorW * 0.42);
  }
  let rNarrow = Math.min(cssW * 0.22, cssH * 0.155) * narrowScale;
  if (hasAnchor && anchorH > 1 && wide < 0.5) {
    rNarrow = Math.min(rNarrow, anchorH * 0.34);
  }
  const radiusPx = Math.round(Math.min(118, Math.max(54, rNarrow + (rDesktop - rNarrow) * wide)));
  const xPct =
    Math.round((hasAnchor ? anchorX : 0.5 + 0.038 * smoothstep(1.15, 1.5, aspect)) * 1000) / 10;
  const yPct = Math.round((hasAnchor ? anchorYTop : (cyFrac ?? 0.5)) * 1000) / 10;
  return { xPct, yPct, radiusPx };
}

function measurePrismAnchor(
  containerRect: DOMRect,
  anchor: HTMLElement | null | undefined,
): { hasAnchor: boolean; x: number; yTop: number; w: number; h: number } {
  if (!anchor || containerRect.width < 1 || containerRect.height < 1) {
    return { hasAnchor: false, x: -1, yTop: 0.5, w: 0, h: 0 };
  }
  const ar = anchor.getBoundingClientRect();
  if (ar.width < 1 || ar.height < 1) {
    return { hasAnchor: false, x: -1, yTop: 0.5, w: 0, h: 0 };
  }
  return {
    hasAnchor: true,
    x: (ar.left + ar.width * 0.5 - containerRect.left) / containerRect.width,
    yTop: (ar.top + ar.height * 0.5 - containerRect.top) / containerRect.height,
    w: ar.width,
    h: ar.height,
  };
}

const FALLBACK_SEAM_ANGLES = [0, 60, 120, 180, 240, 300] as const;
const HEX_CLIP = 'polygon(25% 6.7%, 75% 6.7%, 100% 50%, 75% 93.3%, 25% 93.3%, 0% 50%)';
const INTERACTIVE_SELECTOR =
  'a, button, input, select, textarea, label, [role="tab"], [role="button"], [role="switch"]';

function PrismFallbackBackdrop(p: { isDark: boolean; layout: PrismFallbackLayout }) {
  const r = p.layout.radiusPx;
  const gonioD = r * 2.35;
  const refD = r * 2.136;
  const bezelD = r * 1.824;
  const irisD = r * 1.684;
  const apApothem = r * 0.36;
  const hexD = (apApothem * 4) / Math.sqrt(3);
  const gridColor = 'var(--border)';
  const tickColor = 'var(--border-strong)';
  const gonioMask =
    'radial-gradient(farthest-side, transparent calc(100% - 7px), rgb(0 0 0 / 1) calc(100% - 6.5px))';

  return (
    <div
      aria-hidden="true"
      data-prism-fallback="true"
      className="pointer-events-none absolute inset-0 z-0 isolate overflow-hidden bg-background select-none"
      style={{
        backgroundImage: [
          `radial-gradient(circle, ${tickColor} 1px, transparent 1.25px)`,
          `linear-gradient(to right, ${gridColor} 1px, transparent 1px)`,
          `linear-gradient(to bottom, ${gridColor} 1px, transparent 1px)`,
        ].join(', '),
        backgroundSize: '128px 128px, 64px 64px, 64px 64px',
        backgroundPosition: '50% 50%',
      }}
    >
      <div
        className="absolute"
        style={{
          left: `${p.layout.xPct}%`,
          top: `${p.layout.yPct}%`,
          width: 0,
          height: 0,
        }}
      >
        {/* Outer goniometer micro-tick ring */}
        <div
          className="absolute rounded-full"
          style={{
            width: gonioD,
            height: gonioD,
            left: -gonioD * 0.5,
            top: -gonioD * 0.5,
            backgroundImage:
              'repeating-conic-gradient(from -0.35deg, color-mix(in srgb, var(--foreground) 22%, transparent) 0deg 0.7deg, transparent 0.7deg 5deg)',
            WebkitMaskImage: gonioMask,
            maskImage: gonioMask,
          }}
        />

        {/* Dashed focal-plane reference circle */}
        <div
          className="absolute rounded-full border border-dashed border-foreground/15"
          style={{
            width: refD,
            height: refD,
            left: -refD * 0.5,
            top: -refD * 0.5,
          }}
        />

        {/* Outer circular machined lens barrel */}
        <div
          className="absolute flex items-center justify-center rounded-full"
          style={{
            width: r * 2,
            height: r * 2,
            left: -r,
            top: -r,
            border: p.isDark ? '1.5px solid rgb(250 250 250)' : '1px solid rgb(0 0 0)',
            backgroundImage: p.isDark
              ? 'radial-gradient(circle at 34% 26%, rgb(40 42 48), rgb(18 19 22) 72%)'
              : 'radial-gradient(circle at 34% 26%, rgb(34 36 40), rgb(10 10 12) 72%)',
          }}
        >
          {/* Stepped inner bezel lip */}
          <div
            className="flex items-center justify-center rounded-full"
            style={{
              width: bezelD,
              height: bezelD,
              border: `1px solid ${p.isDark ? 'rgb(250 250 250 / 0.34)' : 'rgb(255 255 255 / 0.22)'}`,
            }}
          >
            {/* 6-blade iris cavity with tangent seam lines and recessed glass opening */}
            <div
              className="relative flex items-center justify-center overflow-hidden rounded-full"
              style={{
                width: irisD,
                height: irisD,
                border: `1px solid ${p.isDark ? 'rgb(250 250 250 / 0.42)' : 'rgb(255 255 255 / 0.28)'}`,
                backgroundImage:
                  'radial-gradient(circle at 32% 28%, rgb(54 57 65), rgb(28 30 35) 76%)',
              }}
            >
              {FALLBACK_SEAM_ANGLES.map((deg) => (
                <div
                  key={deg}
                  className="pointer-events-none absolute left-1/2 top-1/2 origin-left"
                  style={{
                    width: irisD,
                    height: 1.5,
                    backgroundColor: p.isDark
                      ? 'rgb(212 216 224 / 0.85)'
                      : 'rgb(220 223 228 / 0.88)',
                    transform: `rotate(${deg}deg) translate3d(${(-apApothem / Math.sqrt(3)).toFixed(1)}px, ${(-apApothem).toFixed(1)}px, 0)`,
                  }}
                />
              ))}
              {/* Recessed dark glossy hexagonal optical glass opening */}
              <div
                className="relative flex items-center justify-center"
                style={{
                  width: hexD,
                  height: hexD,
                  clipPath: HEX_CLIP,
                  backgroundImage:
                    'radial-gradient(circle at 36% 30%, rgb(34 40 50), rgb(8 10 14) 52%, rgb(3 4 6) 100%)',
                }}
              >
                <div
                  className="relative flex items-center justify-center rounded-full"
                  style={{
                    width: hexD * 0.46,
                    height: hexD * 0.46,
                    border: '1px solid rgb(210 220 235 / 0.35)',
                    backgroundColor: 'rgb(2 3 5)',
                  }}
                >
                  <div
                    className="absolute rounded-full"
                    style={{
                      width: Math.max(4, hexD * 0.12),
                      height: Math.max(4, hexD * 0.12),
                      top: '18%',
                      left: '20%',
                      backgroundColor: 'rgb(240 245 255 / 0.72)',
                    }}
                  />
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

export function VercelPrismCanvas(p: {
  isDark: boolean;
  containerRef: React.RefObject<HTMLElement | null>;
  prismAnchorRef?: React.RefObject<HTMLElement | null>;
  cyFrac?: number;
  className?: string;
}) {
  const canvasRef = React.useRef<HTMLCanvasElement | null>(null);
  const darkRef = React.useRef(p.isDark);
  const cyFracRef = React.useRef(p.cyFrac);
  const renderOnPropsRef = React.useRef<
    ((nextDark: boolean, nextCyFrac: number | undefined) => void) | null
  >(null);
  const [fallbackLayout, setFallbackLayout] = React.useState<PrismFallbackLayout | null>(null);
  darkRef.current = p.isDark;
  cyFracRef.current = p.cyFrac;

  React.useEffect(() => {
    renderOnPropsRef.current?.(p.isDark, p.cyFrac);
  }, [p.isDark, p.cyFrac]);

  React.useEffect(() => {
    const canvas = canvasRef.current;
    const container = p.containerRef.current;
    if (!canvas || !container) {
      return;
    }

    const syncFallback = () => {
      const rect = container.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return;
      const m = measurePrismAnchor(rect, p.prismAnchorRef?.current);
      const next = computeFallbackLayout(
        rect.width,
        rect.height,
        m.hasAnchor,
        m.x,
        m.yTop,
        m.w,
        m.h,
        cyFracRef.current,
      );
      setFallbackLayout((prev) =>
        prev &&
        prev.xPct === next.xPct &&
        prev.yPct === next.yPct &&
        prev.radiusPx === next.radiusPx
          ? prev
          : next,
      );
    };

    const observeFallback = () => {
      let disposed = false;
      syncFallback();
      renderOnPropsRef.current = (_nextDark, nextCyFrac) => {
        cyFracRef.current = nextCyFrac;
        syncFallback();
      };
      let ro: ResizeObserver | null = null;
      if (typeof ResizeObserver !== 'undefined') {
        ro = new ResizeObserver(syncFallback);
        ro.observe(container);
        if (p.prismAnchorRef?.current) ro.observe(p.prismAnchorRef.current);
      } else {
        window.addEventListener('resize', syncFallback, { passive: true });
      }
      if (typeof document !== 'undefined' && document.fonts?.ready) {
        void document.fonts.ready.then(() => {
          if (!disposed) syncFallback();
        });
      }
      return () => {
        disposed = true;
        renderOnPropsRef.current = null;
        if (ro) {
          ro.disconnect();
        } else {
          window.removeEventListener('resize', syncFallback);
        }
      };
    };

    if (typeof WebGL2RenderingContext === 'undefined') {
      return observeFallback();
    }

    let gl: WebGL2RenderingContext | null = null;
    try {
      gl = canvas.getContext('webgl2', {
        alpha: false,
        antialias: false,
        depth: false,
        stencil: false,
        powerPreference: 'high-performance',
        preserveDrawingBuffer: false,
      });
    } catch {
      gl = null;
    }
    if (!gl) return observeFallback();
    const ctx = gl;
    // Bind useProgram so Biome's useHookAtTopLevel does not mistake it for a React hook.
    const activateProgram = ctx.useProgram.bind(ctx);

    const vs = compileShader(ctx, ctx.VERTEX_SHADER, VERT_SRC);
    const fs = compileShader(ctx, ctx.FRAGMENT_SHADER, SHUTTER_FRAG_SRC);
    if (!vs || !fs) {
      if (vs) ctx.deleteShader(vs);
      if (fs) ctx.deleteShader(fs);
      return observeFallback();
    }

    const program = ctx.createProgram();
    if (!program) {
      ctx.deleteShader(vs);
      ctx.deleteShader(fs);
      return observeFallback();
    }
    ctx.attachShader(program, vs);
    ctx.attachShader(program, fs);
    ctx.linkProgram(program);
    ctx.deleteShader(vs);
    ctx.deleteShader(fs);
    if (!ctx.getProgramParameter(program, ctx.LINK_STATUS)) {
      ctx.deleteProgram(program);
      return observeFallback();
    }

    const vao = ctx.createVertexArray();
    if (!vao) {
      ctx.deleteProgram(program);
      return observeFallback();
    }

    const locCssRes = ctx.getUniformLocation(program, 'u_cssRes');
    const locDpr = ctx.getUniformLocation(program, 'u_dpr');
    const locPointer = ctx.getUniformLocation(program, 'u_pointer');
    const locHover = ctx.getUniformLocation(program, 'u_hover');
    const locDark = ctx.getUniformLocation(program, 'u_dark');
    const locReduced = ctx.getUniformLocation(program, 'u_reduced');
    const locAnchor = ctx.getUniformLocation(program, 'u_anchor');
    const locCyFrac = ctx.getUniformLocation(program, 'u_cyFrac');
    const locAperture = ctx.getUniformLocation(program, 'u_aperture');
    const locShutter = ctx.getUniformLocation(program, 'u_shutter');
    const locPulse = ctx.getUniformLocation(program, 'u_pulse');

    const reduced = prefersReducedMotion();
    const finePointer =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(hover: hover) and (pointer: fine)').matches;
    const restAperture = finePointer ? 0 : 0.52;
    let disposed = false;
    let contextLost = false;
    let inView = true;
    let rafId = 0;
    let cssW = 0;
    let cssH = 0;
    let dpr = 1;
    let anchorX = -1;
    let anchorY = 0.5;
    let anchorW = 0;
    let anchorH = 0;

    // Analytical critically damped spring state in normalized container coords (Y-up).
    let tx = 0.5;
    let ty = 0.5;
    let sx = 0.5;
    let sy = 0.5;
    let vx = 0;
    let vy = 0;
    let targetHover = 0;
    let hover = 0;
    let aperture = reduced ? 0.52 : restAperture;
    let apertureVel = 0;
    let snapAge = -1;
    let snapPeak = 0;
    let darkVal = darkRef.current ? 1 : 0;
    let lastMs = typeof performance !== 'undefined' ? performance.now() : 0;
    let lastApertureLabel = '';

    const renderFrame = (dt: number): boolean => {
      if (disposed || contextLost || cssW < 1 || cssH < 1) return false;

      const targetDark = darkRef.current ? 1 : 0;
      const cyFracYUp = cyFracRef.current !== undefined ? 1 - cyFracRef.current : 0.5;
      let renderAperture = aperture;
      let shutterGlint = 0;
      let pulse = 0;
      let needsMore = false;

      if (reduced) {
        darkVal = targetDark;
        hover = 0;
        aperture = 0.52;
        renderAperture = 0.52;
      } else {
        const clampedDt = Math.min(0.05, Math.max(0, dt));
        const omega = 6.2;
        const expTerm = Math.exp(-omega * clampedDt);
        const dx = sx - tx;
        const dy = sy - ty;
        const cx2 = vx + omega * dx;
        const cy2 = vy + omega * dy;
        sx = tx + (dx + cx2 * clampedDt) * expTerm;
        sy = ty + (dy + cy2 * clampedDt) * expTerm;
        vx = (vx - cx2 * omega * clampedDt) * expTerm;
        vy = (vy - cy2 * omega * clampedDt) * expTerm;
        if (Math.hypot(sx - tx, sy - ty) < 0.0005 && Math.hypot(vx, vy) < 0.0005) {
          sx = tx;
          sy = ty;
          vx = 0;
          vy = 0;
        }

        const hoverAlpha = 1 - Math.exp(-clampedDt * (targetHover > hover ? 7.5 : 3.2));
        hover += (targetHover - hover) * hoverAlpha;
        if (Math.abs(targetHover - hover) < 0.001) hover = targetHover;

        const aspect = cssW / Math.max(cssH, 1);
        const centerX =
          (anchorX >= 0 ? anchorX : 0.5 + 0.038 * smoothstep(1.15, 1.5, aspect)) * cssW;
        const centerY = (anchorX >= 0 ? anchorY : cyFracYUp) * cssH;
        const ptrDist = Math.hypot(tx * cssW - centerX, ty * cssH - centerY);
        const minDim = Math.min(cssW, cssH);
        const openDist = Math.max(minDim * 0.08, 52);
        const closeDist = Math.max(minDim * 0.44, 260);
        const prox =
          1 - Math.min(1, Math.max(0, (ptrDist - openDist) / Math.max(closeDist - openDist, 1)));
        const targetAperture = !finePointer
          ? restAperture
          : targetHover > 0
            ? easeInOutSine(prox)
            : 0;

        // Critically damped aperture blade spring; snaps cleanly to exact target (0.00 or 1.00).
        const apOmega = 8.4;
        const apExp = Math.exp(-apOmega * clampedDt);
        const apDx = aperture - targetAperture;
        const apC = apertureVel + apOmega * apDx;
        aperture = targetAperture + (apDx + apC * clampedDt) * apExp;
        apertureVel = (apertureVel - apC * apOmega * clampedDt) * apExp;
        if (Math.abs(aperture - targetAperture) < 0.0008 && Math.abs(apertureVel) < 0.0008) {
          aperture = targetAperture;
          apertureVel = 0;
        }
        renderAperture = aperture;

        // Crisp mechanical leaf-shutter snap on click/tap (closes to 0.00 if open, opens to 1.00 if closed).
        if (snapAge >= 0) {
          snapAge += clampedDt;
          const closeDur = 0.085;
          const dwellEnd = 0.115;
          const openEnd = 0.38;
          if (snapAge < closeDur) {
            const k = easeInOutSine(snapAge / closeDur);
            renderAperture = aperture + (snapPeak - aperture) * k;
          } else if (snapAge < dwellEnd) {
            renderAperture = snapPeak;
          } else if (snapAge < openEnd) {
            const k = easeInOutSine((snapAge - dwellEnd) / (openEnd - dwellEnd));
            renderAperture = snapPeak + (aperture - snapPeak) * k;
          }
          shutterGlint = Math.exp(-(((snapAge - 0.1) / 0.085) ** 2));
          pulse = Math.min(1, snapAge / 0.52);
          if (snapAge >= 0.52) {
            snapAge = -1;
            pulse = 0;
            shutterGlint = 0;
          }
        }

        darkVal += (targetDark - darkVal) * (1 - Math.exp(-clampedDt * 11));
        if (Math.abs(targetDark - darkVal) < 0.002) darkVal = targetDark;

        needsMore =
          snapAge >= 0 ||
          sx !== tx ||
          sy !== ty ||
          vx !== 0 ||
          vy !== 0 ||
          hover !== targetHover ||
          aperture !== targetAperture ||
          apertureVel !== 0 ||
          darkVal !== targetDark;
      }

      activateProgram(program);
      ctx.bindVertexArray(vao);
      ctx.uniform2f(locCssRes, cssW, cssH);
      ctx.uniform1f(locDpr, dpr);
      ctx.uniform2f(locPointer, sx, sy);
      ctx.uniform1f(locHover, hover);
      ctx.uniform1f(locDark, darkVal);
      ctx.uniform1f(locReduced, reduced ? 1 : 0);
      ctx.uniform4f(locAnchor, anchorX, anchorY, anchorW, anchorH);
      ctx.uniform1f(locCyFrac, cyFracYUp);
      ctx.uniform1f(locAperture, renderAperture);
      ctx.uniform1f(locShutter, shutterGlint);
      ctx.uniform1f(locPulse, pulse);
      ctx.drawArrays(ctx.TRIANGLES, 0, 3);

      const apLabel = renderAperture.toFixed(2);
      if (apLabel !== lastApertureLabel) {
        lastApertureLabel = apLabel;
        canvas.dataset.aperture = apLabel;
      }
      if (canvas.dataset.ready !== 'true') {
        canvas.dataset.ready = 'true';
      }
      return needsMore;
    };

    const tick = (now: number) => {
      rafId = 0;
      if (disposed || contextLost || !inView || document.hidden || reduced) return;
      const dt = lastMs > 0 ? (now - lastMs) * 0.001 : 0.016;
      lastMs = now;
      if (renderFrame(dt)) {
        rafId = window.requestAnimationFrame(tick);
      }
    };

    const schedule = () => {
      if (reduced) {
        renderFrame(0);
        return;
      }
      if (
        !rafId &&
        !disposed &&
        !contextLost &&
        inView &&
        !document.hidden &&
        typeof window.requestAnimationFrame === 'function'
      ) {
        lastMs = typeof performance !== 'undefined' ? performance.now() : 0;
        rafId = window.requestAnimationFrame(tick);
      }
    };

    const resize = () => {
      const rect = container.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return;
      const m = measurePrismAnchor(rect, p.prismAnchorRef?.current);
      anchorX = m.hasAnchor ? m.x : -1;
      anchorY = m.hasAnchor ? 1 - m.yTop : 0.5;
      anchorW = m.hasAnchor ? m.w : 0;
      anchorH = m.hasAnchor ? m.h : 0;
      if (contextLost) {
        syncFallback();
        return;
      }
      dpr = Math.min(window.devicePixelRatio || 1, 2);
      cssW = rect.width;
      cssH = rect.height;
      const viewW = Math.max(1, Math.round(cssW * dpr));
      const viewH = Math.max(1, Math.round(cssH * dpr));
      if (canvas.width !== viewW || canvas.height !== viewH) {
        canvas.width = viewW;
        canvas.height = viewH;
      }
      ctx.viewport(0, 0, viewW, viewH);
      if (renderFrame(0) && !reduced) schedule();
    };

    renderOnPropsRef.current = (nextDark, nextCyFrac) => {
      darkRef.current = nextDark;
      cyFracRef.current = nextCyFrac;
      if (contextLost) {
        syncFallback();
      } else if (reduced) {
        renderFrame(0);
      } else {
        schedule();
      }
    };

    const onPointerMove = (e: PointerEvent) => {
      if (reduced || (e.pointerType !== 'mouse' && e.pointerType !== 'pen')) return;
      const rect = container.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      const nx = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
      const ny = Math.min(1, Math.max(0, 1 - (e.clientY - rect.top) / rect.height));
      if (hover < 0.01) {
        sx = nx;
        sy = ny;
        vx = 0;
        vy = 0;
      }
      tx = nx;
      ty = ny;
      targetHover = 1;
      schedule();
    };

    const onPointerDown = (e: PointerEvent) => {
      if (reduced || e.button !== 0) return;
      const target = e.target;
      if (target instanceof Element && target.closest(INTERACTIVE_SELECTOR)) return;
      snapPeak = aperture <= 0.08 ? 1 : 0;
      snapAge = 0;
      schedule();
    };

    const onPointerLeave = () => {
      targetHover = 0;
      schedule();
    };

    const onVisibility = () => {
      if (document.hidden) {
        if (rafId) {
          window.cancelAnimationFrame(rafId);
          rafId = 0;
        }
      } else {
        schedule();
      }
    };

    const onContextLost = (e: Event) => {
      e.preventDefault();
      contextLost = true;
      if (rafId) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
      canvas.dataset.ready = 'false';
      syncFallback();
    };

    resize();
    if (!reduced) {
      container.addEventListener('pointermove', onPointerMove, { passive: true });
      container.addEventListener('pointerdown', onPointerDown, { passive: true });
      container.addEventListener('pointerleave', onPointerLeave, { passive: true });
      document.addEventListener('visibilitychange', onVisibility);
    }
    canvas.addEventListener('webglcontextlost', onContextLost);

    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(resize);
      ro.observe(container);
      if (p.prismAnchorRef?.current) ro.observe(p.prismAnchorRef.current);
    } else {
      window.addEventListener('resize', resize, { passive: true });
    }
    if (typeof document !== 'undefined' && document.fonts?.ready) {
      void document.fonts.ready.then(() => {
        if (!disposed) resize();
      });
    }

    let io: IntersectionObserver | null = null;
    if (!reduced && typeof IntersectionObserver !== 'undefined') {
      io = new IntersectionObserver(
        (entries) => {
          inView = entries[0]?.isIntersecting ?? true;
          if (inView) {
            schedule();
          } else if (rafId) {
            window.cancelAnimationFrame(rafId);
            rafId = 0;
          }
        },
        { threshold: 0 },
      );
      io.observe(container);
    }

    return () => {
      disposed = true;
      renderOnPropsRef.current = null;
      if (rafId) window.cancelAnimationFrame(rafId);
      if (!reduced) {
        container.removeEventListener('pointermove', onPointerMove);
        container.removeEventListener('pointerdown', onPointerDown);
        container.removeEventListener('pointerleave', onPointerLeave);
        document.removeEventListener('visibilitychange', onVisibility);
      }
      canvas.removeEventListener('webglcontextlost', onContextLost);
      if (ro) {
        ro.disconnect();
      } else {
        window.removeEventListener('resize', resize);
      }
      io?.disconnect();
      if (!contextLost) {
        ctx.deleteVertexArray(vao);
        ctx.deleteProgram(program);
      }
    };
  }, [p.containerRef, p.prismAnchorRef]);

  const resolvedFallbackLayout: PrismFallbackLayout = fallbackLayout ?? {
    ...DEFAULT_FALLBACK_LAYOUT,
    yPct: (p.cyFrac ?? 0.5) * 100,
  };

  return (
    <div
      aria-hidden="true"
      className={cn(
        'pointer-events-none absolute inset-0 overflow-hidden select-none',
        p.className,
      )}
    >
      <PrismFallbackBackdrop isDark={p.isDark} layout={resolvedFallbackLayout} />
      <canvas
        ref={canvasRef}
        aria-hidden="true"
        tabIndex={-1}
        data-ready="false"
        className="pointer-events-none absolute inset-0 z-10 block h-full w-full opacity-0 data-[ready=true]:opacity-100"
      />
    </div>
  );
}

export function PrismMark(p: { className?: string; size?: number }) {
  const size = p.size ?? 16;
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      data-brand-mark="aperture"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="currentColor"
      className={cn('inline-block shrink-0', p.className)}
    >
      <path d={APERTURE_PATH_D} />
    </svg>
  );
}

export function GridCrosshair(p: { className?: string }) {
  return (
    <span
      aria-hidden="true"
      className={cn('pointer-events-none relative inline-block shrink-0 select-none', p.className)}
      style={{ width: 9, height: 9 }}
    >
      <span className="absolute inset-y-0 left-1 w-px bg-current" />
      <span className="absolute inset-x-0 top-1 h-px bg-current" />
    </span>
  );
}

export function HairlineReveal(p: { children: React.ReactNode; className?: string }) {
  const ref = React.useRef<HTMLDivElement | null>(null);
  const [visible, setVisible] = React.useState(
    () =>
      typeof window === 'undefined' ||
      typeof IntersectionObserver === 'undefined' ||
      prefersReducedMotion(),
  );

  React.useEffect(() => {
    if (visible) return;
    const el = ref.current;
    if (!el || typeof IntersectionObserver === 'undefined' || prefersReducedMotion()) {
      setVisible(true);
      return;
    }

    const rect = el.getBoundingClientRect();
    const vh = window.innerHeight || 0;
    if (rect.top <= vh + 48 && rect.bottom >= 0) {
      setVisible(true);
      return;
    }

    const io = new IntersectionObserver(
      (entries) => {
        if (entries[0]?.isIntersecting) {
          setVisible(true);
          io.disconnect();
        }
      },
      { threshold: 0.01, rootMargin: '0px 0px 48px 0px' },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [visible]);

  const style: React.CSSProperties = {
    transitionTimingFunction: 'var(--ease-snappy, cubic-bezier(0.2, 0, 0, 1))',
  };

  return (
    <div
      ref={ref}
      style={style}
      className={cn(
        'transition-transform duration-200 motion-reduce:transform-none motion-reduce:transition-none print:transform-none',
        visible ? 'translate-y-0' : 'translate-y-2 will-change-transform',
        p.className,
      )}
    >
      {p.children}
    </div>
  );
}
