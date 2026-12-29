import * as React from 'react';
import { cn } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

const DESKTOP_COUNT = 1400;
const MOBILE_COUNT = 650;
const TAU = 2 * Math.PI;
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));
const SIN_120 = Math.sqrt(3) / 2;
const INK_COUNT = 6;
const BAND_COUNT = 3;
const BUCKET_COUNT = INK_COUNT * BAND_COUNT;
const BAND_LINE_WIDTHS = [1.05, 1.15, 1.38] as const;
const SCROLL_SPRING_OMEGA = 18;

const DARK_PALETTE = {
  inks: ['#8052ff', '#ffb829', '#15846e', '#ffffff', '#d946ef', '#38bdf8'] as const,
  bandAlphas: [0.34, 0.72, 0.96] as const,
};

const LIGHT_PALETTE = {
  inks: ['#6e3df5', '#d97706', '#0f7661', '#1e1b4b', '#c026d3', '#0284c7'] as const,
  bandAlphas: [0.22, 0.44, 0.66] as const,
};

type Pose = {
  x: number;
  y: number;
  tilt: number;
  twist: number;
  span: number;
  spread: number;
  orbit: number;
};

// Offsets are in units of the constellation's width. Twist moves the two shells in opposition.
const POSES: Record<'hero' | 'login' | 'register' | 'reset' | 'pricing' | 'explore', Pose> = {
  hero: { x: 0.14, y: 0, tilt: -0.17, twist: 0.14, span: 1, spread: 0, orbit: 1 },
  login: { x: 0.05, y: -0.04, tilt: -0.35, twist: -0.32, span: 0.88, spread: 0, orbit: 1 },
  register: { x: -0.05, y: 0.04, tilt: 0.22, twist: 0.46, span: 0.92, spread: 0, orbit: 1 },
  reset: { x: 0, y: -0.07, tilt: -0.06, twist: -0.62, span: 0.78, spread: 0, orbit: 1 },
  pricing: { x: 0, y: 0.06, tilt: 0.06, twist: 0.34, span: 1.02, spread: 0, orbit: 1 },
  explore: { x: -0.02, y: 0, tilt: -0.46, twist: 0.55, span: 0.98, spread: 0, orbit: 1 },
};

// Evenly paced choreography control points interpolated via C1 Catmull-Rom spline for continuous flow.
const SCROLL_STOPS: ReadonlyArray<Pose> = [
  { x: 0.22, y: 0.0, tilt: -0.16, twist: 0.14, span: 0.98, spread: 0.0, orbit: 1.0 },
  { x: -0.18, y: 0.04, tilt: 0.22, twist: -0.36, span: 1.04, spread: 0.1, orbit: 1.08 },
  { x: 0.2, y: 0.01, tilt: -0.32, twist: 0.46, span: 1.06, spread: 0.15, orbit: 1.14 },
  { x: -0.2, y: -0.02, tilt: 0.3, twist: -0.48, span: 1.08, spread: 0.17, orbit: 1.15 },
  { x: 0.2, y: 0.02, tilt: -0.26, twist: 0.38, span: 1.1, spread: 0.18, orbit: 1.16 },
  { x: -0.16, y: 0.03, tilt: 0.2, twist: -0.28, span: 1.04, spread: 0.12, orbit: 1.1 },
  { x: 0.18, y: -0.01, tilt: 0.12, twist: -0.16, span: 0.96, spread: 0.05, orbit: 1.04 },
];

export type ConstellationVariant = keyof typeof POSES;

type ConstellationProps = {
  variant?: ConstellationVariant;
  theme?: 'light' | 'dark';
  className?: string;
  containerRef?: React.RefObject<HTMLElement | null>;
  scrollTrackRef?: React.RefObject<HTMLElement | null>;
};

function catmullRom(p0: number, p1: number, p2: number, p3: number, t: number): number {
  const t2 = t * t;
  const t3 = t2 * t;
  return (
    0.5 *
    (2 * p1 +
      (-p0 + p2) * t +
      (2 * p0 - 5 * p1 + 4 * p2 - p3) * t2 +
      (-p0 + 3 * p1 - 3 * p2 + p3) * t3)
  );
}

