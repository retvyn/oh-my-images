import * as React from 'react';
import { cn } from '@/lib/utils';

type SpecimenTheme = 'light' | 'dark';
type LayoutTier = 'full' | 'medium' | 'compact';

const MONO_FONT = '"Geist Mono", "Geist Mono Fallback", ui-monospace, Menlo, monospace';
const DEFAULT_SPLIT = 0.4;

interface Palette {
  bg: string;
  surfaceSubtle: string;
  ink: string;
  inkSecondary: string;
  inkMuted: string;
  hairline: string;
  hairlineStrong: string;
  track: string;
  barNeutral: string;
  barMid: string;
  accent: string;
  accentSoft: string;
  chipBg: string;
  chipBorder: string;
  // Fine-art monochrome silver-gelatin photograph palette
  skyTop: string;
  skyMid: string;
  skyHorizon: string;
  distantRidgeTop: string;
  distantRidgeBase: string;
  flankLit: string;
  flankShadow: string;
  heroLitTop: string;
  heroLitMid: string;
  heroLitBase: string;
  heroShadowTop: string;
  heroShadowMid: string;
  heroShadowBase: string;
  crestRim: string;
  waterTop: string;
  waterBottom: string;
  waterSheen: string;
}

const LIGHT_PALETTE: Palette = {
  bg: '#ffffff',
  surfaceSubtle: '#f5f6f9',
  ink: '#0c0c12',
  inkSecondary: '#3f3f4e',
  inkMuted: '#5c5c6e',
  hairline: 'rgba(12, 12, 18, 0.1)',
  hairlineStrong: 'rgba(12, 12, 18, 0.2)',
  track: 'rgba(12, 12, 18, 0.07)',
  barNeutral: 'rgba(12, 12, 18, 0.28)',
  barMid: 'rgba(12, 12, 18, 0.5)',
  accent: '#15846e',
  accentSoft: 'rgba(21, 132, 110, 0.12)',
  chipBg: 'rgba(255, 255, 255, 0.96)',
  chipBorder: 'rgba(12, 12, 18, 0.16)',
  skyTop: '#d6dbe6',
  skyMid: '#e6eaf1',
  skyHorizon: '#f2f4f8',
  distantRidgeTop: '#adb5c6',
  distantRidgeBase: '#e4e8f0',
  flankLit: '#c3cad8',
  flankShadow: '#646d82',
  heroLitTop: '#f5f7fb',
  heroLitMid: '#c8d0de',
  heroLitBase: '#9ea7bc',
  heroShadowTop: '#222736',
  heroShadowMid: '#3a4254',
  heroShadowBase: '#727b90',
  crestRim: 'rgba(255, 255, 255, 0.92)',
  waterTop: '#dfe4ee',
  waterBottom: '#c9d0de',
  waterSheen: 'rgba(255, 255, 255, 0.65)',
};

const DARK_PALETTE: Palette = {
  bg: '#0b0b10',
  surfaceSubtle: '#101119',
  ink: '#f3f4f8',
  inkSecondary: '#b8bccb',
  inkMuted: '#898ea3',
  hairline: 'rgba(255, 255, 255, 0.1)',
  hairlineStrong: 'rgba(255, 255, 255, 0.2)',
  track: 'rgba(255, 255, 255, 0.08)',
  barNeutral: 'rgba(243, 244, 248, 0.28)',
  barMid: 'rgba(243, 244, 248, 0.54)',
  accent: '#1ea88c',
  accentSoft: 'rgba(30, 168, 140, 0.16)',
  chipBg: 'rgba(11, 11, 16, 0.94)',
  chipBorder: 'rgba(255, 255, 255, 0.16)',
  skyTop: '#0d1017',
  skyMid: '#181c28',
  skyHorizon: '#2a3040',
  distantRidgeTop: '#3e465b',
  distantRidgeBase: '#202635',
  flankLit: '#687187',
  flankShadow: '#161a25',
  heroLitTop: '#dbe0ec',
  heroLitMid: '#8a93a9',
  heroLitBase: '#3c4356',
  heroShadowTop: '#0d1018',
  heroShadowMid: '#151a26',
  heroShadowBase: '#283041',
  crestRim: 'rgba(242, 245, 252, 0.84)',
  waterTop: '#1d2230',
  waterBottom: '#0d1018',
  waterSheen: 'rgba(220, 226, 240, 0.24)',
};

function snap(v: number): number {
  return Math.round(v) + 0.5;
}

function hash1D(n: number): number {
  const s = Math.sin(n * 127.1 + 311.7) * 43758.5453123;
  return s - Math.floor(s);
}

function smoothNoise1D(x: number): number {
  const i = Math.floor(x);
  const f = x - i;
  const u = f * f * (3 - 2 * f);
  return hash1D(i) * (1 - u) + hash1D(i + 1) * u;
}

function fbm1D(x: number, octaves = 4): number {
  let value = 0;
  let amp = 0.5;
  let freq = 1;
  for (let o = 0; o < octaves; o++) {
    value += amp * (smoothNoise1D(x * freq) * 2 - 1);
    freq *= 2.08;
    amp *= 0.48;
  }
  return value;
}

function drawRoundedRectPath(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const rad = Math.min(r, w * 0.5, h * 0.5);
  ctx.beginPath();
  ctx.moveTo(x + rad, y);
  ctx.lineTo(x + w - rad, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + rad);
  ctx.lineTo(x + w, y + h - rad);
  ctx.quadraticCurveTo(x + w, y + h, x + w - rad, y + h);
  ctx.lineTo(x + rad, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - rad);
  ctx.lineTo(x, y + rad);
  ctx.quadraticCurveTo(x, y, x + rad, y);
  ctx.closePath();
}

const grainCache: { light: HTMLCanvasElement | null; dark: HTMLCanvasElement | null } = {
  light: null,
  dark: null,
};

function getGrainTile(isDark: boolean): HTMLCanvasElement | null {
  if (typeof document === 'undefined') return null;
  const key = isDark ? 'dark' : 'light';
  if (grainCache[key]) return grainCache[key];

  const tile = document.createElement('canvas');
  tile.width = 128;
  tile.height = 128;
  const gctx = tile.getContext('2d');
  if (!gctx) return null;

  const img = gctx.createImageData(128, 128);
  const data = img.data;
  let seed = isDark ? 918273 : 482719;
  for (let i = 0; i < data.length; i += 4) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    const v = (seed >>> 24) & 255;
    data[i] = v;
    data[i + 1] = v;
    data[i + 2] = v;
    data[i + 3] = 255;
  }
  gctx.putImageData(img, 0, 0);
  grainCache[key] = tile;
  return tile;
}

interface PeakGeometry {
  profile: Array<readonly [number, number]>;
  arete: Array<readonly [number, number]>;
  peakIdx: number;
  peakX: number;
  peakY: number;
}

