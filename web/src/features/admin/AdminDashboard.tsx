import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { PageHeader } from '@/components/shell/chrome';
import { useApiQuery, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { hasAdminPerm } from '@/lib/admin-permissions';
import { formatBytes, formatCurrency, formatNumber } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

type IconCmp = React.ComponentType<{ className?: string }>;
type AxisUnitKind = 'count' | 'bytes' | 'currency';
type ChartTone = 'primary' | 'secondary' | 'tertiary' | 'accent';
const shortDate = (s: string) => (s.length >= 10 ? s.slice(5, 10) : s);
const fmtBytes0 = (v: number) => formatBytes(v, 0);
const EMPTY_SERIES: T.DashboardDailyPoint[] = [];
const EMPTY_STORES: T.DashboardStorageBreakdown[] = [];
const EMPTY_REFERERS: T.DashboardRefererItem[] = [];
const TRAFFIC_SERIES: ReadonlyArray<readonly [string, ChartTone]> = [
  ['bytes_out', 'primary'],
  ['bytes_in', 'tertiary'],
];
const UPLOADS_SERIES: ReadonlyArray<readonly [string, ChartTone]> = [
  ['uploads', 'primary'],
  ['requests', 'tertiary'],
];
const STORAGE_SERIES: ReadonlyArray<readonly [string, ChartTone]> = [['bytes', 'secondary']];
const REVENUE_SERIES: ReadonlyArray<readonly [string, ChartTone]> = [['revenue_cents', 'accent']];
const CHART_PALETTE = {
  light: {
    primary: '#171717',
    secondary: '#4d4d4d',
    tertiary: '#8f8f8f',
    accent: '#297a3a',
    grid: 'rgba(0, 0, 0, 0.06)',
    crosshair: 'rgba(0, 0, 0, 0.16)',
    card: '#ffffff',
  },
  dark: {
    primary: '#ededed',
    secondary: '#a1a1a1',
    tertiary: '#666666',
    accent: '#46a758',
    grid: 'rgba(255, 255, 255, 0.07)',
    crosshair: 'rgba(255, 255, 255, 0.18)',
    card: '#111111',
  },
} as const;
const Y_TICK_FRACS = [0, 0.25, 0.5, 0.75, 1] as const;
const NICE_DECIMAL_FACTORS = [1, 2, 2.5, 4, 5, 10] as const;
const NICE_INT_SMALL_FACTORS = [1, 2, 3, 4, 5, 10] as const;
const NICE_BYTE_STEPS = [1, 2, 4, 5, 8, 10, 20, 25, 40, 50, 80, 100, 125, 200, 250, 256] as const;
const DEFAULT_TICK_FONT =
  '12px "PPNeueMontreal", "Geist", ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, sans-serif';
const TICK_WIDTH_CACHE = new Map<string, number>();
const FONT_CACHE = new Map<string, string>();
const MAX_TICK_CACHE = 512;
const MAX_FONT_CACHE = 16;
let tickMeasureCtx: CanvasRenderingContext2D | null | undefined;

function isJsdomEnv(): boolean {
  return typeof navigator !== 'undefined' && /jsdom/i.test(navigator.userAgent);
}

function colorWithAlpha(color: string, alpha: number): string {
  const c = color.trim();
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(c);
  if (hex?.[1]) {
    const h = hex[1].length === 3 ? hex[1].replace(/./g, '$&$&') : hex[1];
    const r = Number.parseInt(h.slice(0, 2), 16);
    const g = Number.parseInt(h.slice(2, 4), 16);
    const b = Number.parseInt(h.slice(4, 6), 16);
    return `rgba(${r}, ${g}, ${b}, ${alpha})`;
  }
  const rgb = /^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/i.exec(c);
  if (rgb?.[1] && rgb[2] && rgb[3]) {
    return `rgba(${rgb[1]}, ${rgb[2]}, ${rgb[3]}, ${alpha})`;
  }
  return `rgba(128, 128, 128, ${alpha})`;
}

function getTickFont(theme: string): string {
  const root = document.documentElement;
  const cacheKey = `${theme}:${root.getAttribute('style') ?? ''}`;
  const hit = FONT_CACHE.get(cacheKey);
  if (hit) return hit;
  if (FONT_CACHE.size >= MAX_FONT_CACHE) {
    const oldest = FONT_CACHE.keys().next().value;
    if (oldest !== undefined) FONT_CACHE.delete(oldest);
  }
  const rawSans = window.getComputedStyle(root).getPropertyValue('--font-sans').trim();
  const font = rawSans ? `12px ${rawSans}` : DEFAULT_TICK_FONT;
  FONT_CACHE.set(cacheKey, font);
  return font;
}

function niceDecimalStep(rawStep: number): number {
  if (!Number.isFinite(rawStep) || rawStep <= 1) return 1;
  const mag = 10 ** Math.floor(Math.log10(rawStep));
  const norm = rawStep / mag;
  const factors = mag < 10 ? NICE_INT_SMALL_FACTORS : NICE_DECIMAL_FACTORS;
  const factor = factors.find((f) => f >= norm - 1e-9) ?? 10;
  return Math.round(factor * mag);
}

export function niceAxisMax(rawMax: number, unitKind: AxisUnitKind): number {
  const safeMax = Number.isFinite(rawMax) && rawMax > 0 ? rawMax : 0;
  if (unitKind === 'currency') {
    if (safeMax === 0) return 400;
    return Math.max(4, niceDecimalStep(safeMax / 4) * 4);
  }
  if (unitKind === 'bytes') {
    if (safeMax === 0) return 4;
    const rawStep = safeMax / 4;
    const maxUnitIdx = 5; // B, KB, MB, GB, TB, PB
    const unitIdx = Math.min(
      Math.max(0, Math.floor(Math.log(Math.max(1, rawStep)) / Math.log(1024))),
      maxUnitIdx,
    );
    const unitBase = 1024 ** unitIdx;
    const scaled = rawStep / unitBase;
    const candidate = NICE_BYTE_STEPS.find((s) => s >= scaled - 1e-9);
    if (candidate !== undefined) return candidate * unitBase * 4;
    if (unitIdx < maxUnitIdx) return 1024 ** (unitIdx + 1) * 4;
    return niceDecimalStep(scaled) * unitBase * 4;
  }
  if (safeMax === 0) return 4;
  return niceDecimalStep(safeMax / 4) * 4;
}

export function measureMonoTickPx(text: string, font = DEFAULT_TICK_FONT): number {
  const key = font === DEFAULT_TICK_FONT ? text : `${font}\0${text}`;
  const hit = TICK_WIDTH_CACHE.get(key);
  if (hit !== undefined) return hit;
  let width = 0;
  let measured = false;
  if (typeof document !== 'undefined') {
    if (tickMeasureCtx === undefined) {
      if (isJsdomEnv()) {
        tickMeasureCtx = null;
      } else {
        try {
          tickMeasureCtx = document.createElement('canvas').getContext('2d');
        } catch {
          tickMeasureCtx = null;
        }
      }
    }
    if (tickMeasureCtx) {
      tickMeasureCtx.font = font;
      // DOM ticks render with tabular-nums, where every digit occupies the '0' advance width.
      const w = tickMeasureCtx.measureText(text.replace(/\d/g, '0')).width;
      if (Number.isFinite(w) && w > 0) {
        width = w;
        measured = true;
      }
    }
  }
  if (!measured) {
    for (const ch of text) {
      width += ch.charCodeAt(0) > 0xff ? 12 : 7.25;
    }
  }
  if (TICK_WIDTH_CACHE.size >= MAX_TICK_CACHE) {
    const oldest = TICK_WIDTH_CACHE.keys().next().value;
    if (oldest !== undefined) TICK_WIDTH_CACHE.delete(oldest);
  }
  TICK_WIDTH_CACHE.set(key, width);
  return width;
}

export function buildPast7DaysSeries(
  raw: ReadonlyArray<T.DashboardDailyPoint>,
  now: Date = new Date(),
): T.DashboardDailyPoint[] {
  const byDate = new Map(raw.map((pt) => [pt.date, pt]));
  return Array.from({ length: 7 }, (_, i) => {
    const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() - (6 - i));
    const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    const ex = byDate.get(key);
    return ex
      ? { ...ex, date: key }
      : { date: key, uploads: 0, requests: 0, bytes_in: 0, bytes_out: 0, revenue_cents: 0 };
  });
}

