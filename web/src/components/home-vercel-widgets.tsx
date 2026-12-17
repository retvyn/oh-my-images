import type * as React from 'react';
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { PrismMark } from '@/components/home-optical';
import { useConfigs } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import { MorphIcon } from '@/components/ui/motion';
import { cn, copyToClipboard } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

const COPY_FLASH_MS = 1600;
const DEMO_ASSET_PATH = '9f2c.avif';
const DEMO_SHARE_PATH = 's/8k2m9';

function useDemoSiteBase(): { origin: string; host: string } {
  const { data: configs } = useConfigs();
  const raw =
    configs?.site?.url?.trim() || (typeof window !== 'undefined' ? window.location.origin : '');
  const cleaned = raw.replace(/\/+$/, '');
  if (cleaned) {
    try {
      const parsed = new URL(cleaned);
      if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
        const basePath = parsed.pathname === '/' ? '' : parsed.pathname.replace(/\/+$/, '');
        return { origin: `${parsed.origin}${basePath}`, host: `${parsed.host}${basePath}` };
      }
    } catch {
      // Ignore malformed site URL and fall back to relative paths.
    }
  }
  return { origin: '', host: '' };
}

const CLI_TABS = ['CLI', 'cURL', 'V2'] as const;
type CliTab = (typeof CLI_TABS)[number];

const LINK_TABS = ['URL', 'MD', 'HTML', 'BBC'] as const;
type LinkTab = (typeof LINK_TABS)[number];

const EXPIRY_OPTIONS = ['24h', '7d', '30d'] as const;
type ExpiryOption = (typeof EXPIRY_OPTIONS)[number];

const SHORT_EXPIRY_OPTIONS = ['24h', '7d'] as const;
type ShortExpiryOption = (typeof SHORT_EXPIRY_OPTIONS)[number];

const PROCESS_FORMATS = ['PNG', 'WebP', 'AVIF'] as const;
type ProcessFormat = (typeof PROCESS_FORMATS)[number];

const PROCESS_META: Record<ProcessFormat, { size: string; delta: string | null }> = {
  PNG: { size: '4.2 MB', delta: null },
  WebP: { size: '290 KB', delta: '-93.1%' },
  AVIF: { size: '180 KB', delta: '-95.7%' },
};

const STORAGE_NODES = ['Local', 'S3', 'R2', 'OSS', 'COS', 'SFTP', 'WebDAV'] as const;
type StorageNode = (typeof STORAGE_NODES)[number];
const STORAGE_HUB_INDEX = 3;

const API_METHODS = ['POST', 'GET'] as const;
type ApiMethod = (typeof API_METHODS)[number];

const API_ENDPOINTS: Record<
  ApiMethod,
  { method: ApiMethod; path: string; body: string; copy: string }
> = {
  POST: {
    method: 'POST',
    path: '/api/v2/upload',
    body: '{ "ok": true, "url": "…" }',
    copy: 'POST /api/v2/upload',
  },
  GET: {
    method: 'GET',
    path: '/api/v2/user/photos',
    body: '{ "ok": true, "items": […] }',
    copy: 'GET /api/v2/user/photos',
  },
};

const MANAGE_TILES = [
  { id: '01', variant: 'tile-a' },
  { id: '02', variant: 'tile-b' },
  { id: '03', variant: 'tile-c' },
  { id: '04', variant: 'tile-d' },
] as const;
type ManageTileId = (typeof MANAGE_TILES)[number]['id'];

const ALBUM_PLATES = ['album-a', 'album-b', 'album-c'] as const;

const INITIAL_ALBUMS = [
  { id: '01', count: '24', locked: false },
  { id: '02', count: '16', locked: true },
  { id: '03', count: '12', locked: false },
] as const;

const SCAN_BARS = [
  { id: 'b1', pct: 34 },
  { id: 'b2', pct: 58 },
  { id: 'b3', pct: 46 },
  { id: 'b4', pct: 82 },
  { id: 'b5', pct: 64 },
  { id: 'b6', pct: 74 },
  { id: 'b7', pct: 38 },
] as const;

type CapabilityKind =
  'upload' | 'manage' | 'storage' | 'process' | 'album' | 'share' | 'scan' | 'api';

type CanvasSpecimenVariant = 'horizon' | 'chart' | 'album-a' | 'album-b' | 'album-c';
type TileSpecimenVariant = 'tile-a' | 'tile-b' | 'tile-c' | 'tile-d';
type OpticalSpecimenVariant = CanvasSpecimenVariant | TileSpecimenVariant;

const TILE_SPECIMEN_STYLES: Record<TileSpecimenVariant, React.CSSProperties> = {
  'tile-a': {
    backgroundImage:
      'repeating-linear-gradient(-45deg, color-mix(in srgb, currentColor 32%, transparent) 0px 1px, transparent 1px 4px)',
  },
  'tile-b': {
    backgroundImage:
      'repeating-radial-gradient(circle at 50% 50%, color-mix(in srgb, currentColor 36%, transparent) 0px 1px, transparent 1px 4px)',
  },
  'tile-c': {
    backgroundImage: [
      'linear-gradient(to right, color-mix(in srgb, currentColor 30%, transparent) 1px, transparent 1px)',
      'linear-gradient(to bottom, color-mix(in srgb, currentColor 30%, transparent) 1px, transparent 1px)',
    ].join(', '),
    backgroundSize: '5px 5px',
    backgroundPosition: '50% 50%',
  },
  'tile-d': {
    backgroundImage:
      'repeating-conic-gradient(from -4deg at 50% 50%, color-mix(in srgb, currentColor 34%, transparent) 0deg 8deg, transparent 8deg 30deg)',
  },
};

const CANVAS_FALLBACK_STYLES: Record<CanvasSpecimenVariant, React.CSSProperties> = {
  horizon: {
    backgroundImage: [
      'linear-gradient(to bottom, var(--background) 0%, var(--muted) 66%, var(--card) 67%, var(--background) 100%)',
      'linear-gradient(to right, var(--border) 1px, transparent 1px)',
    ].join(', '),
    backgroundSize: '100% 100%, 20px 20px',
  },
  chart: {
    backgroundImage: [
      'radial-gradient(circle at 50% 50%, color-mix(in srgb, var(--foreground) 12%, transparent) 0%, transparent 56%)',
      'linear-gradient(to right, var(--border) 1px, transparent 1px)',
    ].join(', '),
    backgroundSize: '100% 100%, 16px 16px',
  },
  'album-a': {
    backgroundImage:
      'repeating-radial-gradient(circle at 52% 48%, color-mix(in srgb, var(--foreground) 18%, transparent) 0px 2px, transparent 2px 7px)',
  },
  'album-b': {
    backgroundImage:
      'repeating-linear-gradient(30deg, color-mix(in srgb, var(--foreground) 12%, transparent) 0px 1px, transparent 1px 10px)',
  },
  'album-c': {
    backgroundImage: [
      'linear-gradient(90deg, var(--background), var(--muted), color-mix(in srgb, var(--foreground) 22%, var(--background)))',
      'var(--gradient-spectrum-gradient)',
    ].join(', '),
    backgroundSize: '100% 82%, 100% 18%',
    backgroundPosition: '0 0, 0 100%',
    backgroundRepeat: 'no-repeat',
  },
};

function isTileVariant(v: OpticalSpecimenVariant): v is TileSpecimenVariant {
  return v === 'tile-a' || v === 'tile-b' || v === 'tile-c' || v === 'tile-d';
}

function snap(v: number): number {
  return Math.round(v) + 0.5;
}

function inkRgba(isDark: boolean, alpha: number): string {
  const c = isDark ? 250 : 23;
  return `rgba(${c}, ${c}, ${c}, ${alpha})`;
}

function createSpectrumGradient(
  ctx: CanvasRenderingContext2D,
  x0: number,
  y0: number,
  x1: number,
  y1: number,
  isDark: boolean,
): CanvasGradient {
  const grad = ctx.createLinearGradient(x0, y0, x1, y1);
  if (isDark) {
    grad.addColorStop(0, 'rgb(0, 255, 149)');
    grad.addColorStop(0.25, 'rgb(255, 208, 0)');
    grad.addColorStop(0.5, 'rgb(255, 23, 68)');
    grad.addColorStop(0.75, 'rgb(149, 0, 255)');
    grad.addColorStop(1, 'rgb(0, 229, 255)');
  } else {
    grad.addColorStop(0, 'rgb(0, 196, 118)');
    grad.addColorStop(0.25, 'rgb(204, 162, 0)');
    grad.addColorStop(0.5, 'rgb(220, 20, 60)');
    grad.addColorStop(0.75, 'rgb(132, 0, 224)');
    grad.addColorStop(1, 'rgb(0, 178, 204)');
  }
  return grad;
}

function drawCornerTicks(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  inset: number,
  arm: number,
  color: string,
) {
  ctx.strokeStyle = color;
  ctx.lineWidth = 1;
  ctx.beginPath();
  const l = snap(inset);
  const t = snap(inset);
  const r = snap(w - inset);
  const b = snap(h - inset);
  ctx.moveTo(l, t + arm);
  ctx.lineTo(l, t);
  ctx.lineTo(l + arm, t);
  ctx.moveTo(r - arm, t);
  ctx.lineTo(r, t);
  ctx.lineTo(r, t + arm);
  ctx.moveTo(l, b - arm);
  ctx.lineTo(l, b);
  ctx.lineTo(l + arm, b);
  ctx.moveTo(r - arm, b);
  ctx.lineTo(r, b);
  ctx.lineTo(r, b - arm);
  ctx.stroke();
}