function buildPeakGeometry(
  x: number,
  w: number,
  horizonY: number,
  centerFrac: number,
  heightPx: number,
  leftSpread: number,
  rightSpread: number,
  areteDrift: number,
  seedOffset: number,
): PeakGeometry {
  const steps = Math.max(88, Math.round(w / 2.2));
  const peakX = x + w * centerFrac;
  const peakY = horizonY - heightPx;
  const profile: Array<readonly [number, number]> = [];
  let peakIdx = 0;
  let bestDist = Number.POSITIVE_INFINITY;

  for (let i = 0; i <= steps; i++) {
    const t = i / steps;
    const px = x + t * w;
    const dx = t - centerFrac;
    const spread = dx < 0 ? leftSpread : rightSpread;
    const u = Math.abs(dx) / spread;
    // Concave alpine horn silhouette with gentle natural shoulders
    const core = Math.exp(-(u ** 1.38) * 1.68);
    const shoulder =
      dx < 0
        ? 0.24 * Math.exp(-(((t - (centerFrac - leftSpread * 0.64)) / (leftSpread * 0.44)) ** 2))
        : 0.21 * Math.exp(-(((t - (centerFrac + rightSpread * 0.66)) / (rightSpread * 0.44)) ** 2));
    const envelope = Math.min(1, core + shoulder * (1 - core * 0.55));
    const microCrag = fbm1D(t * 13 + seedOffset, 4) * heightPx * 0.068 * envelope ** 0.76;
    const py = horizonY - Math.max(0, envelope * heightPx + microCrag);
    profile.push([px, py]);
    if (Math.abs(px - peakX) < bestDist) {
      bestDist = Math.abs(px - peakX);
      peakIdx = i;
    }
  }

  const summit = profile[peakIdx] ?? [peakX, peakY];
  const areteSteps = 28;
  const arete: Array<readonly [number, number]> = [];
  for (let i = 0; i <= areteSteps; i++) {
    const f = i / areteSteps;
    const curve = f ** 1.24 * areteDrift * w;
    const jag = fbm1D(f * 5.2 + seedOffset * 1.9, 3) * w * 0.011 * Math.sin(f * Math.PI);
    const ax = summit[0] + curve + jag;
    const ay = summit[1] + (horizonY - summit[1]) * f;
    arete.push([ax, ay]);
  }

  return { profile, arete, peakIdx, peakX: summit[0], peakY: summit[1] };
}

function paintSculptedPeak(
  ctx: CanvasRenderingContext2D,
  geom: PeakGeometry,
  x: number,
  w: number,
  horizonY: number,
  litGrad: CanvasGradient,
  shadowGrad: CanvasGradient,
  p: Palette,
  isDark: boolean,
  isHero: boolean,
) {
  const { profile, arete, peakIdx } = geom;

  // 1. Full peak base in shadow tone (prevents sub-pixel anti-aliasing seam along arête)
  ctx.beginPath();
  ctx.moveTo(x, horizonY);
  for (const pt of profile) {
    ctx.lineTo(pt[0], pt[1]);
  }
  ctx.lineTo(x + w, horizonY);
  ctx.closePath();
  ctx.fillStyle = shadowGrad;
  ctx.fill();

  // 2. Sunlit western flank bounded cleanly by the descending sinuous arête
  ctx.beginPath();
  ctx.moveTo(x, horizonY);
  for (let i = 0; i <= peakIdx; i++) {
    const pt = profile[i];
    if (pt) ctx.lineTo(pt[0], pt[1]);
  }
  for (let i = 1; i < arete.length; i++) {
    const pt = arete[i];
    if (pt) ctx.lineTo(pt[0], pt[1]);
  }
  ctx.closePath();
  ctx.fillStyle = litGrad;
  ctx.fill();

  if (!isHero) return;

  // 3. Soft photographic tonal modeling clipped cleanly to each slope (no sharp polygon shards)
  ctx.save();
  ctx.beginPath();
  ctx.moveTo(x, horizonY);
  for (let i = 0; i <= peakIdx; i++) {
    const pt = profile[i];
    if (pt) ctx.lineTo(pt[0], pt[1]);
  }
  for (let i = 1; i < arete.length; i++) {
    const pt = arete[i];
    if (pt) ctx.lineTo(pt[0], pt[1]);
  }
  ctx.closePath();
  ctx.clip();

  // Gentle western atmospheric roll-off from bright summit arête toward lower flank
  const flankRoll = ctx.createLinearGradient(
    geom.peakX - w * 0.26,
    horizonY,
    geom.peakX + w * 0.02,
    geom.peakY + (horizonY - geom.peakY) * 0.25,
  );
  flankRoll.addColorStop(0, isDark ? 'rgba(11, 14, 22, 0.42)' : 'rgba(66, 75, 96, 0.16)');
  flankRoll.addColorStop(0.58, 'rgba(0, 0, 0, 0)');
  flankRoll.addColorStop(1, isDark ? 'rgba(242, 246, 255, 0.14)' : 'rgba(255, 255, 255, 0.26)');
  ctx.fillStyle = flankRoll;
  ctx.fillRect(x, geom.peakY - 2, w, horizonY - geom.peakY + 4);
  ctx.restore();

  // Soft diffused sky-bounce shading on the eastern shadow face
  ctx.save();
  ctx.beginPath();
  ctx.moveTo(geom.peakX, geom.peakY);
  for (let i = peakIdx; i < profile.length; i++) {
    const pt = profile[i];
    if (pt) ctx.lineTo(pt[0], pt[1]);
  }
  ctx.lineTo(x + w, horizonY);
  for (let i = arete.length - 1; i >= 0; i--) {
    const pt = arete[i];
    if (pt) ctx.lineTo(pt[0], pt[1]);
  }
  ctx.closePath();
  ctx.clip();

  const shadowBounce = ctx.createLinearGradient(
    geom.peakX,
    geom.peakY,
    geom.peakX + w * 0.28,
    horizonY,
  );
  shadowBounce.addColorStop(0, isDark ? 'rgba(0, 0, 0, 0.28)' : 'rgba(12, 16, 26, 0.18)');
  shadowBounce.addColorStop(0.55, 'rgba(0, 0, 0, 0)');
  shadowBounce.addColorStop(1, isDark ? 'rgba(175, 186, 210, 0.12)' : 'rgba(232, 237, 246, 0.28)');
  ctx.fillStyle = shadowBounce;
  ctx.fillRect(x, geom.peakY - 2, w, horizonY - geom.peakY + 4);
  ctx.restore();

  // Razor-thin sunlit snow rim along upper western crest toward summit
  ctx.save();
  ctx.beginPath();
  const rimStart = Math.max(0, peakIdx - Math.floor(profile.length * 0.22));
  for (let i = rimStart; i <= peakIdx; i++) {
    const pt = profile[i];
    if (!pt) continue;
    if (i === rimStart) ctx.moveTo(pt[0], pt[1] + 0.5);
    else ctx.lineTo(pt[0], pt[1] + 0.5);
  }
  ctx.strokeStyle = p.crestRim;
  ctx.lineWidth = 1.2;
  ctx.stroke();
  ctx.restore();
}