type BarRect = readonly [bx: number, y: number, barW: number, bh: number, rad: number];
type DrawState =
  | {
      kind: 'area';
      w: number;
      H: number;
      padT: number;
      plotH: number;
      n: number;
      dpr: number;
      borderCol: string;
      cardCol: string;
      series: Array<{ col: string; pts: Array<readonly [number, number]> }>;
    }
  | {
      kind: 'bar';
      w: number;
      H: number;
      dpr: number;
      series: Array<{ col: string; bars: Array<BarRect | null> }>;
    };

const computeX = (i: number, kind: 'area' | 'bar', n: number, padL: number, plotW: number) =>
  kind === 'bar' || n <= 1
    ? padL + ((i + 0.5) / Math.max(1, n)) * plotW
    : padL + (i / (n - 1)) * plotW;

const MetricChart = React.memo(function MetricChart(p: {
  title: string;
  loading: boolean;
  empty?: boolean;
  kind: 'area' | 'bar';
  unitKind: AxisUnitKind;
  data: ReadonlyArray<Record<string, unknown>>;
  xKey: string;
  xFmt?: (v: string) => string;
  yFmt: (v: number) => string;
  tip: (v: number, k: string) => [string, string];
  series: ReadonlyArray<readonly [string, ChartTone]>;
}) {
  const { t } = useTranslation();
  const resolvedTheme = useUiStore((s) => s.resolvedTheme);
  const chartPalette = CHART_PALETTE[resolvedTheme === 'dark' ? 'dark' : 'light'];
  const boxRef = React.useRef<HTMLDivElement>(null);
  const canvasRef = React.useRef<HTMLCanvasElement>(null);
  const baseCanvasRef = React.useRef<HTMLCanvasElement | null>(null);
  const drawStateRef = React.useRef<DrawState | null>(null);
  const activeIdxRef = React.useRef<number | null>(null);
  const pointerInputRef = React.useRef(false);
  const [measuredW, setMeasuredW] = React.useState(0);
  const [hovered, setHovered] = React.useState<number | null>(null);
  const [selected, setSelected] = React.useState<number | null>(null);
  const activeIdx = hovered ?? selected;

  React.useLayoutEffect(() => {
    if (p.loading || p.empty) return;
    const el = boxRef.current;
    if (!el) return;
    const nw0 = Math.round(el.getBoundingClientRect().width);
    if (nw0 > 120) setMeasuredW((prev) => (prev === nw0 ? prev : nw0));
    if (typeof ResizeObserver === 'undefined') return;
    let raf = 0;
    const ro = new ResizeObserver((es) => {
      const nw = Math.round(es[0]?.contentRect.width ?? 0);
      if (nw <= 120) return;
      if (raf) window.cancelAnimationFrame(raf);
      raf = window.requestAnimationFrame(() => {
        raf = 0;
        setMeasuredW((prev) => (prev === nw ? prev : nw));
      });
    });
    ro.observe(el);
    return () => {
      if (raf) window.cancelAnimationFrame(raf);
      ro.disconnect();
    };
  }, [p.loading, p.empty]);

  const tickFont = React.useMemo(
    () =>
      typeof document !== 'undefined' && !isJsdomEnv()
        ? getTickFont(resolvedTheme)
        : DEFAULT_TICK_FONT,
    [resolvedTheme],
  );

  const { maxVal, yTicks, padL } = React.useMemo(() => {
    let rawMax = 0;
    for (const row of p.data) {
      for (const [k] of p.series) {
        const v = Number(row[k] ?? 0);
        if (v > rawMax) rawMax = v;
      }
    }
    const maxV = niceAxisMax(rawMax, p.unitKind);
    const ticks = Y_TICK_FRACS.map((frac) => ({
      frac,
      label: p.yFmt(Math.round(maxV * frac)),
    }));
    const maxTickPx = Math.max(...ticks.map((tk) => measureMonoTickPx(tk.label, tickFont)), 0);
    return { maxVal: maxV, yTicks: ticks, padL: Math.max(20, Math.ceil(maxTickPx) + 10) };
  }, [p.data, p.series, p.unitKind, p.yFmt, tickFont]);

  const w = measuredW > 120 ? measuredW : 320;
  const [H, padT, padB, padR] = [240, 12, 28, 12];
  const [plotW, plotH, n] = [Math.max(120, w - padL - padR), H - padT - padB, p.data.length];
  const xOf = (i: number) => computeX(i, p.kind, n, padL, plotW);
  const barW = Math.min(36, Math.max(8, (plotW / Math.max(1, n)) * 0.55));
  const activeDatum = activeIdx !== null ? p.data[activeIdx] : null;
  const thinXTicks = w < 360 && n > 4;
  const points = React.useMemo(() => {
    const seen = new Map<string, number>();
    return p.data.map((row, idx) => {
      const raw = String(row[p.xKey] ?? '');
      const count = seen.get(raw) ?? 0;
      seen.set(raw, count + 1);
      return { idx, raw, key: count === 0 ? raw : `${raw}#${count}` };
    });
  }, [p.data, p.xKey]);

  const paintOverlay = React.useCallback((activeIdx: number | null) => {
    const canvas = canvasRef.current;
    const base = baseCanvasRef.current;
    const st = drawStateRef.current;
    if (!canvas || !base || !st) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    ctx.setTransform(st.dpr, 0, 0, st.dpr, 0, 0);
    ctx.clearRect(0, 0, st.w, st.H);
    ctx.drawImage(base, 0, 0, st.w, st.H);

    if (st.kind === 'area') {
      if (activeIdx !== null && activeIdx < st.n) {
        const firstPt = st.series[0]?.pts[activeIdx];
        if (firstPt) {
          const hx = Math.round(firstPt[0]) + 0.5;
          ctx.save();
          ctx.globalCompositeOperation = 'destination-over';
          ctx.strokeStyle = st.borderCol;
          ctx.lineWidth = 1;
          ctx.setLineDash([2, 3]);
          ctx.beginPath();
          ctx.moveTo(hx, st.padT);
          ctx.lineTo(hx, st.padT + st.plotH);
          ctx.stroke();
          ctx.restore();
        }
        for (const s of st.series) {
          const activePt = s.pts[activeIdx];
          if (!activePt) continue;
          ctx.save();
          ctx.beginPath();
          ctx.arc(activePt[0], activePt[1], 3.5, 0, Math.PI * 2);
          ctx.fillStyle = s.col;
          ctx.fill();
          ctx.lineWidth = 2;
          ctx.strokeStyle = st.cardCol;
          ctx.stroke();
          ctx.restore();
        }
      }
      return;
    }

    for (const s of st.series) {
      for (let i = 0; i < s.bars.length; i++) {
        const rect = s.bars[i];
        if (!rect) continue;
        const [bx, y, bw, bh, rad] = rect;
        ctx.save();
        ctx.fillStyle = s.col;
        ctx.globalAlpha = activeIdx !== null && activeIdx !== i ? 0.4 : 1;
        ctx.beginPath();
        if (typeof ctx.roundRect === 'function') {
          ctx.roundRect(bx, y, bw, bh, [rad, rad, 0, 0]);
        } else {
          ctx.rect(bx, y, bw, bh);
        }
        ctx.fill();
        ctx.restore();
      }
    }
  }, []);

  React.useLayoutEffect(() => {
    if (p.loading || p.empty || isJsdomEnv()) {
      drawStateRef.current = null;
      return;
    }
    const canvas = canvasRef.current;
    if (!canvas) return;
    if (!baseCanvasRef.current) {
      baseCanvasRef.current = document.createElement('canvas');
    }
    const base = baseCanvasRef.current;
    const bctx = base.getContext('2d');
    if (!bctx) return;

    const dpr = Math.min(typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1, 3);
    canvas.dataset.theme = resolvedTheme;
    const cw = Math.round(w * dpr);
    const ch = Math.round(H * dpr);
    if (canvas.width !== cw) canvas.width = cw;
    if (canvas.height !== ch) canvas.height = ch;
    if (base.width !== cw) base.width = cw;
    if (base.height !== ch) base.height = ch;

    bctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    bctx.clearRect(0, 0, w, H);

    const borderCol = chartPalette.crosshair;
    const cardCol = chartPalette.card;
    const yAt = (v: number) => padT + plotH - (Math.max(0, v) / maxVal) * plotH;

    bctx.save();
    bctx.strokeStyle = chartPalette.grid;
    bctx.lineWidth = 1;
    for (const frac of Y_TICK_FRACS) {
      const y = Math.round(padT + plotH * (1 - frac)) + 0.5;
      bctx.beginPath();
      bctx.moveTo(padL, y);
      bctx.lineTo(w - padR, y);
      bctx.stroke();
    }
    bctx.restore();

    if (p.kind === 'area') {
      const areaSeries: Array<{ col: string; pts: Array<readonly [number, number]> }> = [];
      if (n > 0) {
        // Draw secondary series underneath so the primary series stroke stays sharp on top.
        for (let si = p.series.length - 1; si >= 0; si -= 1) {
          const entry = p.series[si];
          if (!entry) continue;
          const [dk, tone] = entry;
          const col = chartPalette[tone];
          const fillAlpha = tone === 'primary' || tone === 'accent' ? 0.12 : 0.06;
          const pts = p.data.map(
            (r, i) => [computeX(i, 'area', n, padL, plotW), yAt(Number(r[dk] ?? 0))] as const,
          );
          areaSeries.push({ col, pts });

          bctx.save();
          bctx.beginPath();
          for (let i = 0; i < pts.length; i++) {
            const pt = pts[i];
            if (!pt) continue;
            if (i === 0) bctx.moveTo(pt[0], pt[1]);
            else bctx.lineTo(pt[0], pt[1]);
          }
          bctx.lineTo(computeX(n - 1, 'area', n, padL, plotW), padT + plotH);
          bctx.lineTo(computeX(0, 'area', n, padL, plotW), padT + plotH);
          bctx.closePath();
          const grad = bctx.createLinearGradient(0, padT, 0, padT + plotH);
          grad.addColorStop(0, colorWithAlpha(col, fillAlpha));
          grad.addColorStop(1, colorWithAlpha(col, 0));
          bctx.fillStyle = grad;
          bctx.fill();
          bctx.restore();

          bctx.save();
          bctx.beginPath();
          for (let i = 0; i < pts.length; i++) {
            const pt = pts[i];
            if (!pt) continue;
            if (i === 0) bctx.moveTo(pt[0], pt[1]);
            else bctx.lineTo(pt[0], pt[1]);
          }
          bctx.strokeStyle = col;
          bctx.lineWidth = 1.5;
          bctx.lineJoin = 'round';
          bctx.lineCap = 'round';
          bctx.stroke();
          bctx.restore();
        }
      }
      drawStateRef.current = {
        kind: 'area',
        w,
        H,
        padT,
        plotH,
        n,
        dpr,
        borderCol,
        cardCol,
        series: areaSeries,
      };
    } else {
      const barSeries: Array<{ col: string; bars: Array<BarRect | null> }> = [];
      if (n > 0) {
        for (const [dk, tone] of p.series) {
          const col = chartPalette[tone];
          const bars: Array<BarRect | null> = p.data.map((r, i) => {
            const y = yAt(Number(r[dk] ?? 0));
            const bh = Math.max(0, padT + plotH - y);
            if (bh <= 0) return null;
            const bx = computeX(i, 'bar', n, padL, plotW) - barW / 2;
            const rad = Math.min(2, barW / 2, bh);
            return [bx, y, barW, bh, rad] as const;
          });
          barSeries.push({ col, bars });
        }
      }
      drawStateRef.current = { kind: 'bar', w, H, dpr, series: barSeries };
    }

    paintOverlay(activeIdxRef.current);
  }, [
    p.loading,
    p.empty,
    p.kind,
    p.data,
    p.series,
    w,
    H,
    padL,
    padR,
    padT,
    plotW,
    plotH,
    maxVal,
    n,
    barW,
    chartPalette,
    resolvedTheme,
    paintOverlay,
  ]);

  React.useLayoutEffect(() => {
    activeIdxRef.current = activeIdx;
    paintOverlay(activeIdx);
  }, [activeIdx, paintOverlay]);

  React.useEffect(() => {
    if (activeIdx === null || typeof document === 'undefined') return;
    const onPointerDownOutside = (e: PointerEvent) => {
      const box = boxRef.current;
      if (!box) return;
      if (!box.contains(e.target as Node)) {
        setSelected(null);
        setHovered(null);
      }
    };
    document.addEventListener('pointerdown', onPointerDownOutside, true);
    return () => document.removeEventListener('pointerdown', onPointerDownOutside, true);
  }, [activeIdx]);

  const legend =
    p.series.length > 1 ? (
      <div className="flex shrink-0 flex-wrap items-center justify-end gap-3">
        {p.series.map(([dk, tone]) => (
          <span
            key={dk}
            className="type-vercel-mono text-box-trim inline-flex items-center gap-1 text-muted-foreground"
          >
            <span
              aria-hidden="true"
              className="h-2 w-2 shrink-0 rounded-inset-1"
              style={{ backgroundColor: chartPalette[tone] }}
            />
            {p.tip(0, dk)[1]}
          </span>
        ))}
      </div>
    ) : undefined;

  return (
    <K.Box
      title={
        <span className="type-vercel-heading-sm text-box-trim text-foreground">{p.title}</span>
      }
      right={legend}
      className="vercel-card stagger-item"
    >
      {p.loading ? (
        <K.Skeleton className="h-60 w-full rounded-inset-2" />
      ) : p.empty ? (
        <div className="flex h-60 items-center justify-center text-xs text-muted-foreground">
          {t('common.noData')}
        </div>
      ) : (
        <div ref={boxRef} className="recharts-wrapper relative h-60 w-full select-none">
          <canvas
            ref={canvasRef}
            role="img"
            aria-label={p.title}
            data-chart-plot-left={padL}
            style={{ width: `${w}px`, height: `${H}px` }}
            className="block max-w-full"
          />
          {yTicks.map(({ frac, label }) => {
            const y = padT + plotH * (1 - frac);
            return (
              <span
                key={frac}
                data-chart-tick="y"
                style={{ right: `${w - (padL - 8)}px`, top: `${y}px` }}
                className="pointer-events-none absolute -translate-y-1/2 whitespace-nowrap text-xs leading-none text-muted-foreground tabular-nums"
              >
                {label}
              </span>
            );
          })}
          {points.map(({ idx: i, raw, key }) => {
            if (thinXTicks && (n - 1 - i) % 2 !== 0) return null;
            const lbl = p.xFmt ? p.xFmt(raw) : raw.length > 10 ? `${raw.slice(0, 9)}…` : raw;
            return (
              <span
                key={key}
                data-chart-tick="x"
                style={{ left: `${xOf(i)}px`, bottom: '4px' }}
                className="pointer-events-none absolute -translate-x-1/2 whitespace-nowrap text-xs leading-none text-muted-foreground tabular-nums"
              >
                {lbl}
              </span>
            );
          })}
          <div
            role="tablist"
            aria-label={p.title}
            className="pointer-events-none absolute inset-0"
            onPointerLeave={(e) => {
              if (e.pointerType === 'mouse') setHovered(null);
            }}
          >
            {points.map(({ idx: i, raw: label, key }) => {
              const colW = n > 0 ? plotW / n : 0;
              const hitX =
                p.kind === 'bar' || n <= 1
                  ? padL + i * colW
                  : i === 0
                    ? padL
                    : xOf(i) - plotW / (2 * (n - 1));
              const hitW =
                p.kind === 'bar' || n <= 1
                  ? colW
                  : i === 0 || i === n - 1
                    ? plotW / (2 * (n - 1))
                    : plotW / (n - 1);
              return (
                <button
                  key={`hit-${key}`}
                  type="button"
                  role="tab"
                  aria-selected={activeIdx === i}
                  aria-label={label}
                  style={{
                    left: `${hitX}px`,
                    top: `${padT}px`,
                    width: `${Math.max(1, hitW)}px`,
                    height: `${plotH}px`,
                  }}
                  className="pointer-events-auto absolute cursor-pointer appearance-none border-0 bg-transparent p-0 outline-none"
                  onPointerDown={() => {
                    pointerInputRef.current = true;
                  }}
                  onPointerEnter={(e) => {
                    if (e.pointerType === 'mouse') setHovered(i);
                  }}
                  onFocus={() => {
                    if (pointerInputRef.current) {
                      pointerInputRef.current = false;
                      return;
                    }
                    setHovered(i);
                  }}
                  onBlur={() => setHovered((cur) => (cur === i ? null : cur))}
                  onClick={() => {
                    pointerInputRef.current = false;
                    if (selected === i) {
                      setSelected(null);
                      setHovered(null);
                    } else {
                      setSelected(i);
                    }
                  }}
                />
              );
            })}
          </div>
          {activeDatum && activeIdx !== null && (
            <div
              className="vercel-elevated pointer-events-none absolute left-0 top-2 z-10 max-w-[calc(100%-1rem)] rounded-card bg-popover px-3 py-2 text-xs transition-transform duration-150 ease-snappy"
              style={{
                transform: `translate3d(${Math.round(Math.max(8, Math.min(Math.max(8, w - 168), xOf(activeIdx) - 60)))}px, 0, 0)`,
              }}
            >
              <p className="mb-1 text-muted-foreground tabular-nums">
                {String(activeDatum[p.xKey] ?? '')}
              </p>
              {p.series.map(([dk, tone]) => {
                const [val, name] = p.tip(Number(activeDatum[dk] ?? 0), dk);
                return (
                  <p key={dk} className="flex items-center gap-2 text-foreground tabular-nums">
                    <span
                      aria-hidden="true"
                      className="h-2 w-2 shrink-0 rounded-inset-1"
                      style={{ backgroundColor: chartPalette[tone] }}
                    />
                    <span className="text-secondary-foreground">{name}</span>
                    <span className="ml-auto font-medium">{val}</span>
                  </p>
                );
              })}
            </div>
          )}
        </div>
      )}
    </K.Box>
  );
});