function drawHorizonSpecimen(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  isDark: boolean,
  compact: boolean,
) {
  const dense = !compact && w >= 160;
  const horizonY = h * 0.67;

  // Paper tonal wash with subtle atmospheric elevation step
  const sky = ctx.createLinearGradient(0, 0, 0, h);
  sky.addColorStop(0, isDark ? '#0d0d0d' : '#fafafa');
  sky.addColorStop(0.66, isDark ? '#151515' : '#f1f1f1');
  sky.addColorStop(0.68, isDark ? '#101010' : '#f7f7f7');
  sky.addColorStop(1, isDark ? '#0a0a0a' : '#fafafa');
  ctx.fillStyle = sky;
  ctx.fillRect(0, 0, w, h);

  // Subtle stepped monochrome tonal shading bands above datum
  const bands = [
    { y0: 0.24, y1: 0.38, a: 0.022 },
    { y0: 0.38, y1: 0.52, a: 0.036 },
    { y0: 0.52, y1: 0.67, a: 0.048 },
  ];
  for (const band of bands) {
    ctx.fillStyle = inkRgba(isDark, band.a);
    ctx.fillRect(0, h * band.y0, w, h * (band.y1 - band.y0));
  }

  // Swiss drafting grid centered horizontally
  const step = dense ? 20 : 12;
  const originX = Math.floor(w * 0.5) % step;
  const originY = Math.floor(horizonY) % step;
  ctx.strokeStyle = inkRgba(isDark, isDark ? 0.07 : 0.055);
  ctx.lineWidth = 1;
  ctx.beginPath();
  for (let x = originX; x <= w; x += step) {
    const sx = snap(x);
    ctx.moveTo(sx, 0);
    ctx.lineTo(sx, h);
  }
  for (let y = originY; y <= h; y += step) {
    const sy = snap(y);
    ctx.moveTo(0, sy);
    ctx.lineTo(w, sy);
  }
  ctx.stroke();

  // Calibrated elevation contour ridges
  const tracePoly = (pts: ReadonlyArray<readonly [number, number]>, closeToDatum: boolean) => {
    ctx.beginPath();
    for (let i = 0; i < pts.length; i++) {
      const pt = pts[i];
      if (!pt) continue;
      const px = pt[0] * w;
      const py = pt[1] * h;
      if (i === 0) ctx.moveTo(px, py);
      else ctx.lineTo(px, py);
    }
    if (closeToDatum) {
      ctx.lineTo(w, horizonY);
      ctx.lineTo(0, horizonY);
      ctx.closePath();
    }
  };

  const farRidge: ReadonlyArray<readonly [number, number]> = [
    [0, 0.58],
    [0.14, 0.49],
    [0.29, 0.53],
    [0.45, 0.4],
    [0.62, 0.45],
    [0.79, 0.3],
    [0.91, 0.36],
    [1, 0.33],
  ];
  const midRidge: ReadonlyArray<readonly [number, number]> = [
    [0, 0.62],
    [0.18, 0.52],
    [0.34, 0.57],
    [0.52, 0.43],
    [0.62, 0.47],
    [0.77, 0.36],
    [0.92, 0.46],
    [1, 0.43],
  ];
  const nearRidge: ReadonlyArray<readonly [number, number]> = [
    [0, 0.65],
    [0.16, 0.59],
    [0.31, 0.62],
    [0.48, 0.54],
    [0.66, 0.6],
    [0.83, 0.49],
    [1, 0.56],
  ];

  // Echo topographic contour wireframes
  if (dense) {
    ctx.save();
    ctx.setLineDash([2, 4]);
    ctx.strokeStyle = inkRgba(isDark, 0.14);
    ctx.lineWidth = 1;
    tracePoly(
      farRidge.map(([x, y]) => [x, y - 0.055] as const),
      false,
    );
    ctx.stroke();
    ctx.restore();
  }

  tracePoly(farRidge, true);
  ctx.fillStyle = inkRgba(isDark, isDark ? 0.09 : 0.065);
  ctx.fill();
  tracePoly(farRidge, false);
  ctx.strokeStyle = inkRgba(isDark, 0.22);
  ctx.lineWidth = 1;
  ctx.stroke();

  tracePoly(midRidge, true);
  ctx.fillStyle = inkRgba(isDark, isDark ? 0.15 : 0.115);
  ctx.fill();
  tracePoly(midRidge, false);
  ctx.strokeStyle = inkRgba(isDark, 0.42);
  ctx.lineWidth = 1;
  ctx.stroke();

  // Vertical plumb elevation lines dropping from key mid-ridge nodes to datum
  if (dense) {
    ctx.strokeStyle = inkRgba(isDark, 0.16);
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (const idx of [1, 3, 5, 6]) {
      const pt = midRidge[idx];
      if (!pt) continue;
      const px = snap(pt[0] * w);
      ctx.moveTo(px, pt[1] * h);
      ctx.lineTo(px, horizonY);
    }
    ctx.stroke();
  }

  tracePoly(nearRidge, true);
  ctx.fillStyle = inkRgba(isDark, isDark ? 0.24 : 0.2);
  ctx.fill();
  tracePoly(nearRidge, false);
  ctx.strokeStyle = inkRgba(isDark, 0.66);
  ctx.lineWidth = 1;
  ctx.stroke();

  // Horizon datum hairline + graduated ruler ticks
  const hy = snap(horizonY);
  ctx.strokeStyle = inkRgba(isDark, 0.42);
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, hy);
  ctx.lineTo(w, hy);
  ctx.stroke();

  if (dense) {
    ctx.strokeStyle = inkRgba(isDark, 0.28);
    ctx.beginPath();
    for (let x = 8; x < w - 8; x += 8) {
      const major = x % 32 === 0;
      const sx = snap(x);
      ctx.moveTo(sx, hy);
      ctx.lineTo(sx, hy + (major ? 6 : 3));
    }
    ctx.stroke();
  }

  // Diminishing horizontal reflection bars below datum
  const refBars = [
    { dy: 0.08, x0: 0.12, x1: 0.46, a: 0.18 },
    { dy: 0.08, x0: 0.56, x1: 0.88, a: 0.2 },
    { dy: 0.15, x0: 0.22, x1: 0.58, a: 0.13 },
    { dy: 0.15, x0: 0.68, x1: 0.86, a: 0.11 },
    { dy: 0.22, x0: 0.34, x1: 0.72, a: 0.08 },
  ];
  ctx.lineWidth = 1;
  for (const bar of refBars) {
    const by = snap(horizonY + bar.dy * h);
    ctx.strokeStyle = inkRgba(isDark, bar.a);
    ctx.beginPath();
    ctx.moveTo(bar.x0 * w, by);
    ctx.lineTo(bar.x1 * w, by);
    ctx.stroke();
  }

  // Single razor-thin Spectrum Gradient calibration hairline on the horizon datum
  const specX0 = w * 0.52;
  const specX1 = w * 0.92;
  ctx.save();
  ctx.globalAlpha = isDark ? 0.92 : 0.84;
  ctx.strokeStyle = createSpectrumGradient(ctx, specX0, hy, specX1, hy, isDark);
  ctx.lineWidth = dense ? 1.5 : 1;
  ctx.beginPath();
  ctx.moveTo(specX0, hy);
  ctx.lineTo(specX1, hy);
  ctx.stroke();
  ctx.restore();

  // Concentric aperture crosshair locked on the primary optical peak
  const fx = w * 0.77;
  const fy = h * 0.36;
  const rOuter = Math.min(w, h) * (dense ? 0.17 : 0.2);
  const rInner = rOuter * 0.46;

  ctx.save();
  ctx.strokeStyle = inkRgba(isDark, 0.26);
  ctx.lineWidth = 1;
  ctx.setLineDash(dense ? [3, 3] : [2, 2]);
  ctx.beginPath();
  ctx.arc(fx, fy, rOuter, 0, Math.PI * 2);
  ctx.stroke();
  ctx.setLineDash([]);
  ctx.strokeStyle = inkRgba(isDark, 0.48);
  ctx.beginPath();
  ctx.arc(fx, fy, rInner, 0, Math.PI * 2);
  ctx.stroke();

  // Split cardinal crosshair ticks
  const gap = rInner * 0.45;
  const ext = rOuter + (dense ? 7 : 4);
  ctx.beginPath();
  ctx.moveTo(fx - ext, snap(fy));
  ctx.lineTo(fx - gap, snap(fy));
  ctx.moveTo(fx + gap, snap(fy));
  ctx.lineTo(fx + ext, snap(fy));
  ctx.moveTo(snap(fx), fy - ext);
  ctx.lineTo(snap(fx), fy - gap);
  ctx.moveTo(snap(fx), fy + gap);
  ctx.lineTo(snap(fx), fy + ext);
  ctx.stroke();

  // Focal lock dot in Terminal Green
  ctx.fillStyle = isDark ? '#46a758' : '#297a3a';
  ctx.beginPath();
  ctx.arc(fx, fy, dense ? 2.2 : 1.5, 0, Math.PI * 2);
  ctx.fill();
  ctx.restore();

  // Micro 5-step monochrome calibration swatch (top-right, desktop only)
  if (dense) {
    const sw = 5;
    const sh = 5;
    const startX = w - 12 - sw * 5;
    const startY = 10;
    const steps = [0.08, 0.24, 0.44, 0.68, 0.88];
    for (let i = 0; i < steps.length; i++) {
      ctx.fillStyle = inkRgba(isDark, steps[i] ?? 0.5);
      ctx.fillRect(startX + i * sw, startY, sw, sh);
    }
    ctx.strokeStyle = inkRgba(isDark, 0.28);
    ctx.strokeRect(snap(startX), snap(startY), sw * 5 - 1, sh - 1);
  }

  drawCornerTicks(ctx, w, h, dense ? 8 : 5, dense ? 6 : 4, inkRgba(isDark, 0.42));
}