function drawAlpinePhotographBase(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  p: Palette,
  isDark: boolean,
) {
  const horizonY = y + h * 0.66;

  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.clip();

  // 1. Photographic silver-gelatin sky
  const skyGrad = ctx.createLinearGradient(0, y, 0, horizonY);
  skyGrad.addColorStop(0, p.skyTop);
  skyGrad.addColorStop(0.6, p.skyMid);
  skyGrad.addColorStop(1, p.skyHorizon);
  ctx.fillStyle = skyGrad;
  ctx.fillRect(x, y, w, horizonY - y + 1);

  // Subtle high-altitude diffused luminance behind the western slope (pure monochrome)
  const scatter = ctx.createRadialGradient(
    x + w * 0.26,
    y + h * 0.36,
    0,
    x + w * 0.26,
    y + h * 0.36,
    w * 0.62,
  );
  scatter.addColorStop(0, isDark ? 'rgba(220, 226, 240, 0.1)' : 'rgba(255, 255, 255, 0.5)');
  scatter.addColorStop(1, 'rgba(0, 0, 0, 0)');
  ctx.fillStyle = scatter;
  ctx.fillRect(x, y, w, horizonY - y);

  // 2. Distant horizon alpine massif (soft atmospheric perspective)
  const distSteps = Math.max(60, Math.round(w / 3));
  ctx.beginPath();
  ctx.moveTo(x, horizonY);
  for (let i = 0; i <= distSteps; i++) {
    const t = i / distSteps;
    const ridgeH =
      h *
      (0.12 +
        0.12 * Math.exp(-(((t - 0.15) / 0.2) ** 2)) +
        0.16 * Math.exp(-(((t - 0.74) / 0.25) ** 2)) +
        0.035 * fbm1D(t * 9 + 1.4, 3));
    ctx.lineTo(x + t * w, horizonY - Math.max(h * 0.04, ridgeH));
  }
  ctx.lineTo(x + w, horizonY);
  ctx.closePath();
  const distGrad = ctx.createLinearGradient(0, horizonY - h * 0.32, 0, horizonY);
  distGrad.addColorStop(0, p.distantRidgeTop);
  distGrad.addColorStop(1, p.distantRidgeBase);
  ctx.fillStyle = distGrad;
  ctx.fill();

  // 3. Secondary flanking peak (right third)
  const flankGeom = buildPeakGeometry(x, w, horizonY, 0.79, h * 0.31, 0.24, 0.26, 0.045, 7.3);
  const flankLitGrad = ctx.createLinearGradient(0, flankGeom.peakY, 0, horizonY);
  flankLitGrad.addColorStop(0, p.flankLit);
  flankLitGrad.addColorStop(1, p.distantRidgeBase);
  const flankShadowGrad = ctx.createLinearGradient(0, flankGeom.peakY, 0, horizonY);
  flankShadowGrad.addColorStop(0, p.flankShadow);
  flankShadowGrad.addColorStop(1, p.distantRidgeBase);
  paintSculptedPeak(
    ctx,
    flankGeom,
    x,
    w,
    horizonY,
    flankLitGrad,
    flankShadowGrad,
    p,
    isDark,
    false,
  );

  // 4. Hero sculpted alpine massif (apex at 0.48 so default 0.40 split frames cleanly)
  const heroGeom = buildPeakGeometry(x, w, horizonY, 0.48, h * 0.49, 0.35, 0.31, 0.08, 2.7);
  const heroLitGrad = ctx.createLinearGradient(
    heroGeom.peakX - w * 0.14,
    heroGeom.peakY,
    heroGeom.peakX + w * 0.04,
    horizonY,
  );
  heroLitGrad.addColorStop(0, p.heroLitTop);
  heroLitGrad.addColorStop(0.54, p.heroLitMid);
  heroLitGrad.addColorStop(1, p.heroLitBase);

  const heroShadowGrad = ctx.createLinearGradient(
    heroGeom.peakX,
    heroGeom.peakY,
    heroGeom.peakX + w * 0.18,
    horizonY,
  );
  heroShadowGrad.addColorStop(0, p.heroShadowTop);
  heroShadowGrad.addColorStop(0.56, p.heroShadowMid);
  heroShadowGrad.addColorStop(1, p.heroShadowBase);
  paintSculptedPeak(ctx, heroGeom, x, w, horizonY, heroLitGrad, heroShadowGrad, p, isDark, true);

  // 5. Long-exposure alpine tarn + attenuated mirrored peak reflection
  const lakeH = y + h - horizonY;
  const waterGrad = ctx.createLinearGradient(0, horizonY, 0, y + h);
  waterGrad.addColorStop(0, p.waterTop);
  waterGrad.addColorStop(1, p.waterBottom);
  ctx.fillStyle = waterGrad;
  ctx.fillRect(x, horizonY, w, lakeH);

  ctx.save();
  ctx.beginPath();
  ctx.rect(x, horizonY, w, lakeH);
  ctx.clip();
  ctx.translate(0, horizonY);
  ctx.scale(1, -0.5);
  ctx.translate(0, -horizonY);
  ctx.globalAlpha = isDark ? 0.28 : 0.22;
  paintSculptedPeak(
    ctx,
    flankGeom,
    x,
    w,
    horizonY,
    flankLitGrad,
    flankShadowGrad,
    p,
    isDark,
    false,
  );
  paintSculptedPeak(ctx, heroGeom, x, w, horizonY, heroLitGrad, heroShadowGrad, p, isDark, false);
  ctx.restore();

  // Progressive depth veil attenuating reflection cleanly toward the bottom edge
  const lakeVeil = ctx.createLinearGradient(0, horizonY, 0, y + h);
  lakeVeil.addColorStop(0, 'rgba(0, 0, 0, 0)');
  lakeVeil.addColorStop(0.65, isDark ? 'rgba(13, 16, 24, 0.36)' : 'rgba(205, 212, 226, 0.24)');
  lakeVeil.addColorStop(1, isDark ? 'rgba(8, 10, 16, 0.68)' : 'rgba(182, 190, 206, 0.42)');
  ctx.fillStyle = lakeVeil;
  ctx.fillRect(x, horizonY, w, lakeH);

  // 6. Feathered valley mist blending mountain base into upper water without a hard edge
  const mistTop = horizonY - h * 0.2;
  const mistBot = horizonY + lakeH * 0.34;
  const mistGrad = ctx.createLinearGradient(0, mistTop, 0, mistBot);
  const mistRgb = isDark ? '34, 40, 54' : '240, 243, 248';
  mistGrad.addColorStop(0, `rgba(${mistRgb}, 0)`);
  mistGrad.addColorStop(0.42, `rgba(${mistRgb}, ${isDark ? 0.36 : 0.46})`);
  mistGrad.addColorStop(0.62, `rgba(${mistRgb}, ${isDark ? 0.56 : 0.72})`);
  mistGrad.addColorStop(0.8, `rgba(${mistRgb}, ${isDark ? 0.24 : 0.32})`);
  mistGrad.addColorStop(1, `rgba(${mistRgb}, 0)`);
  ctx.fillStyle = mistGrad;
  ctx.fillRect(x, mistTop, w, mistBot - mistTop);

  // Subtle monochrome horizon shoreline hairline
  ctx.strokeStyle = isDark ? 'rgba(235, 240, 250, 0.14)' : 'rgba(12, 12, 18, 0.11)';
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, snap(horizonY));
  ctx.lineTo(x + w, snap(horizonY));
  ctx.stroke();

  // Delicate horizontal long-exposure water-sheen lines
  const ripples: ReadonlyArray<readonly [number, number, number, number]> = [
    [0.12, 0.26, 0.64, 0.3],
    [0.24, 0.14, 0.46, 0.2],
    [0.3, 0.56, 0.84, 0.22],
    [0.45, 0.22, 0.68, 0.18],
    [0.62, 0.12, 0.44, 0.14],
    [0.74, 0.48, 0.8, 0.12],
    [0.86, 0.28, 0.64, 0.1],
  ];
  ctx.lineWidth = 1;
  for (const [ry, x0, x1, alpha] of ripples) {
    const wy = snap(horizonY + lakeH * ry);
    ctx.strokeStyle = p.waterSheen;
    ctx.globalAlpha = alpha;
    ctx.beginPath();
    ctx.moveTo(x + w * x0, wy);
    ctx.lineTo(x + w * x1, wy);
    ctx.stroke();
  }
  ctx.globalAlpha = 1;

  // 7. Authentic silver-halide photographic paper grain
  const grainTile = getGrainTile(isDark);
  if (grainTile) {
    const pattern = ctx.createPattern(grainTile, 'repeat');
    if (pattern) {
      ctx.save();
      ctx.globalAlpha = isDark ? 0.04 : 0.034;
      ctx.fillStyle = pattern;
      ctx.fillRect(x, y, w, h);
      ctx.restore();
    }
  }

  ctx.restore();
}