function sampleScrollPose(progress: number, out: Pose) {
  const maxSeg = SCROLL_STOPS.length - 1;
  const scaled = Math.max(0, Math.min(1, progress)) * maxSeg;
  const i1 = Math.min(maxSeg - 1, Math.floor(scaled));
  const t = scaled - i1;
  const p0 = SCROLL_STOPS[Math.max(0, i1 - 1)] as Pose;
  const p1 = SCROLL_STOPS[i1] as Pose;
  const p2 = SCROLL_STOPS[Math.min(maxSeg, i1 + 1)] as Pose;
  const p3 = SCROLL_STOPS[Math.min(maxSeg, i1 + 2)] as Pose;
  out.x = catmullRom(p0.x, p1.x, p2.x, p3.x, t);
  out.y = catmullRom(p0.y, p1.y, p2.y, p3.y, t);
  out.tilt = catmullRom(p0.tilt, p1.tilt, p2.tilt, p3.tilt, t);
  out.twist = catmullRom(p0.twist, p1.twist, p2.twist, p3.twist, t);
  out.span = catmullRom(p0.span, p1.span, p2.span, p3.span, t);
  out.spread = Math.max(0, catmullRom(p0.spread, p1.spread, p2.spread, p3.spread, t));
  out.orbit = catmullRom(p0.orbit, p1.orbit, p2.orbit, p3.orbit, t);
}

function buildBucketIndex(
  count: number,
  layerKind: Uint8Array,
  depth: Float32Array,
  ink: Uint8Array,
) {
  const counts = new Int32Array(BUCKET_COUNT);
  for (let i = 0; i < count; i++) {
    const band = (layerKind[i] as number) === 0 ? 0 : (depth[i] as number) < 0 ? 1 : 2;
    const b = band * INK_COUNT + (ink[i] as number);
    counts[b] = (counts[b] as number) + 1;
  }
  const offsets = new Int32Array(BUCKET_COUNT + 1);
  for (let b = 0; b < BUCKET_COUNT; b++) {
    offsets[b + 1] = (offsets[b] as number) + (counts[b] as number);
  }
  const cursor = offsets.slice(0, BUCKET_COUNT);
  const order = new Uint16Array(count);
  for (let i = 0; i < count; i++) {
    const band = (layerKind[i] as number) === 0 ? 0 : (depth[i] as number) < 0 ? 1 : 2;
    const b = band * INK_COUNT + (ink[i] as number);
    const pos = cursor[b] as number;
    order[pos] = i;
    cursor[b] = pos + 1;
  }
  return { order, offsets };
}