function drawChartSpecimen(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  isDark: boolean,
  mode: 'source' | 'encoded',
  format: ProcessFormat,
) {
  const isRaw = mode === 'source' || format === 'PNG';
  const isAvif = mode === 'encoded' && format === 'AVIF';
  const cx = w * 0.5;
  const cy = h * 0.48;

  // Base plate surface
  ctx.fillStyle = isDark ? (isRaw ? '#121212' : '#0f0f0f') : isRaw ? '#f5f5f5' : '#fafafa';
  ctx.fillRect(0, 0, w, h);

  if (isRaw) {
    // Dense 4px raw pixel-grid & deterministic subtle Bayer micro-stipple
    ctx.strokeStyle = inkRgba(isDark, 0.065);
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let x = 0; x <= w; x += 4) {
      const sx = snap(x);
      ctx.moveTo(sx, 0);
      ctx.lineTo(sx, h);
    }
    for (let y = 0; y <= h; y += 4) {
      const sy = snap(y);
      ctx.moveTo(0, sy);
      ctx.lineTo(w, sy);
    }
    ctx.stroke();

    ctx.fillStyle = inkRgba(isDark, 0.045);
    for (let y = 0; y < h; y += 8) {
      for (let x = y % 16 === 0 ? 0 : 4; x < w; x += 8) {
        if (((x * 13 + y * 7) & 3) === 0) {
          ctx.fillRect(x, y, 4, 4);
        }
      }
    }
  } else {
    // Clean smooth optical surface for WebP / AVIF
    const radial = ctx.createRadialGradient(cx, cy, 4, cx, cy, Math.max(w, h) * 0.52);
    radial.addColorStop(0, inkRgba(isDark, isAvif ? 0.05 : 0.035));
    radial.addColorStop(1, 'rgba(0, 0, 0, 0)');
    ctx.fillStyle = radial;
    ctx.fillRect(0, 0, w, h);

    const gridStep = isAvif ? 24 : 16;
    ctx.strokeStyle = inkRgba(isDark, isAvif ? 0.04 : 0.05);
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let x = Math.floor(cx) % gridStep; x <= w; x += gridStep) {
      const sx = snap(x);
      ctx.moveTo(sx, 0);
      ctx.lineTo(sx, h);
    }
    for (let y = Math.floor(cy) % gridStep; y <= h; y += gridStep) {
      const sy = snap(y);
      ctx.moveTo(0, sy);
      ctx.lineTo(w, sy);
    }
    ctx.stroke();
  }

  // Primary horizontal & vertical optical axes
  ctx.strokeStyle = inkRgba(isDark, isRaw ? 0.22 : 0.16);
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, snap(cy));
  ctx.lineTo(w, snap(cy));
  ctx.moveTo(snap(cx), 0);
  ctx.lineTo(snap(cx), h);
  ctx.stroke();

  // Left quadrant: ISO-12233 converging resolution line-pair wedge
  const drawWedge = (xStart: number, xEnd: number, halfHStart: number, halfHEnd: number) => {
    const pairs = 9;
    ctx.strokeStyle = inkRgba(isDark, isRaw ? 0.56 : isAvif ? 0.48 : 0.44);
    ctx.lineWidth = isRaw ? 1.15 : 0.95;
    ctx.beginPath();
    for (let i = 0; i < pairs; i++) {
      const t = (i / (pairs - 1)) * 2 - 1;
      ctx.moveTo(xStart, cy + t * halfHStart);
      ctx.lineTo(xEnd, cy + t * halfHEnd);
    }
    ctx.stroke();
  };
  drawWedge(w * 0.06, w * 0.27, h * 0.28, h * 0.055);
  drawWedge(w * 0.94, w * 0.73, h * 0.28, h * 0.055);

  // Secondary vertical MTF modulation bar sets flanking center reticle
  const barSets = [w * 0.31, w * 0.65];
  for (const bx of barSets) {
    let cursor = bx;
    const widths = [3, 2.5, 2, 1.5, 1, 1];
    ctx.fillStyle = inkRgba(isDark, isRaw ? 0.42 : 0.32);
    for (const bw of widths) {
      ctx.fillRect(cursor, cy - h * 0.18, bw, h * 0.36);
      cursor += bw * 2.2;
    }
  }

  // Center concentric Fresnel zone-plate rings
  const maxR = Math.min(w, h) * 0.38;
  const ringCount = 8;
  for (let k = 1; k <= ringCount; k++) {
    const rk = maxR * Math.sqrt(k / ringCount);
    ctx.strokeStyle = inkRgba(
      isDark,
      isRaw ? 0.2 + (k === ringCount ? 0.28 : 0.12) : 0.14 + (k === ringCount ? 0.3 : 0.12),
    );
    ctx.lineWidth = k === ringCount ? 1.2 : 0.9;
    ctx.beginPath();
    ctx.arc(cx, cy, rk, 0, Math.PI * 2);
    ctx.stroke();
  }

  // 12 radial angular sector ticks around outer reticle
  ctx.strokeStyle = inkRgba(isDark, isRaw ? 0.48 : 0.42);
  ctx.lineWidth = 1;
  ctx.beginPath();
  for (let i = 0; i < 12; i++) {
    const ang = (i * Math.PI) / 6;
    const major = i % 3 === 0;
    const r0 = maxR - (major ? 6 : 3);
    const r1 = maxR + (major ? 4 : 1);
    ctx.moveTo(cx + Math.cos(ang) * r0, cy + Math.sin(ang) * r0);
    ctx.lineTo(cx + Math.cos(ang) * r1, cy + Math.sin(ang) * r1);
  }
  ctx.stroke();

  // Crisp center circular 6-blade aperture reticle mark
  const apR = Math.min(w, h) * 0.088;
  const apInner = apR * 0.42;
  const apChord = Math.sqrt(apR * apR - apInner * apInner);
  ctx.strokeStyle = isDark ? '#ededed' : '#171717';
  ctx.lineWidth = 1.4;
  ctx.beginPath();
  ctx.arc(cx, cy, apR, 0, Math.PI * 2);
  ctx.stroke();
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.arc(cx, cy, apInner, 0, Math.PI * 2);
  for (let i = 0; i < 6; i++) {
    const ang = (i * Math.PI) / 3;
    const rx = Math.cos(ang) * apInner;
    const ry = Math.sin(ang) * apInner;
    ctx.moveTo(cx + rx, cy + ry);
    ctx.lineTo(cx + rx - Math.sin(ang) * apChord, cy + ry + Math.cos(ang) * apChord);
  }
  ctx.stroke();

  // Bottom 10-step logarithmic grayscale tonal wedge
  const stepCount = 10;
  const wedgeW = Math.min(w * 0.46, 180);
  const cellW = wedgeW / stepCount;
  const cellH = 7;
  const wx = cx - wedgeW * 0.5;
  const wy = h - 15;
  for (let i = 0; i < stepCount; i++) {
    const t = i / (stepCount - 1);
    const alpha = 0.05 + t ** 1.35 * 0.82;
    ctx.fillStyle = inkRgba(isDark, alpha);
    ctx.fillRect(wx + i * cellW, wy, cellW + 0.5, cellH);
  }
  ctx.strokeStyle = inkRgba(isDark, 0.34);
  ctx.lineWidth = 1;
  ctx.strokeRect(snap(wx), snap(wy), Math.round(wedgeW), cellH);

  // On encoded AVIF side, whisper-thin Spectrum Gradient MTF calibration hairline
  if (isAvif) {
    const sy = snap(wy + cellH + 3);
    ctx.save();
    ctx.globalAlpha = isDark ? 0.9 : 0.82;
    ctx.strokeStyle = createSpectrumGradient(ctx, wx, sy, wx + wedgeW, sy, isDark);
    ctx.lineWidth = 1.25;
    ctx.beginPath();
    ctx.moveTo(wx, sy);
    ctx.lineTo(wx + wedgeW, sy);
    ctx.stroke();
    ctx.restore();
  }

  // Bottom registration corner brackets (leaving top corners clear for PNG / format tags)
  const inset = 8;
  const arm = 6;
  ctx.strokeStyle = inkRgba(isDark, 0.38);
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(snap(inset), snap(h - inset) - arm);
  ctx.lineTo(snap(inset), snap(h - inset));
  ctx.lineTo(snap(inset) + arm, snap(h - inset));
  ctx.moveTo(snap(w - inset) - arm, snap(h - inset));
  ctx.lineTo(snap(w - inset), snap(h - inset));
  ctx.lineTo(snap(w - inset), snap(h - inset) - arm);
  ctx.stroke();
}

function drawAlbumASpecimen(ctx: CanvasRenderingContext2D, w: number, h: number, isDark: boolean) {
  ctx.fillStyle = isDark ? '#0e0e0e' : '#fafafa';
  ctx.fillRect(0, 0, w, h);

  // Subtle 14px drafting grid
  ctx.strokeStyle = inkRgba(isDark, 0.05);
  ctx.lineWidth = 1;
  ctx.beginPath();
  for (let x = 14; x < w; x += 14) {
    ctx.moveTo(snap(x), 0);
    ctx.lineTo(snap(x), h);
  }
  for (let y = 14; y < h; y += 14) {
    ctx.moveTo(0, snap(y));
    ctx.lineTo(w, snap(y));
  }
  ctx.stroke();

  // Fresnel radial zone plate (r_k = R * sqrt(k / N))
  const cx = w * 0.5;
  const cy = h * 0.5;
  const maxR = Math.min(w, h) * 0.42;
  const zones = 11;
  for (let k = zones; k >= 1; k--) {
    const rk = maxR * Math.sqrt(k / zones);
    ctx.beginPath();
    ctx.arc(cx, cy, rk, 0, Math.PI * 2);
    if (k % 2 === 1) {
      const depth = 1 - k / (zones + 2);
      ctx.fillStyle = inkRgba(isDark, 0.16 + depth * 0.72);
      ctx.fill();
    } else {
      ctx.fillStyle = isDark ? '#0e0e0e' : '#fafafa';
      ctx.fill();
    }
  }
  ctx.strokeStyle = inkRgba(isDark, 0.36);
  ctx.beginPath();
  ctx.arc(cx, cy, maxR, 0, Math.PI * 2);
  ctx.stroke();

  // Cross-axis hairlines
  ctx.strokeStyle = inkRgba(isDark, 0.24);
  ctx.beginPath();
  ctx.moveTo(cx - maxR - 8, snap(cy));
  ctx.lineTo(cx + maxR + 8, snap(cy));
  ctx.moveTo(snap(cx), cy - maxR - 6);
  ctx.lineTo(snap(cx), cy + maxR + 6);
  ctx.stroke();

  // Registration dot
  ctx.fillStyle = isDark ? '#46a758' : '#297a3a';
  ctx.beginPath();
  ctx.arc(cx + maxR * Math.SQRT1_2, cy - maxR * Math.SQRT1_2, 1.8, 0, Math.PI * 2);
  ctx.fill();

  drawCornerTicks(ctx, w, h, 5, 4, inkRgba(isDark, 0.32));
}