interface ChipSpec {
  label: string;
  withDot: boolean;
  bx: number;
  by: number;
  bw: number;
  bh: number;
  padX: number;
}

interface PhotoBounds {
  x: number;
  y: number;
  w: number;
  h: number;
}

function computePhotoChips(
  ctx: CanvasRenderingContext2D,
  photo: PhotoBounds,
  tier: LayoutTier,
): { font: string; left: ChipSpec; right: ChipSpec } {
  const isCompact = tier === 'compact';
  const font = isCompact
    ? `500 9px ${MONO_FONT}`
    : tier === 'medium'
      ? `500 9.5px ${MONO_FONT}`
      : `500 10px ${MONO_FONT}`;
  const padX = isCompact ? 6 : tier === 'medium' ? 7 : 8;
  const bh = isCompact ? 17 : tier === 'medium' ? 18 : 20;
  const inset = isCompact ? 7 : tier === 'medium' ? 8 : 10;

  ctx.font = font;
  const fullLeftLabel = 'PNG · 4.2 MB';
  const fullRightLabel = 'AVIF · 180 KB';
  const shortLeftLabel = 'PNG';
  const shortRightLabel = 'AVIF';

  const fullLeftW = Math.ceil(ctx.measureText(fullLeftLabel).width + padX * 2);
  const fullRightW = Math.ceil(ctx.measureText(fullRightLabel).width + 9 + padX * 2);
  const useFullLabels = !isCompact && fullLeftW + fullRightW + inset * 2 + 18 <= photo.w;

  const leftLabel = useFullLabels ? fullLeftLabel : shortLeftLabel;
  const rightLabel = useFullLabels ? fullRightLabel : shortRightLabel;
  const leftW = Math.ceil(ctx.measureText(leftLabel).width + padX * 2);
  const rightW = Math.ceil(ctx.measureText(rightLabel).width + 9 + padX * 2);

  return {
    font,
    left: {
      label: leftLabel,
      withDot: false,
      bx: photo.x + inset,
      by: photo.y + inset,
      bw: leftW,
      bh,
      padX,
    },
    right: {
      label: rightLabel,
      withDot: true,
      bx: photo.x + photo.w - inset - rightW,
      by: photo.y + inset,
      bw: rightW,
      bh,
      padX,
    },
  };
}

function drawPhotoSplitOverlay(
  ctx: CanvasRenderingContext2D,
  photo: PhotoBounds,
  p: Palette,
  isDark: boolean,
  splitRatio: number,
  tier: LayoutTier,
) {
  const { x, y, w, h } = photo;
  const splitX = x + w * splitRatio;
  const chips = computePhotoChips(ctx, photo, tier);

  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.clip();

  // 1. Subtle raw uncompressed pixel-grid overlay on the left PNG side
  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, Math.max(0, splitX - x), h);
  ctx.clip();
  ctx.strokeStyle = isDark ? 'rgba(255, 255, 255, 0.032)' : 'rgba(12, 12, 18, 0.032)';
  ctx.lineWidth = 1;
  const gridStep = tier === 'compact' ? 10 : 12;
  ctx.beginPath();
  for (let gx = x + gridStep; gx < splitX; gx += gridStep) {
    ctx.moveTo(snap(gx), y);
    ctx.lineTo(snap(gx), y + h);
  }
  for (let gy = y + gridStep; gy < y + h; gy += gridStep) {
    ctx.moveTo(x, snap(gy));
    ctx.lineTo(splitX, snap(gy));
  }
  ctx.stroke();
  ctx.restore();

  // 2. Vertical comparison divider hairline cleanly masked around corner chips (never bisects text)
  const halo = 2;
  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.rect(
    chips.left.bx - halo,
    chips.left.by - halo,
    chips.left.bw + halo * 2,
    chips.left.bh + halo * 2,
  );
  ctx.rect(
    chips.right.bx - halo,
    chips.right.by - halo,
    chips.right.bw + halo * 2,
    chips.right.bh + halo * 2,
  );
  ctx.clip('evenodd');

  ctx.strokeStyle = isDark ? 'rgba(255, 255, 255, 0.62)' : 'rgba(12, 12, 18, 0.56)';
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(snap(splitX), y);
  ctx.lineTo(snap(splitX), y + h);
  ctx.stroke();
  ctx.restore();

  // 3. Sculptural precision split handle pill with delicate 1px contrast stroke
  const handleW = 3;
  const handleH = tier === 'compact' ? 14 : 18;
  const handleX = Math.round(splitX - handleW * 0.5);
  const handleY = Math.round(y + h * 0.5 - handleH * 0.5);
  drawRoundedRectPath(ctx, handleX, handleY, handleW, handleH, 1.5);
  ctx.fillStyle = isDark ? '#f3f4f8' : '#0c0c12';
  ctx.fill();
  ctx.strokeStyle = isDark ? 'rgba(11, 11, 16, 0.6)' : 'rgba(255, 255, 255, 0.8)';
  ctx.lineWidth = 0.75;
  ctx.stroke();

  // 4. High-contrast PNG / AVIF corner micro-tags
  const drawChip = (chip: ChipSpec) => {
    drawRoundedRectPath(ctx, chip.bx, chip.by, chip.bw, chip.bh, 4);
    ctx.fillStyle = p.chipBg;
    ctx.fill();
    ctx.strokeStyle = p.chipBorder;
    ctx.lineWidth = 1;
    ctx.stroke();

    let tx = chip.bx + chip.padX;
    if (chip.withDot) {
      ctx.fillStyle = p.accent;
      ctx.beginPath();
      ctx.arc(tx + 2.5, chip.by + chip.bh * 0.5, 2.5, 0, Math.PI * 2);
      ctx.fill();
      tx += 9;
    }
    ctx.font = chips.font;
    ctx.fillStyle = p.ink;
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    ctx.fillText(chip.label, tx, chip.by + chip.bh * 0.5 + 0.5);
  };

  drawChip(chips.left);
  drawChip(chips.right);

  ctx.restore();

  // 5. Crisp 1px architectural print frame border
  ctx.strokeStyle = p.hairlineStrong;
  ctx.lineWidth = 1;
  ctx.strokeRect(snap(x), snap(y), Math.max(1, Math.round(w) - 1), Math.max(1, Math.round(h) - 1));
}