function createField() {
  const x = new Float32Array(DESKTOP_COUNT);
  const y = new Float32Array(DESKTOP_COUNT);
  const depth = new Float32Array(DESKTOP_COUNT);
  const phase = new Float32Array(DESKTOP_COUNT);
  const cosPhase = new Float32Array(DESKTOP_COUNT);
  const sinPhase = new Float32Array(DESKTOP_COUNT);
  const burstFactor = new Float32Array(DESKTOP_COUNT);
  const radius = new Float32Array(DESKTOP_COUNT);
  const inkIndex = new Uint8Array(DESKTOP_COUNT);
  // 0 = ambient, 1 = orbit, 2 = shell
  const layerKind = new Uint8Array(DESKTOP_COUNT);
  let orbit = 0;
  let shell = 0;
  let seed = 317;
  function random() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  }

  // Interleave the layers so the mobile prefix retains the full silhouette.
  for (let i = 0; i < DESKTOP_COUNT; i++) {
    const layer = i % 20;
    const z = random() * 2 - 1;
    const hue = random();
    let ci = 0; // 0=iris, 1=saffron, 2=verdant, 3=bone/ink, 4=magenta, 5=cyan
    let angle = TAU * random();
    if (layer < 3) {
      layerKind[i] = 0;
      x[i] = random() - 0.5;
      y[i] = random() - 0.5;
      ci = z > 0 ? 0 : 1;
    } else if (layer < 6) {
      layerKind[i] = 1;
      angle = (orbit++ * GOLDEN_ANGLE) % TAU;
      ci = angle < Math.PI ? 1 : 0;
    } else {
      layerKind[i] = 2;
      const side = i % 2 === 0 ? -1 : 1;
      // A low-discrepancy disk sequence keeps the shorter mobile sample evenly spaced.
      const a = TAU * ((shell * 0.754877666) % 1);
      const r = Math.sqrt((shell++ * 0.569840296) % 1);
      // Corrugate nested contours, then bend the inner edges along a shared fissure.
      const ridge = 16 * r + side * 3 * a;
      const fold = 0.052 * Math.sin(ridge) + 0.055 * Math.cos(5 * a + side);
      const u = (r + fold) * Math.cos(a);
      const v = (r + fold) * Math.sin(a);
      x[i] = side * (0.218 + 0.21 * u) + 0.044 * Math.sin(3.6 * v) - 0.025 * v * v;
      y[i] = (0.295 + side * 0.024) * v - 0.049 * u * u + 0.029 * Math.sin(5 * u + side);
      const band = Math.sin(a * 2 + 4 * r + side) + 0.5 * z;
      if (band > 0.76) ci = 1;
      if (band < -0.58) ci = 2;
    }
    if (hue < 0.12) ci = 3;
    else if (hue < 0.17) ci = 4;
    else if (hue < 0.23) ci = 5;
    inkIndex[i] = ci;
    depth[i] = z;
    phase[i] = angle;
    cosPhase[i] = Math.cos(angle);
    sinPhase[i] = Math.sin(angle);
    burstFactor[i] = 0.55 + 0.45 * Math.sin(angle * 3);
    radius[i] = 2.9 + 3.3 * random() ** 3 + 0.45 * z;
  }
  const desktopBuckets = buildBucketIndex(DESKTOP_COUNT, layerKind, depth, inkIndex);
  const mobileBuckets = buildBucketIndex(MOBILE_COUNT, layerKind, depth, inkIndex);
  return {
    x,
    y,
    depth,
    phase,
    cosPhase,
    sinPhase,
    burstFactor,
    radius,
    layerKind,
    desktopBuckets,
    mobileBuckets,
  };
}

