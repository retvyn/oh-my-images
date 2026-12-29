import * as React from 'react';
import { BRAND_MARK_PATH_D } from '@/components/ui/kit-primitives';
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

export function PrismMark(p: { className?: string; size?: number }) {
  const size = p.size ?? 16;
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      data-brand-mark="prism"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="currentColor"
      className={cn('inline-block shrink-0', p.className)}
    >
      <path d={BRAND_MARK_PATH_D} fillRule="evenodd" clipRule="evenodd" />
    </svg>
  );
}