function drawTelemetryPanel(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  padX: number,
  p: Palette,
  tier: LayoutTier,
) {
  const innerX = x + padX;
  const innerW = Math.max(40, w - padX * 2);

  if (tier === 'compact') {
    // Two calm bands for narrow mobile & compact studio previews
    const splitY = y + Math.round(h * 0.62);
    const band1H = splitY - y;

    // Band 1: Transcode compression bars (strictly bounded inside [y, splitY])
    ctx.save();
    ctx.beginPath();
    ctx.rect(x, y, w, band1H);
    ctx.clip();

    const headerTop = band1H >= 88 ? 9 : 7;
    const headerFont = innerW < 102 ? `600 8px ${MONO_FONT}` : `600 8.5px ${MONO_FONT}`;
    ctx.font = headerFont;
    ctx.fillStyle = p.inkMuted;
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    ctx.fillText('TRANSCODE', innerX, y + headerTop);

    ctx.fillStyle = p.accent;
    ctx.textAlign = 'right';
    ctx.fillText('-95.7%', innerX + innerW, y + headerTop);

    const rows = [
      { label: 'PNG', size: '4.2M', frac: 1, color: p.barNeutral, bold: false },
      { label: 'WebP', size: '290K', frac: 0.16, color: p.barMid, bold: false },
      { label: 'AVIF', size: '180K', frac: 0.09, color: p.accent, bold: true },
    ] as const;

    const rowStartY = y + headerTop + (band1H >= 88 ? 15 : 13);
    const availH = Math.max(36, splitY - rowStartY - 4);
    const rowStep = availH / 3;
    const rowFontPx = rowStep >= 20 ? 9.5 : 8.5;
    const barOffset = rowStep >= 20 ? 12 : Math.max(9.5, rowStep - 6);
    const barH = rowStep >= 20 ? 3 : 2.5;

    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (!row) continue;
      const ry = rowStartY + i * rowStep;
      ctx.font = `${row.bold ? 600 : 400} ${rowFontPx}px ${MONO_FONT}`;
      ctx.fillStyle = row.bold ? p.ink : p.inkSecondary;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'top';
      ctx.fillText(row.label, innerX, ry);
      ctx.textAlign = 'right';
      ctx.fillStyle = row.bold ? p.ink : p.inkMuted;
      ctx.fillText(row.size, innerX + innerW, ry);

      const barY = ry + barOffset;
      drawRoundedRectPath(ctx, innerX, barY, innerW, barH, barH * 0.5);
      ctx.fillStyle = p.track;
      ctx.fill();
      drawRoundedRectPath(ctx, innerX, barY, Math.max(8, innerW * row.frac), barH, barH * 0.5);
      ctx.fillStyle = row.color;
      ctx.fill();
    }
    ctx.restore();

    // Horizontal hairline separator
    ctx.strokeStyle = p.hairline;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(x, snap(splitY));
    ctx.lineTo(x + w, snap(splitY));
    ctx.stroke();

    // Band 2: Direct link & dedup status (width-aware & vertically centered)
    const b2H = y + h - splitY;
    ctx.save();
    ctx.beginPath();
    ctx.rect(x, splitY, w, b2H);
    ctx.clip();

    const metaFont = `400 8.5px ${MONO_FONT}`;
    ctx.font = metaFont;
    let metaText = '';
    if (b2H >= 52) {
      if (ctx.measureText('image/avif · immutable').width <= innerW) {
        metaText = 'image/avif · immutable';
      } else if (ctx.measureText('image/avif').width <= innerW) {
        metaText = 'image/avif';
      }
    }

    const contentH = metaText ? 40 : 28;
    const b2Y = splitY + Math.max(7, Math.round((b2H - contentH) * 0.5));

    ctx.fillStyle = p.accent;
    ctx.beginPath();
    ctx.arc(innerX + 2.5, b2Y + 4.5, 2.25, 0, Math.PI * 2);
    ctx.fill();

    const statusFont = `600 ${innerW < 104 ? 8 : 8.5}px ${MONO_FONT}`;
    ctx.font = statusFont;
    ctx.fillStyle = p.accent;
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    ctx.fillText('200 OK', innerX + 9, b2Y);

    const okWidth = 9 + ctx.measureText('200 OK').width;
    const dedupFull = '1× DEDUP';
    const dedupShort = '1×';
    ctx.fillStyle = p.inkMuted;
    ctx.textAlign = 'right';
    if (okWidth + ctx.measureText(dedupFull).width + 8 <= innerW) {
      ctx.fillText(dedupFull, innerX + innerW, b2Y);
    } else if (okWidth + ctx.measureText(dedupShort).width + 6 <= innerW) {
      ctx.fillText(dedupShort, innerX + innerW, b2Y);
    }

    ctx.font = `600 ${innerW < 104 ? 10 : 10.5}px ${MONO_FONT}`;
    ctx.fillStyle = p.ink;
    ctx.textAlign = 'left';
    ctx.fillText('/i/9f2c.avif', innerX, b2Y + 15);

    if (metaText) {
      ctx.font = metaFont;
      ctx.fillStyle = p.inkMuted;
      ctx.fillText(metaText, innerX, b2Y + 30);
    }
    ctx.restore();
    return;
  }

  // Standard ('full') & Laptop/Studio ('medium') 3-band Swiss editorial telemetry column
  const isMedium = tier === 'medium';
  const band1H = Math.round(h * (isMedium ? 0.44 : 0.43));
  const band2H = Math.round(h * (isMedium ? 0.3 : 0.31));
  const div1Y = y + band1H;
  const div2Y = y + band1H + band2H;

  // --- Band 1: Automatic Multi-Format Transcode ---
  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, band1H);
  ctx.clip();

  const b1PadTop = isMedium ? Math.max(8, Math.round(band1H * 0.09)) : 14;
  const b1Top = y + b1PadTop;
  const headFontPx = isMedium ? 9.5 : 10;
  ctx.font = `600 ${headFontPx}px ${MONO_FONT}`;
  ctx.fillStyle = p.inkMuted;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'top';
  ctx.fillText('TRANSCODE', innerX, b1Top);

  ctx.fillStyle = p.accent;
  ctx.textAlign = 'right';
  ctx.fillText('-95.7%', innerX + innerW, b1Top);

  const formats = [
    { name: 'PNG', size: '4.2 MB', frac: 1, bar: p.barNeutral, active: false },
    { name: 'WebP', size: '290 KB', frac: 0.15, bar: p.barMid, active: false },
    { name: 'AVIF', size: '180 KB', frac: 0.085, bar: p.accent, active: true },
  ] as const;

  const listTop = b1Top + (isMedium ? 16 : 20);
  const b1BottomPad = isMedium ? 6 : 8;
  const listAvail = Math.max(48, div1Y - listTop - b1BottomPad);
  const rowStep = listAvail / 3;
  const rowFontPx = isMedium ? 10 : 11;
  const barH = isMedium ? 3.5 : 4;
  const barOffset = Math.min(isMedium ? 13.5 : 15.5, Math.max(11, rowStep - barH - 4));

  for (let i = 0; i < formats.length; i++) {
    const f = formats[i];
    if (!f) continue;
    const ry = listTop + i * rowStep;

    ctx.font = `${f.active ? 600 : 400} ${rowFontPx}px ${MONO_FONT}`;
    ctx.fillStyle = f.active ? p.ink : p.inkSecondary;
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    ctx.fillText(f.name, innerX, ry);

    ctx.fillStyle = f.active ? p.ink : p.inkMuted;
    ctx.textAlign = 'right';
    ctx.fillText(f.size, innerX + innerW, ry);

    const barY = ry + barOffset;
    drawRoundedRectPath(ctx, innerX, barY, innerW, barH, barH * 0.5);
    ctx.fillStyle = p.track;
    ctx.fill();

    drawRoundedRectPath(ctx, innerX, barY, Math.max(10, innerW * f.frac), barH, barH * 0.5);
    ctx.fillStyle = f.bar;
    ctx.fill();
  }
  ctx.restore();

  // Hairline 1
  ctx.strokeStyle = p.hairline;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, snap(div1Y));
  ctx.lineTo(x + w, snap(div1Y));
  ctx.stroke();

  // --- Band 2: Content-Addressable SHA-256 Deduplication ---
  ctx.save();
  ctx.beginPath();
  ctx.rect(x, div1Y, w, band2H);
  ctx.clip();

  const b2PadTop = isMedium ? Math.max(7, Math.round(band2H * 0.11)) : 12;
  const b2Top = div1Y + b2PadTop;
  ctx.font = `600 ${headFontPx}px ${MONO_FONT}`;
  ctx.fillStyle = p.inkMuted;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'top';
  ctx.fillText('DEDUP', innerX, b2Top);

  ctx.fillStyle = p.accent;
  ctx.textAlign = 'right';
  ctx.fillText('2× → 1×', innerX + innerW, b2Top);

  // Clean Swiss orthogonal merge diagram strictly fitted to Band 2 bounds
  const diagTop = b2Top + (isMedium ? 14 : 18);
  const diagBottomPad = isMedium ? 6 : 10;
  const diagH = Math.max(30, div2Y - diagTop - diagBottomPad);
  const nodeGap = diagH >= 42 ? 6 : 4;
  const nodeH = Math.min(isMedium ? 18 : 20, Math.max(13, Math.floor((diagH - nodeGap) / 2)));

  const nodeFontPx = isMedium ? 8.5 : 9.5;
  const leftLabel = '9f2c..d314';
  const rightLabel = '1× · 180 KB';
  ctx.font = `600 ${nodeFontPx}px ${MONO_FONT}`;
  const minLeftW = Math.ceil(ctx.measureText(leftLabel).width + 10);
  const minRightW = Math.ceil(ctx.measureText(rightLabel).width + 10);
  const maxBusW = Math.max(14, innerW - minLeftW - minRightW);
  const leftW = Math.min(
    88,
    Math.max(minLeftW, Math.floor((innerW - Math.min(28, maxBusW)) * 0.48)),
  );
  const rightW = Math.min(
    98,
    Math.max(minRightW, innerW - leftW - Math.min(28, Math.max(12, maxBusW))),
  );
  const leftX = innerX;
  const rightX = innerX + innerW - rightW;
  const totalDiagH = nodeH * 2 + nodeGap;
  const topNodeY = diagTop + Math.max(0, Math.floor((diagH - totalDiagH) * 0.5));
  const botNodeY = topNodeY + nodeH + nodeGap;
  const midY = topNodeY + nodeH + nodeGap * 0.5;
  const rightNodeY = Math.round(midY - nodeH * 0.5);

  const drawHashNode = (
    nx: number,
    ny: number,
    nw: number,
    nh: number,
    label: string,
    highlighted: boolean,
  ) => {
    drawRoundedRectPath(ctx, nx, ny, nw, nh, 4);
    ctx.fillStyle = highlighted ? p.accentSoft : p.surfaceSubtle;
    ctx.fill();
    ctx.strokeStyle = highlighted ? p.accent : p.hairlineStrong;
    ctx.lineWidth = 1;
    ctx.stroke();

    ctx.font = `${highlighted ? 600 : 400} ${nodeFontPx}px ${MONO_FONT}`;
    ctx.fillStyle = highlighted ? p.ink : p.inkSecondary;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(label, nx + nw * 0.5, ny + nh * 0.5 + 0.5);
  };

  drawHashNode(leftX, topNodeY, leftW, nodeH, leftLabel, false);
  drawHashNode(leftX, botNodeY, leftW, nodeH, leftLabel, false);
  drawHashNode(rightX, rightNodeY, rightW, nodeH, rightLabel, true);

  // Crisp 1px orthogonal routing bus from left pair to right single blob
  const busStart = leftX + leftW;
  const busEnd = rightX;
  if (busEnd - busStart >= 8) {
    const busMid = Math.round((busStart + busEnd) * 0.5);
    const y1 = snap(topNodeY + nodeH * 0.5);
    const y2 = snap(botNodeY + nodeH * 0.5);
    const ym = snap(midY);

    ctx.strokeStyle = p.hairlineStrong;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(busStart, y1);
    ctx.lineTo(snap(busMid), y1);
    ctx.lineTo(snap(busMid), y2);
    ctx.lineTo(busStart, y2);
    ctx.stroke();

    ctx.strokeStyle = p.accent;
    ctx.beginPath();
    ctx.moveTo(snap(busMid), ym);
    ctx.lineTo(busEnd, ym);
    ctx.stroke();

    ctx.fillStyle = p.accent;
    ctx.beginPath();
    ctx.arc(snap(busMid), ym, 2.25, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.restore();

  // Hairline 2
  ctx.strokeStyle = p.hairline;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, snap(div2Y));
  ctx.lineTo(x + w, snap(div2Y));
  ctx.stroke();

  // --- Band 3: Direct CDN Link Output ---
  const b3H = y + h - div2Y;
  ctx.save();
  ctx.beginPath();
  ctx.rect(x, div2Y, w, b3H);
  ctx.clip();

  const b3Line2Offset = isMedium ? 15 : 18;
  const b3Line3Offset = isMedium ? 31 : 36;
  const b3ContentH = isMedium ? 40 : 46;
  const b3Top = div2Y + Math.max(7, Math.round((b3H - b3ContentH) * 0.5));

  ctx.fillStyle = p.accent;
  ctx.beginPath();
  ctx.arc(innerX + 3, b3Top + 4.5, 2.5, 0, Math.PI * 2);
  ctx.fill();

  ctx.font = `600 ${headFontPx}px ${MONO_FONT}`;
  ctx.fillStyle = p.accent;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'top';
  ctx.fillText('200 OK', innerX + 10.5, b3Top);

  ctx.fillStyle = p.inkMuted;
  ctx.textAlign = 'right';
  ctx.fillText('DIRECT LINK', innerX + innerW, b3Top);

  ctx.font = `600 ${isMedium ? 12 : 13}px ${MONO_FONT}`;
  ctx.fillStyle = p.ink;
  ctx.textAlign = 'left';
  ctx.fillText('/i/9f2c.avif', innerX, b3Top + b3Line2Offset);

  const metaFontPx = isMedium ? 9 : 10;
  ctx.font = `400 ${metaFontPx}px ${MONO_FONT}`;
  ctx.fillStyle = p.inkMuted;
  const metaFull = 'image/avif · immutable';
  const metaText = ctx.measureText(metaFull).width <= innerW ? metaFull : 'image/avif';
  ctx.fillText(metaText, innerX, b3Top + b3Line3Offset);
  ctx.restore();
}