function drawAlbumBSpecimen(ctx: CanvasRenderingContext2D, w: number, h: number, isDark: boolean) {
  ctx.fillStyle = isDark ? '#0e0e0e' : '#fafafa';
  ctx.fillRect(0, 0, w, h);

  // Subtle isometric construction hairlines
  const cos30 = 0.8660254;
  const sin30 = 0.5;
  ctx.strokeStyle = inkRgba(isDark, 0.055);
  ctx.lineWidth = 1;
  ctx.beginPath();
  const diag = w + h;
  for (let offset = -h; offset <= w + h; offset += 16) {
    ctx.moveTo(offset, 0);
    ctx.lineTo(offset + diag * cos30, diag * sin30);
    ctx.moveTo(offset, 0);
    ctx.lineTo(offset - diag * cos30, diag * sin30);
  }
  ctx.stroke();

  // Draw orthographic isometric prism at base-center (bx, by)
  const drawPrism = (
    bx: number,
    by: number,
    sx: number,
    sy: number,
    sz: number,
    hatchedLeft: boolean,
  ) => {
    const p = (ix: number, iy: number, iz: number): readonly [number, number] => [
      bx + (ix - iy) * cos30,
      by + (ix + iy) * sin30 - iz,
    ];
    const b0 = p(0, 0, 0);
    const b1 = p(sx, 0, 0);
    const b2 = p(sx, sy, 0);
    const b3 = p(0, sy, 0);
    const t0 = p(0, 0, sz);
    const t1 = p(sx, 0, sz);
    const t2 = p(sx, sy, sz);
    const t3 = p(0, sy, sz);

    const fillFace = (pts: ReadonlyArray<readonly [number, number]>, color: string) => {
      ctx.beginPath();
      pts.forEach((pt, idx) => {
        if (idx === 0) ctx.moveTo(pt[0], pt[1]);
        else ctx.lineTo(pt[0], pt[1]);
      });
      ctx.closePath();
      ctx.fillStyle = color;
      ctx.fill();
      ctx.strokeStyle = inkRgba(isDark, 0.58);
      ctx.lineWidth = 0.9;
      ctx.stroke();
    };

    // Left visible face (mid tone)
    fillFace([b3, b2, t2, t3], isDark ? '#2a2a2a' : '#d6d6d6');
    if (hatchedLeft) {
      ctx.save();
      ctx.beginPath();
      ctx.moveTo(b3[0], b3[1]);
      ctx.lineTo(b2[0], b2[1]);
      ctx.lineTo(t2[0], t2[1]);
      ctx.lineTo(t3[0], t3[1]);
      ctx.closePath();
      ctx.clip();
      ctx.strokeStyle = inkRgba(isDark, 0.28);
      ctx.lineWidth = 0.8;
      for (let d = -sz; d < sx + sz; d += 3.5) {
        const a = p(d, sy, 0);
        const c = p(d - sz * 0.5, sy, sz);
        ctx.beginPath();
        ctx.moveTo(a[0], a[1]);
        ctx.lineTo(c[0], c[1]);
        ctx.stroke();
      }
      ctx.restore();
    }

    // Right visible face (deep obsidian/slate)
    fillFace([b1, b2, t2, t1], isDark ? '#5a5a5a' : '#1f1f1f');
    // Top face (bright paper)
    fillFace([t0, t1, t2, t3], isDark ? '#ededed' : '#ffffff');
    // Subtle back-base anchor tick
    ctx.strokeStyle = inkRgba(isDark, 0.14);
    ctx.beginPath();
    ctx.moveTo(b0[0], b0[1]);
    ctx.lineTo(t0[0], t0[1]);
    ctx.stroke();
  };

  const u = Math.min(w, h) * 0.24;
  drawPrism(w * 0.44, h * 0.54, u * 0.9, u * 0.9, u * 1.45, false);
  drawPrism(w * 0.62, h * 0.64, u * 0.8, u * 0.8, u * 0.72, false);
  drawPrism(w * 0.46, h * 0.7, u * 0.95, u * 0.95, u * 0.92, true);

  drawCornerTicks(ctx, w, h, 5, 4, inkRgba(isDark, 0.32));
}

function drawAlbumCSpecimen(ctx: CanvasRenderingContext2D, w: number, h: number, isDark: boolean) {
  ctx.fillStyle = isDark ? '#0e0e0e' : '#fafafa';
  ctx.fillRect(0, 0, w, h);

  const pad = 8;
  const innerW = w - pad * 2;
  const innerH = h - pad * 2;
  const wedgeH = Math.max(8, innerH * 0.24);
  const stageH = innerH - wedgeH - 4;

  // Upper viewport: diagonal spectral chromatic-bar & fine orthographic hatching
  ctx.save();
  ctx.beginPath();
  ctx.rect(pad, pad, innerW, stageH);
  ctx.clip();

  ctx.fillStyle = isDark ? '#141414' : '#f4f4f4';
  ctx.fillRect(pad, pad, innerW, stageH);

  ctx.strokeStyle = inkRgba(isDark, 0.1);
  ctx.lineWidth = 1;
  ctx.beginPath();
  for (let x = -stageH; x < innerW + stageH; x += 6) {
    ctx.moveTo(pad + x, pad + stageH);
    ctx.lineTo(pad + x + stageH * 0.55, pad);
  }
  ctx.stroke();

  // Diagonal framed monochrome & spectral chromatic bar
  ctx.save();
  ctx.translate(w * 0.5, pad + stageH * 0.5);
  ctx.rotate((-22 * Math.PI) / 180);
  const barW = innerW * 1.35;
  const barH = Math.max(4, stageH * 0.14);
  ctx.fillStyle = isDark ? '#0a0a0a' : '#ffffff';
  ctx.fillRect(-barW * 0.5, -barH * 0.5 - 3, barW, barH + 6);
  ctx.fillStyle = createSpectrumGradient(ctx, -barW * 0.35, 0, barW * 0.35, 0, isDark);
  ctx.globalAlpha = isDark ? 0.92 : 0.88;
  ctx.fillRect(-barW * 0.5, -barH * 0.5, barW, barH);
  ctx.globalAlpha = 1;
  ctx.strokeStyle = inkRgba(isDark, 0.52);
  ctx.lineWidth = 0.9;
  ctx.beginPath();
  ctx.moveTo(-barW * 0.5, -barH * 0.5 - 3);
  ctx.lineTo(barW * 0.5, -barH * 0.5 - 3);
  ctx.moveTo(-barW * 0.5, barH * 0.5 + 3);
  ctx.lineTo(barW * 0.5, barH * 0.5 + 3);
  ctx.stroke();
  ctx.restore();
  ctx.restore();

  ctx.strokeStyle = inkRgba(isDark, 0.28);
  ctx.lineWidth = 1;
  ctx.strokeRect(snap(pad), snap(pad), Math.round(innerW), Math.round(stageH));

  // Bottom 8-step logarithmic grayscale densitometer wedge
  const steps = 8;
  const wy = pad + stageH + 4;
  const cw = innerW / steps;
  for (let i = 0; i < steps; i++) {
    const t = i / (steps - 1);
    const alpha = 0.06 + t ** 1.4 * 0.84;
    ctx.fillStyle = inkRgba(isDark, alpha);
    ctx.fillRect(pad + i * cw, wy, cw + 0.5, wedgeH);
  }
  ctx.strokeStyle = inkRgba(isDark, 0.34);
  ctx.strokeRect(snap(pad), snap(wy), Math.round(innerW), Math.round(wedgeH));
}

function OpticalCanvasPlate(p: {
  variant: CanvasSpecimenVariant;
  isDark?: boolean;
  mirrored?: boolean;
  mode?: 'source' | 'encoded';
  format?: ProcessFormat;
  className?: string;
}) {
  const storeIsDark = useUiStore((s) => s.resolvedTheme) === 'dark';
  const isDark = p.isDark ?? storeIsDark;
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const { variant, mirrored = false, mode = 'encoded', format = 'AVIF' } = p;

  useEffect(() => {
    const isJsdom = typeof navigator !== 'undefined' && /jsdom/i.test(navigator.userAgent);
    if (isJsdom) return;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const draw = () => {
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return;
      let ctx: CanvasRenderingContext2D | null = null;
      try {
        ctx = canvas.getContext('2d');
      } catch {
        ctx = null;
      }
      if (!ctx) return;

      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const viewW = Math.max(1, Math.round(rect.width * dpr));
      const viewH = Math.max(1, Math.round(rect.height * dpr));
      if (canvas.width !== viewW || canvas.height !== viewH) {
        canvas.width = viewW;
        canvas.height = viewH;
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, rect.width, rect.height);

      switch (variant) {
        case 'horizon':
          drawHorizonSpecimen(ctx, rect.width, rect.height, isDark, mirrored);
          break;
        case 'chart':
          drawChartSpecimen(ctx, rect.width, rect.height, isDark, mode, format);
          break;
        case 'album-a':
          drawAlbumASpecimen(ctx, rect.width, rect.height, isDark);
          break;
        case 'album-b':
          drawAlbumBSpecimen(ctx, rect.width, rect.height, isDark);
          break;
        case 'album-c':
          drawAlbumCSpecimen(ctx, rect.width, rect.height, isDark);
          break;
      }
      canvas.dataset.drawn = 'true';
    };

    draw();
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(draw);
      ro.observe(canvas);
    } else if (typeof window !== 'undefined') {
      window.addEventListener('resize', draw, { passive: true });
    }
    return () => {
      if (ro) {
        ro.disconnect();
      } else if (typeof window !== 'undefined') {
        window.removeEventListener('resize', draw);
      }
    };
  }, [variant, isDark, mirrored, mode, format]);

  return (
    <canvas
      ref={canvasRef}
      aria-hidden="true"
      tabIndex={-1}
      data-specimen={variant}
      data-drawn="false"
      className={cn('block h-full w-full', p.className)}
      style={CANVAS_FALLBACK_STYLES[variant]}
    />
  );
}

function OpticalSpecimenCanvas(p: {
  variant: OpticalSpecimenVariant;
  isDark?: boolean;
  mirrored?: boolean;
  mode?: 'source' | 'encoded';
  format?: ProcessFormat;
  className?: string;
}) {
  if (isTileVariant(p.variant)) {
    return (
      <span
        aria-hidden="true"
        data-specimen={p.variant}
        className={cn('block h-full w-full', p.className)}
        style={TILE_SPECIMEN_STYLES[p.variant]}
      />
    );
  }
  return (
    <OpticalCanvasPlate
      variant={p.variant}
      isDark={p.isDark}
      mirrored={p.mirrored}
      mode={p.mode}
      format={p.format}
      className={p.className}
    />
  );
}

function stopClick(e: React.SyntheticEvent) {
  e.stopPropagation();
}

function useCopyFlash(text: string) {
  const [copiedText, setCopiedText] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current !== null && typeof window !== 'undefined') {
        window.clearTimeout(timerRef.current);
      }
    },
    [],
  );

  const trigger = useCallback(
    (e: React.MouseEvent<HTMLButtonElement>) => {
      e.stopPropagation();
      void copyToClipboard(text).catch(() => false);
      setCopiedText(text);
      if (typeof window !== 'undefined') {
        if (timerRef.current !== null) window.clearTimeout(timerRef.current);
        timerRef.current = window.setTimeout(() => {
          setCopiedText((prev) => (prev === text ? null : prev));
        }, COPY_FLASH_MS);
      }
    },
    [text],
  );

  return { copied: copiedText === text, trigger };
}

function MicroCopyButton({
  text,
  className,
  radiusClassName = 'rounded-inset-1',
  checkClassName = 'text-terminal-green',
}: {
  text: string;
  className?: string;
  radiusClassName?: string;
  checkClassName?: string;
}) {
  const { t } = useTranslation();
  const { copied, trigger } = useCopyFlash(text);
  const label = copied ? t('common.copied') : t('common.copy');

  return (
    <button
      type="button"
      onClick={trigger}
      aria-label={label}
      title={label}
      data-copied={copied ? 'true' : 'false'}
      className={cn(
        'hit-target text-box-trim inline-flex h-8 w-8 shrink-0 items-center justify-center text-muted-foreground transition-[background-color,color,transform] duration-150 hover:bg-muted hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        radiusClassName,
        className,
      )}
    >
      <MorphIcon
        swapped={copied}
        a={I.Copy}
        b={<I.Check className={cn('h-3 w-3 shrink-0', checkClassName)} />}
        iconClassName="h-3 w-3 shrink-0"
      />
    </button>
  );
}