export function ConstellationCanvas({
  variant = 'hero',
  theme,
  className,
  containerRef,
  scrollTrackRef,
}: ConstellationProps) {
  const storeTheme = useUiStore((s) => s.resolvedTheme);
  const resolvedTheme = theme ?? storeTheme;
  const canvasRef = React.useRef<HTMLCanvasElement>(null);
  const target = React.useRef<Pose>({ ...POSES[variant] });
  const themeRef = React.useRef<'light' | 'dark'>(resolvedTheme);
  const redraw = React.useRef<(() => void) | null>(null);
  const [fallback, setFallback] = React.useState(false);

  React.useEffect(() => {
    target.current = { ...POSES[variant] };
    redraw.current?.();
  }, [variant]);

  React.useEffect(() => {
    themeRef.current = resolvedTheme;
    redraw.current?.();
  }, [resolvedTheme]);

  React.useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    if (
      typeof window === 'undefined' ||
      typeof window.matchMedia !== 'function' ||
      typeof ResizeObserver === 'undefined' ||
      typeof IntersectionObserver === 'undefined'
    ) {
      setFallback(true);
      return;
    }
    const ctx = canvas.getContext('2d', { alpha: true });
    if (!ctx) {
      setFallback(true);
      return;
    }

    const surface = containerRef?.current ?? canvas.parentElement;
    if (!surface) return;
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
    const fine = window.matchMedia('(hover: hover) and (pointer: fine)');
    const mobile = window.matchMedia('(max-width: 767px)');
    const field = createField();
    const pose: Pose = { ...target.current };
    let width = 0;
    let height = 0;
    let rectLeft = 0;
    let rectTop = 0;
    let trackTopDoc = 0;
    let trackSpan = 1;
    let targetScroll = 0;
    let scrollProgress = 0;
    let scrollVelocity = 0;
    let lastWrittenPhase = -1;
    let visible = false;
    let frame = 0;
    let previous = 0;
    let time = 0;
    let pointerX = 0;
    let pointerY = 0;
    let pointerInside = false;
    let pull = 0;
    let ready = false;

    const draw = (now: number) => {
      const still = reduced.matches;
      const dt = previous === 0 ? 0 : Math.min(0.05, Math.max(0, (now - previous) / 1000));
      previous = now;
      if (!still) time += dt;
      const ease = still ? 1 : 1 - Math.exp(-6.5 * dt);

      if (scrollTrackRef?.current) {
        if (still) {
          scrollProgress = targetScroll;
          scrollVelocity = 0;
        } else if (dt > 0) {
          // Analytic critically-damped spring: smooth inertia, zero overshoot, immediate reversal.
          const delta = scrollProgress - targetScroll;
          const decay = Math.exp(-SCROLL_SPRING_OMEGA * dt);
          const nextDelta = (delta + (scrollVelocity + SCROLL_SPRING_OMEGA * delta) * dt) * decay;
          const rawNext = targetScroll + nextDelta;
          if (rawNext <= 0) {
            scrollProgress = 0;
            scrollVelocity = 0;
          } else if (rawNext >= 1) {
            scrollProgress = 1;
            scrollVelocity = 0;
          } else {
            scrollProgress = rawNext;
            scrollVelocity =
              (scrollVelocity -
                (scrollVelocity + SCROLL_SPRING_OMEGA * delta) * SCROLL_SPRING_OMEGA * dt) *
              decay;
          }
        }
        sampleScrollPose(scrollProgress, pose);
      } else {
        const next = target.current;
        pose.x += (next.x - pose.x) * ease;
        pose.y += (next.y - pose.y) * ease;
        pose.span += (next.span - pose.span) * ease;
        pose.tilt += (next.tilt - pose.tilt) * ease;
        pose.twist += (next.twist - pose.twist) * ease;
        pose.spread += (next.spread - pose.spread) * ease;
        pose.orbit += (next.orbit - pose.orbit) * ease;
      }

      pull += ((pointerInside && !still ? 1 : 0) - pull) * ease;

      const palette = themeRef.current === 'dark' ? DARK_PALETTE : LIGHT_PALETTE;
      const bucketData = mobile.matches ? field.mobileBuckets : field.desktopBuckets;
      const order = bucketData.order;
      const offsets = bucketData.offsets;
      const scale = Math.min(width * 0.86, height * 1.12);
      const size = Math.max(0.82, Math.min(1.5, scale / 585));
      const centerX = width / 2 + pose.x * scale;
      const centerY = height / 2 + (pose.y + 0.012 * Math.sin(time * 0.5)) * scale;
      const tilt = pose.tilt + 0.032 * Math.sin(time * 0.32);
      const cos = Math.cos(tilt) * scale;
      const sin = Math.sin(tilt) * scale;
      const twist = pose.twist + 0.08 * Math.sin(time * 0.43);
      const scrollSpin = scrollProgress * Math.PI * 1.25;
      const scrollWaveAngle = scrollProgress * TAU;
      const sinScrollWave = Math.sin(scrollWaveAngle);
      const cosScrollWave = Math.cos(scrollWaveAngle);
      const lens = 1 / (scale * 0.28) ** 2;
      const pointerOffX = pointerX - width * 0.5;
      const pointerOffY = pointerY - height * 0.5;
      const ambientDrift = scale * 0.026;
      const shellDrift = scale * 0.006;

      ctx.globalAlpha = 1;
      ctx.clearRect(0, 0, width, height);

      for (let b = 0; b < BUCKET_COUNT; b++) {
        const start = offsets[b] as number;
        const end = offsets[b + 1] as number;
        if (start === end) continue;
        const band = Math.floor(b / INK_COUNT);
        const ink = b - band * INK_COUNT;
        ctx.strokeStyle = palette.inks[ink] as string;
        ctx.lineWidth = BAND_LINE_WIDTHS[band] as number;
        ctx.globalAlpha = palette.bandAlphas[band] as number;
        ctx.beginPath();

        for (let k = start; k < end; k++) {
          const i = order[k] as number;
          const kind = field.layerKind[i] as number;
          const ambient = kind === 0;
          const z = field.depth[i] as number;
          const phase = field.phase[i] as number;
          const wave = phase + time * (0.42 + z * 0.12);
          let x = field.x[i] as number;
          let y = field.y[i] as number;

          if (kind === 1) {
            const t = phase + 0.035 * time + scrollSpin * 0.42;
            const a = t + 0.22 * Math.sin(2 * t);
            x = (0.51 * Math.cos(a) + 0.009 * z) * pose.orbit;
            y =
              (0.12 * Math.sin(a) - 0.14 * Math.cos(a) + 0.04 * Math.cos(3 * a) + 0.012 * z) *
              pose.orbit;
          }

          if (ambient) {
            const parallaxShift = scrollProgress * height * (0.72 + 0.48 * (z + 1));
            const rawY = (y + 0.5) * height - parallaxShift;
            const sway =
              sinScrollWave * (field.cosPhase[i] as number) +
              cosScrollWave * (field.sinPhase[i] as number);
            x = (x + 0.5) * width + sway * width * 0.022;
            y = ((rawY % height) + height) % height;
          } else {
            const burst = 1 + pose.spread * (field.burstFactor[i] as number);
            const u = (x * pose.span + twist * y * (0.32 + x * 0.4)) * burst;
            const v = (y + twist * (0.66 * x * x - 0.04 + z * 0.024)) * burst;
            x = centerX + u * cos - v * sin;
            y = centerY + u * sin + v * cos;
          }

          const drift = ambient ? ambientDrift : shellDrift;
          x += drift * Math.cos(wave);
          y += drift * Math.sin(wave);

          let focus = 0;
          if (pull > 0.001) {
            const dx = pointerX - x;
            const dy = pointerY - y;
            const distTerm = 1 - (dx * dx + dy * dy) * lens;
            if (distTerm > 0) focus = pull * distTerm * distTerm;
            const parallax = pull * (0.016 + z * 0.02);
            x += pointerOffX * parallax + (dx * 0.17 - dy * 0.08) * focus;
            y += pointerOffY * parallax + (dy * 0.17 + dx * 0.08) * focus;
          }

          const angle =
            phase + time * 0.15 * z + scrollSpin * (ambient ? 0.26 : 0.52) * z + focus * 0.55;
          const radius = (field.radius[i] as number) * size;
          const ax = radius * Math.cos(angle);
          const ay = radius * Math.sin(angle);
          ctx.moveTo(x + ax, y + ay);
          ctx.lineTo(x - ax * 0.5 - ay * SIN_120, y - ay * 0.5 + ax * SIN_120);
          ctx.lineTo(x - ax * 0.5 + ay * SIN_120, y - ay * 0.5 - ax * SIN_120);
          ctx.closePath();
        }
        ctx.stroke();
      }
      if (!ready) {
        canvas.dataset.constellationReady = 'true';
        ready = true;
      }
      if (scrollTrackRef?.current) {
        const settled = Math.abs(scrollProgress - targetScroll) < 0.002;
        const deltaPhase = Math.abs(scrollProgress - lastWrittenPhase);
        if (deltaPhase >= 0.035 || (settled && deltaPhase >= 0.005)) {
          lastWrittenPhase = scrollProgress;
          canvas.dataset.scrollPhase = scrollProgress.toFixed(3);
        }
      }
      if (!still) frame = requestAnimationFrame(draw);
    };

    const refresh = () => {
      cancelAnimationFrame(frame);
      previous = 0;
      if (visible && document.visibilityState === 'visible' && width && height) {
        frame = requestAnimationFrame(draw);
      }
    };
    redraw.current = () => {
      if (reduced.matches) refresh();
    };

    const updateScrollFromWindow = () => {
      if (scrollTrackRef?.current) {
        const sy = window.scrollY;
        targetScroll = Math.max(0, Math.min(1, (sy - trackTopDoc) / trackSpan));
        // Keep sticky canvas viewport top in sync without forcing layout reads during scroll.
        rectTop = Math.max(0, trackTopDoc - sy);
        if (reduced.matches) refresh();
      } else {
        targetScroll = 0;
      }
    };

    const measureTrack = () => {
      const rect = canvas.getBoundingClientRect();
      rectLeft = rect.left;
      rectTop = rect.top;
      const trackEl = scrollTrackRef?.current;
      if (trackEl) {
        const tr = trackEl.getBoundingClientRect();
        trackTopDoc = tr.top + window.scrollY;
        trackSpan = Math.max(1, tr.height - window.innerHeight);
      }
      updateScrollFromWindow();
    };

    const resize = () => {
      const nextW = canvas.clientWidth;
      const nextH = canvas.clientHeight;
      measureTrack();
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const nextBufW = Math.round(nextW * dpr);
      const nextBufH = Math.round(nextH * dpr);
      if (
        nextW === width &&
        nextH === height &&
        canvas.width === nextBufW &&
        canvas.height === nextBufH
      ) {
        return;
      }
      width = nextW;
      height = nextH;
      canvas.width = nextBufW;
      canvas.height = nextBufH;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.lineJoin = 'bevel';
      refresh();
    };
    const move = (event: PointerEvent) => {
      if (!fine.matches || reduced.matches || event.pointerType === 'touch') return;
      pointerX = event.clientX - rectLeft;
      pointerY = event.clientY - rectTop;
      pointerInside = true;
    };
    const leave = () => {
      pointerInside = false;
    };
    const canvasObserver = new ResizeObserver(resize);
    const trackObserver = new ResizeObserver(measureTrack);
    const intersection = new IntersectionObserver((entries) => {
      for (const entry of entries) visible = entry.isIntersecting;
      measureTrack();
      refresh();
    });
    canvasObserver.observe(canvas);
    if (scrollTrackRef?.current) trackObserver.observe(scrollTrackRef.current);
    intersection.observe(canvas);
    window.addEventListener('scroll', updateScrollFromWindow, { passive: true });
    window.addEventListener('resize', measureTrack, { passive: true });
    document.addEventListener('visibilitychange', refresh);
    reduced.addEventListener('change', refresh);
    mobile.addEventListener('change', refresh);
    fine.addEventListener('change', leave);
    surface.addEventListener('pointermove', move, { passive: true });
    surface.addEventListener('pointerleave', leave, { passive: true });
    return () => {
      redraw.current = null;
      cancelAnimationFrame(frame);
      canvasObserver.disconnect();
      trackObserver.disconnect();
      intersection.disconnect();
      window.removeEventListener('scroll', updateScrollFromWindow);
      window.removeEventListener('resize', measureTrack);
      document.removeEventListener('visibilitychange', refresh);
      reduced.removeEventListener('change', refresh);
      mobile.removeEventListener('change', refresh);
      fine.removeEventListener('change', leave);
      surface.removeEventListener('pointermove', move);
      surface.removeEventListener('pointerleave', leave);
    };
  }, [containerRef, scrollTrackRef]);

  const classes = cn('pointer-events-none absolute inset-0 block size-full', className);
  if (fallback) {
    return (
      <div
        aria-hidden="true"
        data-constellation-theme={resolvedTheme}
        className={cn(classes, 'bg-stage-bg')}
      />
    );
  }
  return (
    <canvas
      ref={canvasRef}
      aria-hidden="true"
      tabIndex={-1}
      data-constellation-theme={resolvedTheme}
      style={{ transform: 'translate3d(0, 0, 0)' }}
      className={classes}
    />
  );
}