interface StaticPlateLayout {
  tier: LayoutTier;
  photoBounds: PhotoBounds;
}

function drawStaticPlate(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  isDark: boolean,
): StaticPlateLayout {
  const p = isDark ? DARK_PALETTE : LIGHT_PALETTE;
  const tier: LayoutTier =
    w >= 620 && h >= 340 ? 'full' : w >= 440 && h >= 240 ? 'medium' : 'compact';

  // 1. Clean matte studio plate base (exact match to --stage-surface)
  ctx.fillStyle = p.bg;
  ctx.fillRect(0, 0, w, h);

  const topRailH = tier === 'full' ? 36 : tier === 'medium' ? 28 : w < 300 ? 24 : 26;
  const bottomRailH = tier === 'full' ? 32 : 0;
  const padX = tier === 'full' ? 20 : tier === 'medium' ? 14 : w < 310 ? 10 : 12;

  // 2. Top architectural metadata ruler rail
  ctx.strokeStyle = p.hairline;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, snap(topRailH));
  ctx.lineTo(w, snap(topRailH));
  ctx.stroke();

  const midTopY = topRailH * 0.5;
  if (tier !== 'compact') {
    ctx.strokeStyle = p.inkSecondary;
    ctx.lineWidth = 1;
    ctx.strokeRect(snap(padX), snap(midTopY - 4), 9, 7);
    ctx.fillStyle = p.accent;
    ctx.fillRect(padX + 2.5, midTopY - 1.5, 2, 2);
  }

  const nameFont =
    tier === 'full'
      ? `500 11px ${MONO_FONT}`
      : tier === 'medium'
        ? `500 10.5px ${MONO_FONT}`
        : `500 9.5px ${MONO_FONT}`;
  ctx.font = nameFont;
  ctx.fillStyle = p.ink;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'middle';
  const fileX = tier === 'compact' ? padX : padX + 16;
  ctx.fillText('alpine.png', fileX, midTopY + 0.5);
  let leftExtent = fileX + ctx.measureText('alpine.png').width;

  if (tier !== 'compact') {
    const dimText = '· 3840×2160';
    ctx.font = `400 ${tier === 'full' ? 10.5 : 9.5}px ${MONO_FONT}`;
    ctx.fillStyle = p.inkMuted;
    ctx.fillText(dimText, leftExtent + 7, midTopY + 0.5);
    leftExtent += 7 + ctx.measureText(dimText).width;
  }

  const hashFont =
    tier === 'full'
      ? `400 10.5px ${MONO_FONT}`
      : tier === 'medium'
        ? `400 9.5px ${MONO_FONT}`
        : `400 9px ${MONO_FONT}`;
  ctx.font = hashFont;
  ctx.fillStyle = p.inkMuted;
  ctx.textAlign = 'right';
  const availRight = w - padX - leftExtent - 10;
  const fullHash = tier === 'compact' ? 'sha256:9f2c..d314' : 'SHA-256 · 9f2c8a41..d314';
  const shortHash = '9f2c..d314';
  const hashLabel = ctx.measureText(fullHash).width <= availRight ? fullHash : shortHash;
  if (ctx.measureText(hashLabel).width <= availRight) {
    ctx.fillText(hashLabel, w - padX, midTopY + 0.5);
  }

  // 3. Main split workspace (left: fine-art photograph proof, right: pipeline telemetry)
  const bodyY = topRailH;
  const bodyH = Math.max(80, h - topRailH - bottomRailH);
  const colFrac = tier === 'full' ? 0.59 : tier === 'medium' ? 0.57 : w < 300 ? 0.52 : 0.55;
  const colSplitX = Math.round(w * colFrac);

  // Subtle darkroom mat background on left half
  ctx.fillStyle = p.surfaceSubtle;
  ctx.fillRect(0, bodyY, colSplitX, bodyH);

  // Vertical column hairline separator
  ctx.strokeStyle = p.hairline;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(snap(colSplitX), bodyY);
  ctx.lineTo(snap(colSplitX), bodyY + bodyH);
  ctx.stroke();

  // Framed photographic print aligned to the outer optical grid margin
  const matPadX = tier === 'full' ? padX : tier === 'medium' ? 14 : w < 300 ? 8 : 10;
  const matPadY = tier === 'full' ? 16 : tier === 'medium' ? 12 : 9;
  const photoBounds: PhotoBounds = {
    x: matPadX,
    y: bodyY + matPadY,
    w: Math.max(40, colSplitX - matPadX * 2),
    h: Math.max(40, bodyH - matPadY * 2),
  };

  drawAlpinePhotographBase(
    ctx,
    photoBounds.x,
    photoBounds.y,
    photoBounds.w,
    photoBounds.h,
    p,
    isDark,
  );

  // Right column: transcode / dedup / direct-link telemetry aligned to the same outer padX
  drawTelemetryPanel(ctx, colSplitX, bodyY, w - colSplitX, bodyH, padX, p, tier);

  // 4. Bottom darkroom calibration ruler rail (full editorial tier only)
  if (bottomRailH > 0) {
    const botY = h - bottomRailH;
    ctx.strokeStyle = p.hairline;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, snap(botY));
    ctx.lineTo(w, snap(botY));
    ctx.stroke();

    // Genuine 8-step monochrome silver-gelatin densitometer scale (zero rainbow slop)
    const steps = 8;
    const chipW = 12;
    const chipH = 7;
    const scaleY = Math.round(botY + (bottomRailH - chipH) * 0.5);
    for (let i = 0; i < steps; i++) {
      const t = i / (steps - 1);
      const lum = isDark ? Math.round(22 + t * 218) : Math.round(244 - t * 220);
      ctx.fillStyle = `rgb(${lum}, ${lum}, ${Math.min(255, lum + 4)})`;
      ctx.fillRect(padX + i * chipW, scaleY, chipW, chipH);
    }
    ctx.strokeStyle = p.hairlineStrong;
    ctx.lineWidth = 1;
    ctx.strokeRect(snap(padX), snap(scaleY), steps * chipW - 1, chipH - 1);

    ctx.font = `400 10px ${MONO_FONT}`;
    ctx.fillStyle = p.inkMuted;
    ctx.textAlign = 'right';
    ctx.textBaseline = 'middle';
    ctx.fillText('sRGB · AVIF / WebP / PNG', w - padX, botY + bottomRailH * 0.5 + 0.5);
  }

  return { tier, photoBounds };
}