export function DashboardPage() {
  const { t, i18n } = useTranslation();
  const user = useCurrentUser();
  const dx = React.useCallback((k: string) => t(`admin.dashboardAdmin.${k}`), [t]);
  const permLink = (to: string, requiredPerm: readonly string[]) =>
    hasAdminPerm(user, requiredPerm) ? to : undefined;
  const ovQ = useApiQuery<
    T.DashboardOverviewResponse,
    T.DashboardOverviewResponse & { series: T.DashboardDailyPoint[] }
  >(['admin', 'dashboard', 'overview', 7], '/api/v1/admin/dashboard/overview', {
    query: { days: 7 },
    staleTime: 30_000,
    select: (data) => ({ ...data, series: buildPast7DaysSeries(data.daily_series ?? []) }),
  });
  const [ov, lang] = [ovQ.data, i18n.language];
  const kpi = ov?.kpi;
  const series = ov?.series ?? EMPTY_SERIES;
  const stores = ov?.storage_breakdown ?? EMPTY_STORES;
  const fmtN = (n?: number) => formatNumber(n ?? 0, lang);

  const kpis: Array<
    [string, IconCmp, string, string?, string?, ['destructive' | 'success', string]?, boolean?]
  > = [
    [
      dx('kpiUsers'),
      I.Users,
      fmtN(kpi?.total_users),
      permLink('/admin/users', ['users:read', 'users:manage']),
    ],
    [
      dx('kpiPhotos'),
      I.Image,
      fmtN(kpi?.total_photos),
      permLink('/admin/photos', ['photos:read', 'photos:write', 'photos:delete']),
    ],
    [
      dx('kpiStorage'),
      I.HardDrive,
      formatBytes(kpi?.total_storage_bytes ?? 0),
      permLink('/admin/storages', ['storages:manage']),
    ],
    [
      dx('kpiBandwidthOut'),
      I.ArrowDownUp,
      formatBytes(kpi?.total_bytes_out ?? 0),
      undefined,
      `${dx('kpiBytesIn')} ${formatBytes(kpi?.total_bytes_in ?? 0)}`,
    ],
    [
      dx('kpiRevenue'),
      I.Receipt,
      formatCurrency(kpi?.paid_revenue_cents ?? 0, 'CNY', lang),
      permLink('/admin/orders', ['orders:manage']),
      t('admin.dashboardAdmin.kpiPaidOrders', { count: kpi?.paid_orders_count ?? 0 }),
      undefined,
      (kpi?.paid_orders_count ?? 0) > 0,
    ],
    [
      dx('kpiPendingViolations'),
      I.MessageSquareWarning,
      fmtN(kpi?.pending_violations),
      permLink('/admin/violations', ['violations:manage']),
      undefined,
      (kpi?.pending_violations ?? 0) > 0 ? ['destructive', t('common.review')] : undefined,
    ],
    [
      dx('kpiOpenTickets'),
      I.Ticket,
      fmtN(kpi?.open_tickets),
      permLink('/admin/tickets', ['tickets:manage']),
      undefined,
      (kpi?.open_tickets ?? 0) > 0 ? ['success', t('tickets.statusOpen')] : undefined,
    ],
    [dx('kpiRequests'), I.Globe, fmtN(kpi?.total_requests)],
  ];

  const charts = React.useMemo(
    () => [
      {
        k: 'traffic',
        kind: 'area' as const,
        unitKind: 'bytes' as const,
        data: series,
        xKey: 'date',
        xFmt: shortDate,
        yFmt: fmtBytes0,
        tip: (v: number, k: string): [string, string] => [
          formatBytes(v),
          dx(k === 'bytes_out' ? 'seriesBytesOut' : 'seriesBytesIn'),
        ],
        series: TRAFFIC_SERIES,
      },
      {
        k: 'uploads',
        kind: 'area' as const,
        unitKind: 'count' as const,
        data: series,
        xKey: 'date',
        xFmt: shortDate,
        yFmt: (v: number) => formatNumber(v, lang),
        tip: (v: number, k: string): [string, string] => [
          formatNumber(v, lang),
          dx(k === 'uploads' ? 'seriesUploads' : 'seriesRequests'),
        ],
        series: UPLOADS_SERIES,
      },
      {
        k: 'storage',
        kind: 'bar' as const,
        unitKind: 'bytes' as const,
        empty: !stores.length,
        data: stores,
        xKey: 'name',
        yFmt: fmtBytes0,
        tip: (v: number): [string, string] => [formatBytes(v), dx('seriesStorageBytes')],
        series: STORAGE_SERIES,
      },
      {
        k: 'revenue',
        kind: 'bar' as const,
        unitKind: 'currency' as const,
        data: series,
        xKey: 'date',
        xFmt: shortDate,
        yFmt: (v: number) => formatCurrency(v, 'CNY', lang),
        tip: (v: number): [string, string] => [formatCurrency(v, 'CNY', lang), dx('seriesRevenue')],
        series: REVENUE_SERIES,
      },
    ],
    [series, stores, lang, dx],
  );

  return (
    <PageHeader
      title={dx('title')}
      className="space-y-6"
      actions={
        <div className="flex items-center gap-2">
          {ov?.timezone && (
            <K.Badge variant="outline" icon={I.Globe} className="font-mono text-xs">
              {ov.timezone}
            </K.Badge>
          )}
          <K.RefreshBtn
            text
            loading={ovQ.isFetching}
            onClick={() => void ovQ.refetch()}
            className="hit-target text-box-trim font-normal"
          />
        </div>
      }
    >
      <K.AsyncBlock q={ovQ} sk={[8, 'h-24 rounded-card', 'grid grid-cols-2 gap-4 md:grid-cols-4']}>
        <div className="grid grid-cols-2 gap-4 md:grid-cols-4">
          {kpis.map(([label, Icon, val, to, sub, badge, subPositive]) => {
            const card = (
              <div
                key={label}
                className={cn(
                  'vercel-card h-full rounded-card bg-card p-4 text-card-foreground',
                  !to && 'stagger-item',
                  to &&
                    'transition-[background-color,transform] duration-150 ease-snappy group-hover:bg-subtle group-hover:shadow-[0_0_0_1px_var(--border-strong)] group-active:scale-[0.99]',
                )}
              >
                <div className="flex items-start justify-between gap-2">
                  <span className="text-box-trim text-xs font-medium text-muted-foreground">
                    {label}
                  </span>
                  <Icon
                    className={cn(
                      'h-4 w-4 shrink-0 text-muted-foreground',
                      to && 'transition-colors duration-150 group-hover:text-foreground',
                    )}
                  />
                </div>
                <div className="mt-3 flex flex-wrap items-baseline gap-2">
                  <span className="text-box-trim text-heading-sm font-w450 tracking-[-0.025em] text-foreground tabular-nums">
                    {val}
                  </span>
                  {badge && (
                    <K.Badge variant={badge[0]} className="text-box-trim rounded-inset-1">
                      {badge[1]}
                    </K.Badge>
                  )}
                </div>
                {sub && (
                  <p
                    className={cn(
                      'mt-2 text-xs tabular-nums',
                      subPositive ? 'text-terminal-green' : 'text-muted-foreground',
                    )}
                  >
                    {sub}
                  </p>
                )}
              </div>
            );
            return to ? (
              <Link
                key={label}
                to={to}
                className="stagger-item group block rounded-card focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                {card}
              </Link>
            ) : (
              card
            );
          })}
        </div>
      </K.AsyncBlock>
      <div className="grid grid-cols-1 gap-gutter lg:grid-cols-2">
        {charts.map((c) => (
          <MetricChart key={c.k} {...c} title={dx(`${c.k}ChartTitle`)} loading={ovQ.isLoading} />
        ))}
      </div>
      <section className="space-y-3">
        <h3 className="type-vercel-heading-sm text-box-trim text-foreground">
          {dx('topReferersTitle')}
        </h3>
        <K.DataCardTable
          headers={[
            [
              <span key="h-dom" className="text-box-trim">
                {dx('refererDomain')}
              </span>,
            ],
            [
              <span key="h-req" className="text-box-trim">
                {dx('refererRequests')}
              </span>,
              'text-right',
            ],
            [
              <span key="h-bw" className="text-box-trim">
                {dx('refererBandwidth')}
              </span>,
              'text-right',
            ],
            [
              <span key="h-blk" className="text-box-trim">
                {dx('refererBlocked')}
              </span>,
              'text-right',
            ],
          ]}
          rows={ov?.top_referers ?? EMPTY_REFERERS}
          rowKey={(r, i) => `${r.domain}-${i}`}
          empty={dx('noRefererData')}
          cells={(r) => [
            [
              r.domain || (
                <span key="d" className="font-sans text-muted-foreground">
                  {dx('refererDirect')}
                </span>
              ),
              'font-mono text-xs text-foreground',
            ],
            [fmtN(r.requests), 'text-right text-xs text-foreground tabular-nums'],
            [formatBytes(r.bytes_out), 'text-right text-xs text-foreground tabular-nums'],
            [
              r.blocked_count > 0 ? (
                <K.Badge
                  key="b"
                  variant="destructive"
                  className="text-box-trim rounded-inset-1 tabular-nums"
                >
                  {fmtN(r.blocked_count)}
                </K.Badge>
              ) : (
                <span key="b" className="text-xs text-muted-foreground tabular-nums">
                  0
                </span>
              ),
              'text-right',
            ],
          ]}
        />
      </section>
    </PageHeader>
  );
}