export function HeroCliTerminal() {
  const [tab, setTab] = useState<CliTab>('CLI');
  const baseId = useId();
  const { origin, host } = useDemoSiteBase();
  const assetUrl = `${origin}/${DEMO_ASSET_PATH}`;
  const assetDisplay = host ? `${host}/${DEMO_ASSET_PATH}` : DEMO_ASSET_PATH;
  const uploadUrl = `${origin}/api/v2/upload`;
  const copyText =
    tab === 'CLI'
      ? 'omi upload ./alpine.png --avif'
      : tab === 'cURL'
        ? [
            `curl -X POST ${uploadUrl} \\`,
            '  -H "Authorization: Bearer ••••" \\',
            '  -F "file=@./alpine.png"',
          ].join('\n')
        : JSON.stringify({ ok: true, format: 'avif', url: assetUrl }, null, 2);

  return (
    <div className="vercel-card w-full min-w-0 overflow-hidden rounded-card bg-card/90 text-foreground backdrop-blur-md">
      <div className="flex items-center justify-between gap-2 border-b border-border bg-background/60 p-1 pl-3">
        <div className="flex min-w-0 items-center gap-2">
          <PrismMark size={12} className="text-foreground" />
          <div role="tablist" aria-label="CLI" className="gap-bridge-row flex items-center gap-1">
            {CLI_TABS.map((item) => {
              const active = tab === item;
              return (
                <button
                  key={item}
                  id={`${baseId}-tab-${item}`}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  aria-controls={`${baseId}-panel-${item}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    setTab(item);
                  }}
                  className={cn(
                    'hit-target text-box-trim inline-flex items-center justify-center rounded-inset-1 px-2 py-1 font-mono text-xs leading-none transition-[background-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                    active
                      ? 'bg-primary text-primary-foreground'
                      : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                  )}
                >
                  {item}
                </button>
              );
            })}
          </div>
        </div>
        <MicroCopyButton text={copyText} radiusClassName="rounded-inset-1" />
      </div>

      <div className="type-vercel-code min-h-[128px] overflow-x-auto px-4 py-4">
        <div
          key={tab}
          id={`${baseId}-panel-${tab}`}
          role="tabpanel"
          aria-labelledby={`${baseId}-tab-${tab}`}
          className="animate-omi-enter space-y-1"
        >
          {tab === 'CLI' && (
            <>
              <div className="flex items-center gap-2 whitespace-nowrap text-foreground">
                <span className="text-muted-foreground select-none" aria-hidden="true">
                  $
                </span>
                <span>omi upload ./alpine.png --avif</span>
              </div>
              <div className="flex items-center gap-2 whitespace-nowrap text-secondary-foreground">
                <span className="text-terminal-green" aria-hidden="true">
                  ✓
                </span>
                <span>sha256 deduplicated</span>
              </div>
              <div className="flex items-center gap-2 whitespace-nowrap text-secondary-foreground tabular-nums">
                <span className="text-terminal-green" aria-hidden="true">
                  ✓
                </span>
                <span>4.2 MB → 180 KB</span>
                <span className="text-terminal-green">(-95.7%)</span>
              </div>
              <div className="flex items-center gap-2 whitespace-nowrap text-foreground">
                <span className="text-terminal-green" aria-hidden="true">
                  ✓
                </span>
                <span>{assetUrl}</span>
              </div>
            </>
          )}

          {tab === 'cURL' && (
            <>
              <div className="flex items-center gap-2 whitespace-nowrap text-foreground">
                <span className="text-muted-foreground select-none" aria-hidden="true">
                  $
                </span>
                <span>{`curl -X POST ${uploadUrl}`}</span>
              </div>
              <div className="whitespace-pre text-secondary-foreground">
                {'  -H "Authorization: Bearer ••••"'}
              </div>
              <div className="whitespace-pre text-secondary-foreground">
                {'  -F "file=@./alpine.png"'}
              </div>
              <div className="flex items-center gap-2 whitespace-nowrap text-foreground tabular-nums">
                <span className="text-terminal-green" aria-hidden="true">
                  ✓
                </span>
                <span>{`200 OK · ${assetDisplay}`}</span>
              </div>
            </>
          )}

          {tab === 'V2' && (
            <>
              <div className="text-muted-foreground">{'{'}</div>
              <div className="whitespace-pre text-secondary-foreground">{'  "ok": true,'}</div>
              <div className="whitespace-pre text-secondary-foreground">
                {'  "format": "avif",'}
              </div>
              <div className="whitespace-pre text-foreground">{`  "url": "${assetUrl}"`}</div>
              <div className="text-muted-foreground">{'}'}</div>
              <div className="mt-2 flex items-center justify-between gap-2 border-t border-border pt-2 tabular-nums">
                <span className="text-box-trim inline-flex items-center gap-1 text-terminal-green">
                  <span aria-hidden="true">✓</span>
                  <span>200 OK</span>
                </span>
                <span className="type-vercel-mono text-box-trim text-muted-foreground">V2</span>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}

export function SyncLinkShowcaseWidget() {
  const isDark = useUiStore((s) => s.resolvedTheme) === 'dark';
  const [format, setFormat] = useState<LinkTab>('URL');
  const [exifOn, setExifOn] = useState(true);
  const baseId = useId();
  const { origin } = useDemoSiteBase();
  const assetUrl = `${origin}/${DEMO_ASSET_PATH}`;
  const linkOutput =
    format === 'URL'
      ? assetUrl
      : format === 'MD'
        ? `![alpine](${assetUrl})`
        : format === 'HTML'
          ? `<img src="${assetUrl}" />`
          : `[img]${assetUrl}[/img]`;

  return (
    <div className="mt-auto flex h-full w-full min-w-0 flex-col justify-between rounded-card border border-border bg-background p-3 sm:p-4">
      <div className="grid flex-1 grid-cols-[minmax(0,1fr)_auto_6rem] items-end gap-2 sm:grid-cols-[minmax(0,1fr)_auto_8rem]">
        <div className="min-w-0 overflow-hidden rounded-inset-2 border border-border bg-card">
          <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-1">
            <span className="flex items-center gap-1" aria-hidden="true">
              <span className="h-1 w-1 rounded-full bg-border-strong" />
              <span className="h-1 w-1 rounded-full bg-border-strong" />
              <span className="h-1 w-1 rounded-full bg-border-strong" />
            </span>
            <span className="text-box-trim truncate font-mono text-xs text-muted-foreground">
              alpine.avif
            </span>
            <span className="h-1 w-1 shrink-0 rounded-full bg-terminal-green" aria-hidden="true" />
          </div>
          <div className="p-2">
            <div className="relative aspect-[16/10] w-full overflow-hidden rounded-inset-2 border border-border bg-muted">
              <OpticalSpecimenCanvas variant="horizon" isDark={isDark} />
              <span
                aria-hidden={!exifOn}
                className={cn(
                  'text-box-trim pointer-events-none absolute bottom-2 left-2 rounded-inset-2 border border-border bg-background/90 px-2 py-1 font-mono text-xs leading-none tabular-nums text-foreground transition-[opacity,transform] duration-200',
                  exifOn ? 'translate-y-0 opacity-100' : 'translate-y-1 opacity-0',
                )}
              >
                EXIF · f/2.8
              </span>
            </div>
          </div>
        </div>

        <div className="flex items-center self-center" aria-hidden="true">
          <div className="relative h-px w-4 overflow-hidden bg-border-strong sm:w-6">
            <div className="animate-vercel-pulse-x absolute inset-0">
              <span className="block h-px w-3 bg-terminal-green" />
            </div>
          </div>
        </div>

        <div className="min-w-0 overflow-hidden rounded-inset-2 border border-border bg-card">
          <div className="flex items-center justify-center border-b border-border py-1">
            <span className="h-1 w-6 rounded-full bg-border-strong" aria-hidden="true" />
          </div>
          <div className="space-y-2 p-2">
            <div className="aspect-[16/10] w-full overflow-hidden rounded-inset-2 border border-border bg-muted/60">
              <OpticalSpecimenCanvas variant="horizon" isDark={isDark} mirrored />
            </div>
            <div className="flex items-center justify-between gap-1 rounded-inset-2 border border-border bg-background px-1 py-1">
              <span className="inline-flex items-center gap-1">
                <span
                  className="h-1 w-1 shrink-0 rounded-full bg-terminal-green"
                  aria-hidden="true"
                />
                <span className="text-box-trim font-mono text-xs leading-none text-foreground">
                  {format}
                </span>
              </span>
              <I.Check className="h-3 w-3 shrink-0 text-terminal-green" aria-hidden="true" />
            </div>
            <div className="space-y-1" aria-hidden="true">
              <div className="h-1 w-full rounded-full bg-muted" />
              <div className="h-1 w-2/3 rounded-full bg-muted" />
            </div>
          </div>
        </div>
      </div>

      <div className="mt-3 space-y-2 rounded-inset-2 border border-border bg-card p-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div role="tablist" aria-label="URL" className="gap-bridge-row flex items-center gap-1">
            {LINK_TABS.map((item) => {
              const active = format === item;
              return (
                <button
                  key={item}
                  id={`${baseId}-tab-${item}`}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  aria-controls={`${baseId}-panel`}
                  onClick={(e) => {
                    e.stopPropagation();
                    setFormat(item);
                  }}
                  className={cn(
                    'hit-target type-vercel-mono text-box-trim inline-flex items-center justify-center rounded-inset-2 px-2 py-1 transition-[background-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                    active
                      ? 'bg-primary text-primary-foreground'
                      : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                  )}
                >
                  {item}
                </button>
              );
            })}
          </div>
          <div className="gap-bridge-row flex items-center gap-1">
            <button
              type="button"
              aria-pressed={exifOn}
              onClick={(e) => {
                e.stopPropagation();
                setExifOn((v) => !v);
              }}
              className="hit-target type-vercel-mono text-box-trim inline-flex items-center justify-center gap-1 rounded-inset-2 border border-border bg-background px-2 py-1 text-foreground transition-[border-color,color,transform] duration-150 hover:border-border-strong active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <span className={exifOn ? 'text-terminal-green' : 'text-muted-foreground'}>
                {exifOn ? '✓' : '−'}
              </span>
              <span>EXIF</span>
            </button>
            <span className="type-vercel-mono text-box-trim inline-flex h-8 items-center rounded-inset-2 border border-border bg-muted px-2 text-muted-foreground">
              AVIF
            </span>
          </div>
        </div>

        <div
          id={`${baseId}-panel`}
          role="tabpanel"
          aria-labelledby={`${baseId}-tab-${format}`}
          className="flex items-center gap-2 rounded-inset-2 border border-border bg-background py-1 pr-1 pl-3"
        >
          <code className="type-vercel-code min-w-0 flex-1 truncate text-foreground">
            {linkOutput}
          </code>
          <MicroCopyButton text={linkOutput} radiusClassName="rounded-inset-2" />
        </div>
      </div>
    </div>
  );
}

export function AlbumShareShowcaseWidget() {
  const { t } = useTranslation();
  const isDark = useUiStore((s) => s.resolvedTheme) === 'dark';
  const [isPrivate, setIsPrivate] = useState(true);
  const [expiry, setExpiry] = useState<ExpiryOption>('7d');
  const { origin } = useDemoSiteBase();
  const shareUrl = `${origin}/${DEMO_SHARE_PATH}`;

  const visibilityLabel = isPrivate ? t('common.private') : t('common.public');

  const togglePrivate = (e: React.MouseEvent<HTMLButtonElement>) => {
    e.stopPropagation();
    setIsPrivate((v) => !v);
  };

  return (
    <div className="mt-auto flex h-full w-full min-w-0 flex-col justify-between rounded-card border border-border bg-background p-3 sm:p-4">
      <div className="grid flex-1 grid-cols-1 items-stretch gap-3 sm:grid-cols-12">
        <div className="flex flex-col gap-2 rounded-inset-2 border border-border bg-card p-2 sm:col-span-7">
          <div className="grid flex-1 grid-cols-2 gap-2">
            {ALBUM_PLATES.map((variant) => (
              <div
                key={variant}
                className="relative aspect-[4/3] overflow-hidden rounded-inset-2 border border-border bg-muted"
              >
                <OpticalSpecimenCanvas variant={variant} isDark={isDark} />
              </div>
            ))}
            <div className="relative flex aspect-[4/3] items-center justify-center overflow-hidden rounded-inset-2 border border-border bg-background text-muted-foreground">
              <span
                aria-hidden="true"
                className="pointer-events-none absolute inset-3 border border-border-strong/50"
              />
              <span
                aria-hidden="true"
                className="pointer-events-none absolute h-8 w-8 rounded-full border border-border-strong/45"
              />
              <span className="text-box-trim relative font-mono text-xs font-medium tabular-nums text-foreground">
                +21
              </span>
            </div>
          </div>
          <div className="flex items-center justify-between gap-2 px-1 tabular-nums">
            <span className="type-vercel-mono text-box-trim text-muted-foreground">03 / 24</span>
            <span className="type-vercel-mono text-box-trim text-muted-foreground">{expiry}</span>
          </div>
        </div>

        <div className="flex flex-col justify-between gap-3 rounded-inset-2 border border-border bg-card p-3 sm:col-span-5">
          <div className="flex items-center justify-between gap-2 border-b border-border pb-3">
            <span className="inline-flex items-center gap-2 text-foreground">
              <MorphIcon
                swapped={isPrivate}
                a={I.Globe}
                b={I.Lock}
                iconClassName="h-4 w-4 shrink-0"
              />
              <span
                className={cn(
                  'text-box-trim font-mono text-xs tabular-nums transition-colors duration-150',
                  isPrivate ? 'text-muted-foreground' : 'text-terminal-green',
                )}
              >
                {isPrivate ? '••••' : '200 OK'}
              </span>
            </span>
            <button
              type="button"
              role="switch"
              aria-checked={isPrivate}
              aria-label={visibilityLabel}
              onClick={togglePrivate}
              className="hit-target inline-flex h-8 w-10 shrink-0 items-center justify-center rounded-full transition-transform duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <span
                className={cn(
                  'inline-flex h-6 w-10 items-center rounded-full p-1 ring-1 ring-inset transition-colors duration-150',
                  isPrivate ? 'bg-primary ring-primary' : 'bg-muted ring-border-strong',
                )}
              >
                <span
                  className={cn(
                    'block h-4 w-4 rounded-full transition-transform duration-200',
                    isPrivate
                      ? 'translate-x-4 bg-primary-foreground'
                      : 'translate-x-0 bg-foreground',
                  )}
                />
              </span>
            </button>
          </div>

          <button
            type="button"
            onClick={togglePrivate}
            aria-pressed={isPrivate}
            aria-label="••••••"
            className="hit-target flex w-full items-center justify-between gap-2 rounded-inset-2 border border-border bg-background px-3 py-2 transition-[border-color,transform] duration-150 hover:border-border-strong active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <MorphIcon
              swapped={!isPrivate}
              a={I.Lock}
              b={I.LockOpen}
              iconClassName="h-3 w-3 shrink-0"
              className={isPrivate ? 'text-foreground' : 'text-muted-foreground'}
            />
            <span
              className={cn(
                'type-vercel-code text-box-trim tracking-widest transition-opacity duration-200',
                isPrivate ? 'text-foreground opacity-100' : 'text-muted-foreground opacity-35',
              )}
            >
              ••••••
            </span>
          </button>

          <fieldset
            aria-label="24h / 7d / 30d"
            className="gap-bridge-row m-0 grid grid-cols-3 gap-1 border-0 p-0"
          >
            {EXPIRY_OPTIONS.map((opt) => {
              const active = expiry === opt;
              return (
                <button
                  key={opt}
                  type="button"
                  aria-pressed={active}
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpiry(opt);
                  }}
                  className={cn(
                    'hit-target text-box-trim inline-flex items-center justify-center rounded-inset-2 border py-1 font-mono text-xs tabular-nums transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                    active
                      ? 'border-primary bg-primary text-primary-foreground'
                      : 'border-border bg-background text-muted-foreground hover:border-border-strong hover:text-foreground',
                  )}
                >
                  {opt}
                </button>
              );
            })}
          </fieldset>

          <div className="flex items-center justify-between gap-2 rounded-inset-2 border border-border bg-background py-1 pr-1 pl-3">
            <span className="inline-flex min-w-0 items-center gap-2">
              <I.Link2 className="h-3 w-3 shrink-0 text-muted-foreground" aria-hidden="true" />
              <code className="type-vercel-code truncate text-foreground">{DEMO_SHARE_PATH}</code>
            </span>
            <MicroCopyButton text={shareUrl} radiusClassName="rounded-inset-2" />
          </div>
        </div>
      </div>
    </div>
  );
}

function UploadDedupWidget() {
  const [merged, setMerged] = useState(false);

  return (
    <button
      type="button"
      aria-pressed={merged}
      aria-label="SHA-256"
      onClick={(e) => {
        e.stopPropagation();
        setMerged((v) => !v);
      }}
      className="mt-auto flex min-h-[180px] w-full flex-col justify-between gap-3 rounded-card border border-dashed border-border-strong bg-background p-4 text-left transition-[border-color,transform] duration-150 hover:border-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      <span className="flex w-full items-center justify-between gap-2 tabular-nums">
        <span className="type-vercel-mono text-box-trim inline-flex items-center gap-2 text-muted-foreground">
          <I.Upload className="h-3 w-3 shrink-0" aria-hidden="true" />
          <span>SHA-256</span>
        </span>
        <span
          className={cn(
            'type-vercel-mono text-box-trim transition-colors duration-150',
            merged ? 'text-terminal-green' : 'text-muted-foreground',
          )}
        >
          {merged ? '✓ 1×' : '2× → 1×'}
        </span>
      </span>

      <span className="relative flex w-full flex-1 items-center justify-center overflow-hidden py-2">
        <span className="flex items-center gap-2">
          <span
            className={cn(
              'text-box-trim rounded-inset-2 border border-border bg-card px-3 py-2 font-mono text-xs tabular-nums text-foreground transition-[transform,opacity] duration-200',
              merged ? 'translate-x-12 scale-90 opacity-0' : 'translate-x-0 scale-100 opacity-100',
            )}
          >
            a9f3…4c
          </span>
          <span
            aria-hidden="true"
            className={cn(
              'font-mono text-xs text-muted-foreground transition-[transform,opacity] duration-200',
              merged ? 'scale-75 opacity-0' : 'scale-100 opacity-100',
            )}
          >
            +
          </span>
          <span
            className={cn(
              'text-box-trim rounded-inset-2 border border-border bg-card px-3 py-2 font-mono text-xs tabular-nums text-foreground transition-[transform,opacity] duration-200',
              merged ? '-translate-x-12 scale-90 opacity-0' : 'translate-x-0 scale-100 opacity-100',
            )}
          >
            a9f3…4c
          </span>
        </span>

        <span
          aria-hidden={!merged}
          className={cn(
            'text-box-trim pointer-events-none absolute inline-flex items-center gap-2 rounded-inset-2 border border-border-strong bg-card px-3 py-2 font-mono text-xs tabular-nums text-foreground transition-[transform,opacity] duration-200',
            merged ? 'scale-100 opacity-100' : 'scale-95 opacity-0',
          )}
        >
          <span className="text-terminal-green">✓</span>
          <span>a9f3…4c ·</span>
          <span className="text-terminal-green">1×</span>
        </span>
      </span>

      <span className="flex w-full items-center justify-between border-t border-border pt-2 font-mono text-xs tabular-nums text-muted-foreground">
        <span>4.2 MB</span>
        <span className={cn('transition-colors duration-150', merged && 'text-terminal-green')}>
          {merged ? '−4.2 MB' : '8.4 MB'}
        </span>
      </span>
    </button>
  );
}

function ProcessCompareWidget() {
  const isDark = useUiStore((s) => s.resolvedTheme) === 'dark';
  const [format, setFormat] = useState<ProcessFormat>('AVIF');
  const [split, setSplit] = useState(52);
  const [watermark, setWatermark] = useState(false);
  const baseId = useId();
  const meta = PROCESS_META[format];

  return (
    <div className="mt-auto flex min-h-[180px] w-full flex-col gap-3 rounded-card border border-border bg-background p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div role="tablist" aria-label="AVIF" className="gap-bridge-row flex items-center gap-1">
          {PROCESS_FORMATS.map((item) => {
            const active = format === item;
            return (
              <button
                key={item}
                id={`${baseId}-tab-${item}`}
                type="button"
                role="tab"
                aria-selected={active}
                aria-controls={`${baseId}-panel`}
                onClick={(e) => {
                  e.stopPropagation();
                  setFormat(item);
                }}
                className={cn(
                  'hit-target text-box-trim inline-flex items-center justify-center rounded-inset-2 px-2 py-1 font-mono text-xs leading-none transition-[background-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                  active
                    ? 'bg-primary text-primary-foreground'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                )}
              >
                {item}
              </button>
            );
          })}
        </div>

        <div className="flex items-center gap-2 font-mono text-xs tabular-nums">
          <span className="text-muted-foreground">{meta.size}</span>
          {meta.delta !== null && <span className="text-terminal-green">{meta.delta}</span>}
          <button
            type="button"
            aria-pressed={watermark}
            aria-label="©"
            onClick={(e) => {
              e.stopPropagation();
              setWatermark((v) => !v);
            }}
            className={cn(
              'hit-target text-box-trim inline-flex h-8 w-8 items-center justify-center rounded-inset-2 border font-mono text-xs transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
              watermark
                ? 'border-primary bg-primary text-primary-foreground'
                : 'border-border bg-card text-muted-foreground hover:border-border-strong hover:text-foreground',
            )}
          >
            ©
          </button>
        </div>
      </div>

      <div
        id={`${baseId}-panel`}
        role="tabpanel"
        aria-labelledby={`${baseId}-tab-${format}`}
        className="relative h-28 w-full select-none overflow-hidden rounded-inset-2 border border-border bg-card focus-within:ring-2 focus-within:ring-ring"
      >
        <OpticalSpecimenCanvas variant="chart" mode="encoded" format={format} isDark={isDark} />
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0"
          style={{ clipPath: `inset(0 ${100 - split}% 0 0)` }}
        >
          <OpticalSpecimenCanvas variant="chart" mode="source" format={format} isDark={isDark} />
        </div>

        <div
          aria-hidden={!watermark}
          className={cn(
            'pointer-events-none absolute inset-0 flex items-end justify-end p-2 transition-opacity duration-200',
            watermark ? 'opacity-100' : 'opacity-0',
          )}
          style={{ clipPath: `inset(0 0 0 ${split}%)` }}
        >
          <span className="type-vercel-mono text-box-trim inline-flex items-center gap-1 rounded-inset-2 border border-border bg-background/85 px-2 py-1 text-foreground">
            <PrismMark size={12} className="text-foreground" />
            <span>©</span>
          </span>
        </div>

        <span
          aria-hidden="true"
          className="text-box-trim pointer-events-none absolute top-2 left-2 rounded-inset-2 border border-border bg-background/90 px-2 py-1 font-mono text-xs leading-none text-muted-foreground"
        >
          PNG
        </span>
        <span
          aria-hidden="true"
          className="text-box-trim pointer-events-none absolute top-2 right-2 rounded-inset-2 border border-border bg-background/90 px-2 py-1 font-mono text-xs leading-none text-foreground"
        >
          {format}
        </span>

        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0"
          style={{ transform: `translate3d(${split - 50}%, 0, 0)` }}
        >
          <div className="absolute inset-y-0 left-1/2 w-px bg-foreground" />
          <div className="absolute top-1/2 left-1/2 h-6 w-2 -translate-x-1/2 -translate-y-1/2 rounded-inset-2 border border-background bg-foreground" />
        </div>

        <input
          type="range"
          min={10}
          max={90}
          value={split}
          aria-label={`PNG / ${format}`}
          onClick={stopClick}
          onChange={(e) => setSplit(Number(e.target.value))}
          className="absolute inset-0 h-full w-full cursor-ew-resize opacity-0"
        />
      </div>
    </div>
  );
}

function StorageRoutingWidget() {
  const [active, setActive] = useState<StorageNode>('S3');
  const activeIdx = STORAGE_NODES.indexOf(active);
  const spanLo = Math.min(activeIdx, STORAGE_HUB_INDEX);
  const spanHi = Math.max(activeIdx, STORAGE_HUB_INDEX);

  return (
    <div className="mt-auto flex min-h-[176px] w-full flex-col justify-between gap-2 rounded-card border border-border bg-background p-3 sm:p-4">
      <div className="grid grid-cols-3 items-center gap-2">
        <span className="type-vercel-mono text-box-trim tabular-nums text-muted-foreground">
          7×
        </span>
        <div className="flex justify-center">
          <span className="relative inline-flex h-9 w-9 items-center justify-center rounded-inset-2 border border-border-strong bg-card text-foreground">
            <PrismMark size={14} />
            <span
              className="absolute top-1 right-1 h-1 w-1 rounded-full bg-terminal-green"
              aria-hidden="true"
            />
          </span>
        </div>
        <div className="flex justify-end">
          <span className="text-box-trim inline-flex items-center gap-1 rounded-inset-2 border border-border bg-card px-2 py-1 font-mono text-xs text-foreground">
            <span className="h-1 w-1 rounded-full bg-terminal-green" aria-hidden="true" />
            <span>{active}</span>
          </span>
        </div>
      </div>

      {/* Pure-CSS 1px orthogonal routing bus aligned strictly to the 7-column node grid */}
      <div className="relative hidden h-12 w-full sm:block" aria-hidden="true">
        <div className="grid h-full grid-cols-7 gap-2">
          {STORAGE_NODES.map((node, idx) => {
            const isNodeActive = idx === activeIdx;
            const isHub = idx === STORAGE_HUB_INDEX;
            const leftActive = idx > spanLo && idx <= spanHi;
            const rightActive = idx >= spanLo && idx < spanHi;
            return (
              <div key={node} className="relative h-full">
                {isHub && (
                  <span className="absolute top-0 left-1/2 h-5 w-px -translate-x-1/2 bg-foreground" />
                )}
                {idx > 0 && (
                  <span
                    className={cn(
                      'absolute top-5 right-1/2 -left-1 h-px transition-colors duration-150',
                      leftActive ? 'bg-foreground' : 'bg-border-strong',
                    )}
                  />
                )}
                {idx < STORAGE_NODES.length - 1 && (
                  <span
                    className={cn(
                      'absolute top-5 -right-1 left-1/2 h-px transition-colors duration-150',
                      rightActive ? 'bg-foreground' : 'bg-border-strong',
                    )}
                  />
                )}
                <span
                  className={cn(
                    'absolute top-5 bottom-0 left-1/2 w-px -translate-x-1/2 transition-colors duration-150',
                    isNodeActive ? 'bg-foreground' : 'bg-border-strong',
                  )}
                />
                {isNodeActive && (
                  <span className="absolute top-5 left-1/2 h-1 w-1 -translate-x-1/2 -translate-y-1/2 rounded-full bg-terminal-green" />
                )}
              </div>
            );
          })}
        </div>
        <div
          className="pointer-events-none absolute top-5 h-px overflow-hidden"
          style={{ left: 'calc((100% - 3rem) / 14)', right: 'calc((100% - 3rem) / 14)' }}
        >
          <div className="animate-vercel-pulse-x absolute inset-0">
            <span className="block h-px w-8 bg-terminal-green" />
          </div>
        </div>
      </div>

      <div className="gap-bridge-row grid grid-cols-4 gap-2 sm:grid-cols-7">
        {STORAGE_NODES.map((node) => {
          const isActive = active === node;
          return (
            <button
              key={node}
              type="button"
              aria-pressed={isActive}
              onMouseEnter={() => setActive(node)}
              onFocus={() => setActive(node)}
              onClick={(e) => {
                e.stopPropagation();
                setActive(node);
              }}
              className={cn(
                'hit-target text-box-trim flex min-h-8 items-center justify-center gap-1 rounded-inset-2 border px-1 py-2 font-mono text-xs leading-none transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                isActive
                  ? 'border-foreground bg-card text-foreground'
                  : 'border-border bg-background text-muted-foreground hover:border-border-strong hover:text-foreground',
              )}
            >
              <span
                className={cn(
                  'h-2 w-2 shrink-0 rounded-full transition-colors duration-150',
                  isActive ? 'bg-terminal-green' : 'bg-border-strong',
                )}
                aria-hidden="true"
              />
              <span className="truncate">{node}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

function ApiInvertedWidget() {
  const [method, setMethod] = useState<ApiMethod>('POST');
  const baseId = useId();
  const { origin } = useDemoSiteBase();
  const endpoint = API_ENDPOINTS[method];
  const endpointCopy = origin ? `${endpoint.method} ${origin}${endpoint.path}` : endpoint.copy;

  return (
    <div className="mt-auto flex min-h-[176px] w-full min-w-0 flex-col overflow-hidden rounded-inset-2 border border-[color:var(--inv-border,var(--border))] bg-[var(--inv-surface,var(--card))] text-[color:var(--inv-fg,var(--foreground))]">
      <div className="flex items-center justify-between gap-2 border-b border-[color:var(--inv-border,var(--border))] p-2">
        <div role="tablist" aria-label="V2" className="gap-bridge-row flex items-center gap-1">
          {API_METHODS.map((item) => {
            const active = method === item;
            return (
              <button
                key={item}
                id={`${baseId}-tab-${item}`}
                type="button"
                role="tab"
                aria-selected={active}
                aria-controls={`${baseId}-panel`}
                onClick={(e) => {
                  e.stopPropagation();
                  setMethod(item);
                }}
                className={cn(
                  'hit-target type-vercel-mono text-box-trim inline-flex items-center justify-center rounded-inset-2 px-2 py-1 transition-[background-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--inv-fg,var(--ring))]',
                  active
                    ? 'bg-[var(--inv-fg,var(--foreground))] text-[color:var(--inv-surface,var(--background))]'
                    : 'text-[color:var(--inv-muted,var(--muted-foreground))] hover:text-[color:var(--inv-fg,var(--foreground))]',
                )}
              >
                {item}
              </button>
            );
          })}
        </div>

        <div className="flex items-center gap-2">
          <span className="text-box-trim inline-flex items-center gap-1 rounded-inset-2 border border-[color:var(--inv-border,var(--border))] px-2 py-1 font-mono text-xs leading-none tabular-nums text-[color:var(--inv-green,var(--color-terminal-green))]">
            <span
              className="h-1 w-1 rounded-full bg-[var(--inv-green,var(--color-terminal-green))]"
              aria-hidden="true"
            />
            <span>200 OK</span>
          </span>
          <MicroCopyButton
            text={endpointCopy}
            radiusClassName="rounded-inset-2"
            className="text-[color:var(--inv-muted,var(--muted-foreground))] hover:bg-[var(--inv-border,var(--muted))] hover:text-[color:var(--inv-fg,var(--foreground))]"
            checkClassName="text-[color:var(--inv-green,var(--color-terminal-green))]"
          />
        </div>
      </div>

      <div
        id={`${baseId}-panel`}
        role="tabpanel"
        aria-labelledby={`${baseId}-tab-${method}`}
        className="type-vercel-code flex flex-1 flex-col gap-2 overflow-x-auto px-3 py-3"
      >
        <div className="flex items-center gap-2 whitespace-nowrap">
          <span className="text-[color:var(--inv-green,var(--color-terminal-green))]">
            {endpoint.method}
          </span>
          <span className="text-[color:var(--inv-fg,var(--foreground))]">{endpoint.path}</span>
        </div>
        <div className="truncate text-[color:var(--inv-muted,var(--muted-foreground))]">
          Bearer ••••••••••
        </div>
        <div className="whitespace-nowrap border-t border-[color:var(--inv-border,var(--border))] pt-2 text-[color:var(--inv-fg,var(--foreground))]">
          {endpoint.body}
        </div>
      </div>
    </div>
  );
}

function ManageBatchWidget() {
  const [selected, setSelected] = useState<ReadonlySet<ManageTileId>>(
    () => new Set<ManageTileId>(['01', '03']),
  );

  const toggle = (id: ManageTileId) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <div className="mt-auto flex min-h-[144px] w-full flex-col justify-between gap-2 rounded-card border border-border bg-background p-3">
      <div className="gap-bridge-row grid grid-cols-2 gap-2">
        {MANAGE_TILES.map((tile) => {
          const isSel = selected.has(tile.id);
          return (
            <button
              key={tile.id}
              type="button"
              aria-pressed={isSel}
              aria-label={tile.id}
              onClick={(e) => {
                e.stopPropagation();
                toggle(tile.id);
              }}
              className={cn(
                'hit-target flex h-10 items-center justify-between gap-2 rounded-inset-2 border px-2 transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                isSel
                  ? 'border-foreground bg-card text-foreground'
                  : 'border-border bg-muted/50 text-muted-foreground hover:border-border-strong hover:text-foreground',
              )}
            >
              <span className="h-5 w-7 shrink-0 overflow-hidden rounded-inset-2 border border-border-strong/50">
                <OpticalSpecimenCanvas variant={tile.variant} />
              </span>
              <span
                className={cn(
                  'inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-inset-2 border transition-colors duration-150',
                  isSel
                    ? 'border-primary bg-primary text-primary-foreground'
                    : 'border-border-strong bg-background',
                )}
              >
                <I.Check
                  aria-hidden="true"
                  className={cn(
                    'h-3 w-3 transition-[opacity,transform] duration-150',
                    isSel ? 'scale-100 opacity-100' : 'scale-75 opacity-0',
                  )}
                />
              </span>
            </button>
          );
        })}
      </div>

      <div className="flex items-center justify-between gap-1 border-t border-border pt-2 font-mono text-xs tracking-[-0.03em] tabular-nums">
        <span className="min-w-0 truncate text-muted-foreground">f/2.8 · 1/500 · ISO 100</span>
        <span className="shrink-0 text-foreground">{selected.size}/4</span>
      </div>
    </div>
  );
}

function AlbumStackWidget() {
  const { t } = useTranslation();
  const [activeIdx, setActiveIdx] = useState(0);
  const [locks, setLocks] = useState<Record<string, boolean>>(() =>
    Object.fromEntries(INITIAL_ALBUMS.map((a) => [a.id, a.locked])),
  );

  const active = INITIAL_ALBUMS[activeIdx] ?? INITIAL_ALBUMS[0];
  const isLocked = locks[active.id] ?? active.locked;

  return (
    <div className="mt-auto flex min-h-[144px] w-full flex-col justify-between gap-2 rounded-card border border-border bg-background p-3">
      <div className="gap-bridge-row flex items-center gap-1">
        {INITIAL_ALBUMS.map((folder, idx) => {
          const isActive = idx === activeIdx;
          return (
            <button
              key={folder.id}
              type="button"
              aria-pressed={isActive}
              onClick={(e) => {
                e.stopPropagation();
                setActiveIdx(idx);
              }}
              className={cn(
                'hit-target text-box-trim inline-flex items-center justify-center rounded-inset-2 border px-2 py-1 font-mono text-xs leading-none tabular-nums transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                isActive
                  ? 'border-primary bg-primary text-primary-foreground'
                  : 'border-border bg-card text-muted-foreground hover:border-border-strong hover:text-foreground',
              )}
            >
              {folder.count}
            </button>
          );
        })}
      </div>

      <div className="flex flex-1 flex-col pt-1">
        <div
          aria-hidden="true"
          className="mx-2 h-2 rounded-inset-2 border border-b-0 border-border bg-muted/70"
        />
        <div className="flex flex-1 items-center justify-between gap-2 rounded-inset-2 border border-border-strong bg-card px-2 py-2">
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              setActiveIdx((i) => (i + 1) % INITIAL_ALBUMS.length);
            }}
            aria-label={`${active.id} · ${active.count}`}
            className="hit-target text-box-trim inline-flex min-h-8 min-w-0 flex-1 items-center gap-2 rounded-inset-2 px-1 py-1 text-left font-mono text-xs tabular-nums text-foreground transition-[background-color,transform] duration-150 hover:bg-muted active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <I.FolderOpen className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
            <span>{active.id}</span>
            <span className="text-muted-foreground">· {active.count}</span>
          </button>
          <button
            type="button"
            aria-pressed={isLocked}
            aria-label={isLocked ? t('common.private') : t('common.public')}
            onClick={(e) => {
              e.stopPropagation();
              setLocks((prev) => ({ ...prev, [active.id]: !isLocked }));
            }}
            className="hit-target inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-inset-2 border border-border bg-background text-foreground transition-[border-color,transform] duration-150 hover:border-border-strong active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <MorphIcon swapped={isLocked} a={I.Globe} b={I.Lock} iconClassName="h-3 w-3 shrink-0" />
          </button>
        </div>
      </div>
    </div>
  );
}

function ShareLinkWidget() {
  const [expiry, setExpiry] = useState<ShortExpiryOption>('24h');
  const { origin } = useDemoSiteBase();
  const shareUrl = `${origin}/${DEMO_SHARE_PATH}`;

  return (
    <div className="mt-auto flex min-h-[144px] w-full flex-col justify-between gap-3 rounded-card border border-border bg-background p-3">
      <div className="flex items-center justify-between gap-2 rounded-full border border-border-strong bg-card py-1 pr-1 pl-3">
        <span className="inline-flex min-w-0 items-center gap-2">
          <I.Link2 className="h-3 w-3 shrink-0 text-muted-foreground" aria-hidden="true" />
          <code className="type-vercel-code truncate text-foreground">{DEMO_SHARE_PATH}</code>
        </span>
        <MicroCopyButton text={shareUrl} radiusClassName="rounded-full" />
      </div>

      <div className="flex items-center justify-between gap-2 border-t border-border pt-2">
        <span className="type-vercel-mono text-box-trim inline-flex items-center gap-1 text-muted-foreground">
          <I.Clock className="h-3 w-3 shrink-0" aria-hidden="true" />
          <span>TTL</span>
        </span>
        <div className="gap-bridge-row inline-flex items-center gap-1">
          {SHORT_EXPIRY_OPTIONS.map((opt) => {
            const active = expiry === opt;
            return (
              <button
                key={opt}
                type="button"
                aria-pressed={active}
                onClick={(e) => {
                  e.stopPropagation();
                  setExpiry(opt);
                }}
                className={cn(
                  'hit-target text-box-trim inline-flex items-center justify-center rounded-inset-2 px-2 py-1 font-mono text-xs leading-none tabular-nums transition-[background-color,color,transform] duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                  active
                    ? 'bg-primary text-primary-foreground'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                )}
              >
                {opt}
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function ScanViewportWidget() {
  const [quarantined, setQuarantined] = useState(false);

  return (
    <button
      type="button"
      aria-pressed={quarantined}
      aria-label={quarantined ? '451' : '200 OK'}
      onClick={(e) => {
        e.stopPropagation();
        setQuarantined((v) => !v);
      }}
      className="mt-auto flex min-h-[144px] w-full flex-col justify-between gap-2 rounded-card border border-border bg-background p-3 text-left transition-[border-color,transform] duration-150 hover:border-border-strong active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      <span className="relative flex min-h-20 w-full flex-1 items-center justify-center overflow-hidden rounded-inset-2 border border-border bg-card">
        {/* Pure-CSS geometric drafting specimen & stepped optical bars */}
        <span
          aria-hidden="true"
          className={cn(
            'pointer-events-none absolute inset-0 flex items-end justify-center gap-2 px-6 pb-3 transition-[opacity,filter] duration-200',
            quarantined ? 'opacity-25 blur-xs' : 'opacity-70 blur-none',
          )}
          style={{
            backgroundImage: [
              'linear-gradient(to right, var(--border) 1px, transparent 1px)',
              'linear-gradient(to bottom, var(--border) 1px, transparent 1px)',
            ].join(', '),
            backgroundSize: '12px 12px',
            backgroundPosition: '50% 50%',
          }}
        >
          {SCAN_BARS.map((bar) => (
            <span key={bar.id} className="w-2 bg-foreground/20" style={{ height: `${bar.pct}%` }} />
          ))}
        </span>
        <span
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-0 top-1/2 h-px bg-border-strong/50"
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute inset-y-0 left-1/2 w-px bg-border-strong/50"
        />

        <span
          aria-hidden="true"
          className="pointer-events-none absolute top-2 left-2 h-2 w-2 border-t border-l border-foreground"
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute top-2 right-2 h-2 w-2 border-t border-r border-foreground"
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute bottom-2 left-2 h-2 w-2 border-b border-l border-foreground"
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute right-2 bottom-2 h-2 w-2 border-r border-b border-foreground"
        />

        <span
          aria-hidden="true"
          className={cn(
            'pointer-events-none absolute inset-x-2 inset-y-0 block overflow-hidden transition-opacity duration-200',
            quarantined ? 'opacity-0' : 'opacity-100',
          )}
        >
          <span className="animate-vercel-scan absolute inset-0 block">
            <span className="block h-px w-full bg-foreground/60" />
          </span>
        </span>

        <span className="absolute inline-flex h-8 w-8 items-center justify-center rounded-inset-2 border border-border bg-background/90">
          <MorphIcon
            swapped={quarantined}
            a={<I.Check className="h-4 w-4 text-terminal-green" />}
            b={<I.EyeOff className="h-4 w-4 text-muted-foreground" />}
            iconClassName="h-4 w-4 shrink-0"
          />
        </span>
      </span>

      <span className="text-box-trim flex w-full items-center justify-between font-mono text-xs tabular-nums">
        <span className={cn(quarantined ? 'text-muted-foreground' : 'text-terminal-green')}>
          {quarantined ? '—' : '✓ 1/1'}
        </span>
        <span className="text-muted-foreground">{quarantined ? '451' : '200 OK'}</span>
      </span>
    </button>
  );
}

export function CapabilityWidget(p: { kind: CapabilityKind }) {
  switch (p.kind) {
    case 'upload':
      return <UploadDedupWidget />;
    case 'process':
      return <ProcessCompareWidget />;
    case 'storage':
      return <StorageRoutingWidget />;
    case 'api':
      return <ApiInvertedWidget />;
    case 'manage':
      return <ManageBatchWidget />;
    case 'album':
      return <AlbumStackWidget />;
    case 'share':
      return <ShareLinkWidget />;
    case 'scan':
      return <ScanViewportWidget />;
  }
}