export function OpticalSpecimenStage({
  theme,
  ariaLabel,
  className,
}: {
  theme: SpecimenTheme;
  ariaLabel: string;
  className?: string;
}) {
  const canvasRef = React.useRef<HTMLCanvasElement | null>(null);
  const isDark = theme === 'dark';

  React.useEffect(() => {
    const isJsdom = typeof navigator !== 'undefined' && /jsdom/i.test(navigator.userAgent);
    if (isJsdom) return;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const reducedMotion =
      typeof window.matchMedia === 'function'
        ? window.matchMedia('(prefers-reduced-motion: reduce)')
        : null;
    const finePointer =
      typeof window.matchMedia === 'function'
        ? window.matchMedia('(hover: hover) and (pointer: fine)')
        : null;

    let cancelled = false;
    let frameId = 0;
    let splitCurrent = DEFAULT_SPLIT;
    let splitTarget = DEFAULT_SPLIT;
    let cssW = 0;
    let cssH = 0;
    let dpr = 1;
    let layout: StaticPlateLayout = {
      tier: 'full',
      photoBounds: { x: 0, y: 0, w: 0, h: 0 },
    };
    let rectCache: DOMRect | null = null;
    let baseCanvas: HTMLCanvasElement | null =
      typeof document !== 'undefined' ? document.createElement('canvas') : null;

    const palette = isDark ? DARK_PALETTE : LIGHT_PALETTE;

    const compositeFrame = () => {
      if (cancelled || cssW < 1 || cssH < 1) return;
      let ctx: CanvasRenderingContext2D | null = null;
      try {
        ctx = canvas.getContext('2d');
      } catch {
        ctx = null;
      }
      if (!ctx) return;

      if (baseCanvas && baseCanvas.width > 0 && baseCanvas.height > 0) {
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(baseCanvas, 0, 0);
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      } else {
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        ctx.clearRect(0, 0, cssW, cssH);
        layout = drawStaticPlate(ctx, cssW, cssH, isDark);
      }

      drawPhotoSplitOverlay(ctx, layout.photoBounds, palette, isDark, splitCurrent, layout.tier);
      canvas.dataset.drawn = 'true';
    };

    const rebuildStaticPlate = () => {
      if (cancelled) return;
      const rect = canvas.getBoundingClientRect();
      rectCache = rect;
      if (rect.width < 1 || rect.height < 1) return;

      cssW = rect.width;
      cssH = rect.height;
      dpr = Math.min(window.devicePixelRatio || 1, 2);
      const bufW = Math.max(1, Math.round(cssW * dpr));
      const bufH = Math.max(1, Math.round(cssH * dpr));

      if (canvas.width !== bufW || canvas.height !== bufH) {
        canvas.width = bufW;
        canvas.height = bufH;
      }

      if (baseCanvas) {
        if (baseCanvas.width !== bufW || baseCanvas.height !== bufH) {
          baseCanvas.width = bufW;
          baseCanvas.height = bufH;
        }
        let bctx: CanvasRenderingContext2D | null = null;
        try {
          bctx = baseCanvas.getContext('2d');
        } catch {
          bctx = null;
        }
        if (bctx) {
          bctx.setTransform(dpr, 0, 0, dpr, 0, 0);
          bctx.clearRect(0, 0, cssW, cssH);
          layout = drawStaticPlate(bctx, cssW, cssH, isDark);
        } else {
          baseCanvas = null;
        }
      }

      compositeFrame();
    };

    const tick = () => {
      frameId = 0;
      if (cancelled) return;
      const diff = splitTarget - splitCurrent;
      if (Math.abs(diff) < 0.0015) {
        splitCurrent = splitTarget;
        compositeFrame();
        return;
      }
      splitCurrent += diff * 0.2;
      compositeFrame();
      frameId = requestAnimationFrame(tick);
    };

    const scheduleTick = () => {
      if (frameId === 0 && !cancelled) {
        frameId = requestAnimationFrame(tick);
      }
    };

    const invalidateRect = () => {
      rectCache = null;
    };

    const setPhotoCursor = (active: boolean) => {
      const next = active ? 'ew-resize' : '';
      if (canvas.style.cursor !== next) {
        canvas.style.cursor = next;
      }
    };

    const onPointerEnter = () => {
      rectCache = canvas.getBoundingClientRect();
    };

    const onPointerMove = (e: PointerEvent) => {
      if (
        e.pointerType === 'touch' ||
        reducedMotion?.matches ||
        (finePointer && !finePointer.matches)
      ) {
        setPhotoCursor(false);
        return;
      }
      if (!rectCache) rectCache = canvas.getBoundingClientRect();
      const px = e.clientX - rectCache.left;
      const py = e.clientY - rectCache.top;
      const pb = layout.photoBounds;
      if (pb.w > 0 && px >= pb.x && px <= pb.x + pb.w && py >= pb.y && py <= pb.y + pb.h) {
        setPhotoCursor(true);
        const ratio = (px - pb.x) / pb.w;
        splitTarget = Math.max(0.16, Math.min(0.84, ratio));
        scheduleTick();
      } else {
        setPhotoCursor(false);
        if (splitTarget !== DEFAULT_SPLIT) {
          splitTarget = DEFAULT_SPLIT;
          scheduleTick();
        }
      }
    };

    const onPointerLeave = () => {
      rectCache = null;
      setPhotoCursor(false);
      if (splitTarget !== DEFAULT_SPLIT) {
        splitTarget = DEFAULT_SPLIT;
        if (reducedMotion?.matches) {
          splitCurrent = DEFAULT_SPLIT;
          compositeFrame();
        } else {
          scheduleTick();
        }
      }
    };

    const onReducedMotionChange = () => {
      if (reducedMotion?.matches) {
        if (frameId !== 0) {
          cancelAnimationFrame(frameId);
          frameId = 0;
        }
        setPhotoCursor(false);
        if (splitCurrent !== DEFAULT_SPLIT || splitTarget !== DEFAULT_SPLIT) {
          splitCurrent = DEFAULT_SPLIT;
          splitTarget = DEFAULT_SPLIT;
          compositeFrame();
        }
      }
    };

    rebuildStaticPlate();
    if (typeof document !== 'undefined' && document.fonts?.ready) {
      void document.fonts.ready.then(() => {
        if (!cancelled) rebuildStaticPlate();
      });
    }

    canvas.addEventListener('pointerenter', onPointerEnter, { passive: true });
    canvas.addEventListener('pointermove', onPointerMove, { passive: true });
    canvas.addEventListener('pointerleave', onPointerLeave, { passive: true });
    window.addEventListener('scroll', invalidateRect, { passive: true, capture: true });
    reducedMotion?.addEventListener?.('change', onReducedMotionChange);

    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(rebuildStaticPlate);
      ro.observe(canvas);
    } else {
      window.addEventListener('resize', rebuildStaticPlate, { passive: true });
    }

    return () => {
      cancelled = true;
      if (frameId !== 0) cancelAnimationFrame(frameId);
      setPhotoCursor(false);
      canvas.removeEventListener('pointerenter', onPointerEnter);
      canvas.removeEventListener('pointermove', onPointerMove);
      canvas.removeEventListener('pointerleave', onPointerLeave);
      window.removeEventListener('scroll', invalidateRect, { capture: true });
      reducedMotion?.removeEventListener?.('change', onReducedMotionChange);
      if (ro) {
        ro.disconnect();
      } else {
        window.removeEventListener('resize', rebuildStaticPlate);
      }
      if (baseCanvas) {
        baseCanvas.width = 0;
        baseCanvas.height = 0;
        baseCanvas = null;
      }
    };
  }, [isDark]);

  const fallbackBg: React.CSSProperties = {
    backgroundColor: isDark ? DARK_PALETTE.bg : LIGHT_PALETTE.bg,
  };

  return (
    <canvas
      ref={canvasRef}
      role="img"
      aria-label={ariaLabel}
      data-specimen-theme={theme}
      style={fallbackBg}
      className={cn('block aspect-[16/9] w-full', className)}
    />
  );
}
