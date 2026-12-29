import * as React from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import * as I from '@/components/ui/icons';
import { cn, getInitials } from '@/lib/utils';

export type P<T extends React.ElementType> = React.ComponentProps<T>;
export type RN = React.ReactNode;
export type SO<K extends string> = Partial<Record<K, string>>;
export type RO<K extends string> = Partial<Record<K, RN>>;
export type BO<K extends string> = Partial<Record<K, boolean>>;
export type IconLike = RN | React.ComponentType<{ className?: string }>;
export type OptInput<V extends string = string> =
  { value: V; label: string } | readonly [V, string];
export type DlRow = readonly [string, RN, string?];
export type PagedLike<T = unknown> = {
  items: T[];
  page: number;
  totalPages: number;
  setPage: (n: number) => void;
  meta: { total: number };
  query?: { isLoading: boolean; isError: boolean; error: Error | null };
};

const el =
  <T extends React.ElementType>(Tag: T, base: string) =>
  ({ className, ...p }: P<T>) => {
    const C = Tag as React.ElementType;
    return <C className={cn(base, className)} {...p} />;
  };

function isIconComponent(ic: IconLike): ic is React.ComponentType<{ className?: string }> {
  return (
    !React.isValidElement(ic) &&
    (typeof ic === 'function' || (typeof ic === 'object' && ic !== null && 'render' in ic))
  );
}

export const renderIcon = (ic?: IconLike, cls = 'h-4 w-4 shrink-0'): RN => {
  if (!ic) return null;
  if (isIconComponent(ic)) {
    const Icon = ic;
    return <Icon className={cls} />;
  }
  return ic;
};

export const bindOpen = <T,>(v: T | null | undefined, set: (n: null) => void) => ({
  open: Boolean(v),
  onOpenChange: (o: boolean) => !o && set(null),
});

const TOOLTIP_OPEN_DELAY_MS = 300;
const TOOLTIP_COOL_DELAY_MS = 450;
const TOOLTIP_OFFSET_PX = 8;
const TOOLTIP_SIDE_OFFSET_PX = 12;
const TOOLTIP_RAIL_CLEAR_MAX_PX = 24;
const TOOLTIP_VIEWPORT_PAD_PX = 8;

type TooltipSide = 'top' | 'bottom' | 'left' | 'right';
type TooltipTriggerProps = {
  onPointerEnter?: React.PointerEventHandler<HTMLElement>;
  onPointerLeave?: React.PointerEventHandler<HTMLElement>;
  onPointerDown?: React.PointerEventHandler<HTMLElement>;
  onFocus?: React.FocusEventHandler<HTMLElement>;
  onBlur?: React.FocusEventHandler<HTMLElement>;
  'aria-describedby'?: string;
};

let warm = false;
let coolTimer: ReturnType<typeof setTimeout> | null = null;
let activeCount = 0;

const supportsPopover = () =>
  typeof HTMLElement !== 'undefined' && typeof HTMLElement.prototype.showPopover === 'function';

const InsideTooltipCtx = React.createContext(false);

function isTouchOnlyDevice(): boolean {
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(hover: none)').matches
  );
}

function computeTooltipPos(
  target: HTMLElement,
  tipW: number,
  tipH: number,
  side: TooltipSide,
): { top: number; left: number } {
  const anchor = target.getBoundingClientRect();
  const aside = target.closest?.('aside')?.getBoundingClientRect();
  const rail = aside && aside.width > 0 ? aside : null;
  const vw = typeof window !== 'undefined' ? window.innerWidth : 0;
  const vh = typeof window !== 'undefined' ? window.innerHeight : 0;
  const gap = TOOLTIP_OFFSET_PX;
  const pad = TOOLTIP_VIEWPORT_PAD_PX;
  let x = anchor.left + (anchor.width - tipW) / 2;
  let y = anchor.top + (anchor.height - tipH) / 2;
  if (side === 'top') {
    y = anchor.top - tipH - gap;
    if (y < pad && anchor.bottom + gap + tipH <= vh - pad) y = anchor.bottom + gap;
  } else if (side === 'bottom') {
    y = anchor.bottom + gap;
    if (y + tipH > vh - pad && anchor.top - gap - tipH >= pad) y = anchor.top - tipH - gap;
  } else {
    const clearRight =
      rail && rail.right > anchor.right && rail.right - anchor.right <= TOOLTIP_RAIL_CLEAR_MAX_PX;
    const clearLeft =
      rail && anchor.left > rail.left && anchor.left - rail.left <= TOOLTIP_RAIL_CLEAR_MAX_PX;
    const rightX = clearRight ? rail.right + gap : anchor.right + TOOLTIP_SIDE_OFFSET_PX;
    const leftX = (clearLeft ? rail.left - gap : anchor.left - TOOLTIP_SIDE_OFFSET_PX) - tipW;
    if (side === 'left') {
      x = leftX;
      if (x < pad && rightX + tipW <= vw - pad) x = rightX;
    } else {
      x = rightX;
      if (x + tipW > vw - pad && leftX >= pad) x = leftX;
    }
  }
  return {
    top: Math.round(Math.max(pad, Math.min(y, Math.max(pad, vh - tipH - pad)))),
    left: Math.round(Math.max(pad, Math.min(x, Math.max(pad, vw - tipW - pad)))),
  };
}

// Defined here rather than kit-overlay.tsx to avoid an import cycle with Button;
// re-exported from kit-overlay.tsx and kit.tsx.
export function Tooltip(p: {
  content: React.ReactNode;
  side?: 'top' | 'bottom' | 'left' | 'right';
  disabled?: boolean;
  className?: string;
  children: React.ReactElement;
}) {
  const inside = React.useContext(InsideTooltipCtx);
  const tipId = React.useId();
  const tipRef = React.useRef<HTMLDivElement>(null);
  const anchorRef = React.useRef<HTMLElement | null>(null);
  const openTimerRef = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  const focusResetRef = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  const isOpenRef = React.useRef(false);
  const ignoreFocusRef = React.useRef(false);
  const lastPointerTypeRef = React.useRef<string>('');
  const [state, setState] = React.useState({ open: false, instant: false, top: 0, left: 0 });
  const side = p.side ?? 'top';
  const isDisabled = Boolean(p.disabled || !p.content || inside);

  const close = React.useCallback(() => {
    if (openTimerRef.current !== null) {
      clearTimeout(openTimerRef.current);
      openTimerRef.current = null;
    }
    if (isOpenRef.current) {
      isOpenRef.current = false;
      activeCount = Math.max(0, activeCount - 1);
      if (activeCount === 0) {
        if (coolTimer !== null) clearTimeout(coolTimer);
        coolTimer = setTimeout(() => {
          warm = false;
          coolTimer = null;
        }, TOOLTIP_COOL_DELAY_MS);
      }
    }
    setState((prev) => (prev.open ? { ...prev, open: false } : prev));
  }, []);

  const openNow = React.useCallback(
    (target: HTMLElement, instant: boolean) => {
      if (coolTimer !== null) {
        clearTimeout(coolTimer);
        coolTimer = null;
      }
      if (!isOpenRef.current) {
        isOpenRef.current = true;
        activeCount += 1;
      }
      warm = true;
      anchorRef.current = target;
      const pos = computeTooltipPos(target, 0, 0, side);
      setState({ open: true, instant, top: pos.top, left: pos.left });
    },
    [side],
  );

  const scheduleOpen = React.useCallback(
    (target: HTMLElement) => {
      anchorRef.current = target;
      if (openTimerRef.current !== null) {
        clearTimeout(openTimerRef.current);
        openTimerRef.current = null;
      }
      if (warm) {
        openNow(target, true);
        return;
      }
      openTimerRef.current = setTimeout(() => {
        openTimerRef.current = null;
        openNow(target, false);
      }, TOOLTIP_OPEN_DELAY_MS);
    },
    [openNow],
  );

  React.useEffect(() => {
    if (isDisabled) close();
  }, [isDisabled, close]);

  React.useEffect(
    () => () => {
      if (focusResetRef.current !== null) {
        clearTimeout(focusResetRef.current);
        focusResetRef.current = null;
      }
      close();
    },
    [close],
  );

  React.useEffect(() => {
    if (!state.open || typeof document === 'undefined' || typeof window === 'undefined') return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') close();
    };
    const onScroll = () => close();
    document.addEventListener('keydown', onKey);
    window.addEventListener('scroll', onScroll, { capture: true, passive: true });
    window.addEventListener('resize', onScroll, { passive: true });
    return () => {
      document.removeEventListener('keydown', onKey);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', onScroll);
    };
  }, [state.open, close]);

  React.useLayoutEffect(() => {
    if (!state.open) return;
    const tip = tipRef.current;
    const anchor = anchorRef.current;
    if (!tip || !anchor) return;
    const hasPopover = supportsPopover();
    if (hasPopover) {
      try {
        if (!tip.matches?.(':popover-open')) tip.showPopover();
      } catch {
        try {
          tip.showPopover();
        } catch {
          /* jsdom / detached guard */
        }
      }
    }
    const next = computeTooltipPos(anchor, tip.offsetWidth, tip.offsetHeight, side);
    setState((prev) =>
      prev.open && (prev.top !== next.top || prev.left !== next.left)
        ? { ...prev, top: next.top, left: next.left }
        : prev,
    );
    return () => {
      if (hasPopover) {
        try {
          if (tip.matches?.(':popover-open')) tip.hidePopover();
        } catch {
          /* detached guard */
        }
      }
    };
  }, [state.open, side]);

  if (inside || !React.isValidElement(p.children)) return p.children;

  const child = p.children as React.ReactElement<TooltipTriggerProps>;
  const cp = child.props;
  const describedBy =
    !isDisabled && state.open
      ? cp['aria-describedby']
        ? `${cp['aria-describedby']} ${tipId}`
        : tipId
      : cp['aria-describedby'];

  const trigger = isDisabled
    ? child
    : React.cloneElement(child, {
        'aria-describedby': describedBy,
        onPointerEnter: (e: React.PointerEvent<HTMLElement>) => {
          cp.onPointerEnter?.(e);
          lastPointerTypeRef.current = e.pointerType;
          if (e.pointerType === 'touch' || isTouchOnlyDevice()) return;
          scheduleOpen(e.currentTarget);
        },
        onPointerLeave: (e: React.PointerEvent<HTMLElement>) => {
          cp.onPointerLeave?.(e);
          if (e.pointerType === 'touch') return;
          close();
        },
        onPointerDown: (e: React.PointerEvent<HTMLElement>) => {
          cp.onPointerDown?.(e);
          lastPointerTypeRef.current = e.pointerType;
          ignoreFocusRef.current = true;
          if (focusResetRef.current !== null) clearTimeout(focusResetRef.current);
          focusResetRef.current = setTimeout(() => {
            ignoreFocusRef.current = false;
            if (lastPointerTypeRef.current === 'touch') lastPointerTypeRef.current = '';
            focusResetRef.current = null;
          }, 300);
          close();
        },
        onFocus: (e: React.FocusEvent<HTMLElement>) => {
          cp.onFocus?.(e);
          if (ignoreFocusRef.current || isTouchOnlyDevice()) return;
          if (lastPointerTypeRef.current === 'touch') {
            let isKeyboardFocus = false;
            try {
              isKeyboardFocus = Boolean(e.currentTarget.matches?.(':focus-visible'));
            } catch {
              isKeyboardFocus = false;
            }
            if (!isKeyboardFocus) return;
            lastPointerTypeRef.current = '';
          }
          scheduleOpen(e.currentTarget);
        },
        onBlur: (e: React.FocusEvent<HTMLElement>) => {
          cp.onBlur?.(e);
          if (lastPointerTypeRef.current === 'touch') lastPointerTypeRef.current = '';
          close();
        },
      });

  const portal =
    !isDisabled && state.open && typeof document !== 'undefined' && document.body
      ? createPortal(
          <div
            ref={tipRef}
            id={tipId}
            role="tooltip"
            popover={supportsPopover() ? 'manual' : undefined}
            data-side={side}
            data-instant={state.instant ? 'true' : undefined}
            className={cn(
              'vercel-elevated type-vercel-mono pointer-events-none fixed inset-auto z-50 m-0 overflow-visible rounded-card border-0 px-2 py-1 leading-snug whitespace-nowrap text-popover-foreground [background-clip:padding-box] [text-box:normal]',
              state.instant
                ? 'duration-0'
                : 'scale-100 opacity-100 transition-[transform,scale,opacity] duration-150 ease-snappy starting:scale-[0.96] starting:opacity-0',
              p.className,
            )}
            style={{
              top: `${state.top}px`,
              left: `${state.left}px`,
              transitionDuration: state.instant ? '0ms' : undefined,
            }}
          >
            {p.content}
          </div>,
          document.body,
        )
      : null;

  return (
    <InsideTooltipCtx value>
      {trigger}
      {portal}
    </InsideTooltipCtx>
  );
}

const INP =
  'block w-full box-border rounded-md border border-input bg-input-bg px-3 text-sm text-foreground placeholder:text-muted-foreground [background-clip:padding-box] transition-[border-color,background-color,color] duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50';
const C = {
  tbl: 'w-full caption-bottom text-sm tabular-nums [&_thead]:bg-muted/50 [&_tr]:border-b [&_tr]:border-border [&_tbody_tr:last-child]:border-0 [&_tbody_tr:hover]:bg-muted/40 [&_tr[data-state=selected]]:bg-muted/70 [&_th]:h-10 [&_th]:px-3 [:where(&_th)]:text-left [&_th]:align-middle [&_th]:type-vercel-mono [&_th]:text-muted-foreground [&_td]:px-3 [&_td]:py-2 [&_td]:align-middle',
  btn: 'hit-target text-box-trim relative inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-button text-sm font-medium tracking-[-0.011em] [background-clip:padding-box] transition-[transform,scale,background-color,border-color,color,opacity] duration-[160ms] ease-snappy active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:size-4 [&_svg]:shrink-0',
  bdg: 'text-box-trim inline-flex items-center gap-1 rounded-inset-1 border px-2 py-1 text-xs font-normal leading-4 tabular-nums [background-clip:padding-box]',
  empty:
    'vercel-card flex flex-col items-center justify-center rounded-card bg-card px-card py-band text-center [background-clip:padding-box]',
  alert:
    'flex w-full items-start gap-inline-loose rounded-card border px-card-sm py-cell text-sm [background-clip:padding-box]',
  avatar:
    'relative flex h-8 w-8 shrink-0 overflow-hidden rounded-full border border-border bg-badge-surface [background-clip:padding-box]',
  logo: 'h-6 w-6 shrink-0 select-none',
  prog: 'relative h-2 w-full overflow-hidden rounded-full bg-secondary',
  boxFoot: 'flex items-center justify-between gap-inline border-t border-border px-card py-card-sm',
};
const TINT = {
  default: 'border-border bg-card text-foreground',
  destructive: 'status-tint text-destructive',
  success: 'border-terminal-green/30 bg-badge-surface text-terminal-green',
  warning: 'status-tint text-warning',
  info: 'border-border-strong bg-muted text-secondary-foreground',
} as const;
const BADGE_V = {
  ...TINT,
  default: 'border-border bg-badge-surface text-foreground',
  secondary: 'border-border bg-muted text-secondary-foreground',
  outline: 'border-border bg-transparent text-secondary-foreground',
} as const;
const BTN_V = {
  default: 'bg-primary text-primary-foreground hover:opacity-90',
  neutral: 'bg-control-active text-control-active-foreground hover:opacity-90',
  destructive: 'bg-destructive text-destructive-foreground hover:opacity-90',
  outline:
    'border border-border bg-transparent text-secondary-foreground hover:border-border-strong hover:bg-muted/70 hover:text-foreground',
  secondary: 'border border-border bg-badge-surface text-foreground hover:bg-muted',
  ghost: 'text-secondary-foreground hover:bg-muted/70 hover:text-foreground',
  link: 'text-foreground underline-offset-4 hover:underline',
} as const;
const BTN_S = {
  default: 'h-9 px-4 py-2 text-sm',
  sm: 'h-8 rounded-button px-3 text-caption',
  lg: 'h-10 rounded-button px-4 text-sm',
  icon: 'h-9 w-9',
  'icon-sm': 'h-8 w-8',
} as const;

export type BadgeProps = P<'div'> & { variant?: keyof typeof BADGE_V; icon?: IconLike };
export type ButtonVariant = keyof typeof BTN_V;
export type ButtonSize = keyof typeof BTN_S;
export type ButtonProps = P<'button'> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
  icon?: IconLike;
  rightIcon?: IconLike;
  loading?: boolean;
  label?: string;
};

export const Card = el(
  'div',
  'vercel-card rounded-card bg-card text-card-foreground [background-clip:padding-box]',
);
export const Input = el('input', `${INP} h-9 py-1`);
export const Textarea = el(
  'textarea',
  `${INP} field-sizing-content min-h-24 max-h-60 resize-y py-2`,
);
export const Label = el(
  'label',
  'text-box-trim block text-sm font-medium leading-none peer-disabled:opacity-70',
);
export const Skeleton = el('div', 'animate-pulse rounded-card bg-muted');
export const Table = ({ className, ...p }: P<'table'>) => (
  <div className="relative w-full overflow-x-auto">
    <table className={cn(C.tbl, className)} {...p} />
  </div>
);
export const Badge = ({ className, variant = 'default', icon, children, ...p }: BadgeProps) => (
  <div className={cn(C.bdg, BADGE_V[variant], className)} {...p}>
    {renderIcon(icon, 'h-3 w-3 shrink-0')}
    {children}
  </div>
);
export const mono = (v: RN, cls?: string) => (
  <span className={cn('font-mono text-xs tabular-nums', cls)}>{v ?? '—'}</span>
);
export const sub = (a: RN, b?: RN, cls?: string) => (
  <div className={cls}>
    <p className="font-medium">{a}</p>
    {b && <p className="line-clamp-1 text-xs text-muted-foreground">{b}</p>}
  </div>
);
export const btnClass = (v: ButtonVariant = 'default', s: ButtonSize = 'default', cls?: string) =>
  cn(C.btn, BTN_V[v], BTN_S[s], cls);

export function Button(props: ButtonProps) {
  const {
    className,
    variant,
    size,
    icon,
    rightIcon,
    loading,
    label,
    disabled,
    type = 'button',
    title,
    'aria-label': aria,
    children,
    ...p
  } = props;
  const cls = btnClass(variant, size, className);
  const isIconSize = size === 'icon' || size === 'icon-sm';
  const hasChildren = children !== undefined && children !== null && children !== false;
  const isIconOnly = isIconSize || !hasChildren;
  const tip = isIconOnly ? (label ?? title ?? aria) : (label ?? title);
  const isDisabled = Boolean(disabled || loading);
  const accessibleLabel = aria ?? label ?? (isIconOnly ? tip : undefined);
  const btn = (
    <button
      type={type}
      disabled={isDisabled}
      aria-label={accessibleLabel}
      title={tip ? undefined : (title ?? label)}
      className={cls}
      {...p}
    >
      {loading !== undefined && !icon && hasChildren ? (
        <span className="morph-icon-slot">
          <span
            className="morph-icon-layer gap-2"
            data-active={String(!loading)}
            aria-hidden={loading || undefined}
          >
            {children}
          </span>
          <span
            className="morph-icon-layer"
            data-active={String(Boolean(loading))}
            aria-hidden={!loading || undefined}
          >
            <I.Loader2 className={cn('h-4 w-4 shrink-0', loading && 'animate-spin')} />
          </span>
        </span>
      ) : (
        <>
          {loading !== undefined && (icon || loading) ? (
            <span className="morph-icon-slot h-4 w-4 shrink-0">
              <span
                className="morph-icon-layer"
                data-active={String(!loading)}
                aria-hidden={loading || undefined}
              >
                {icon ? renderIcon(icon) : <span className="h-4 w-4 shrink-0" />}
              </span>
              <span
                className="morph-icon-layer"
                data-active={String(Boolean(loading))}
                aria-hidden={!loading || undefined}
              >
                <I.Loader2 className={cn('h-4 w-4 shrink-0', loading && 'animate-spin')} />
              </span>
            </span>
          ) : (
            renderIcon(icon)
          )}
          {children}
        </>
      )}
      {renderIcon(rightIcon)}
    </button>
  );
  return tip ? (
    <Tooltip content={tip} disabled={isDisabled}>
      {btn}
    </Tooltip>
  ) : (
    btn
  );
}

export function RefreshBtn(p: {
  loading: boolean;
  onClick: () => void;
  text?: boolean;
  className?: string;
}) {
  const lbl = useTranslation().t('common.refresh');
  return (
    <Button
      variant="outline"
      size={p.text ? 'sm' : 'icon'}
      loading={p.loading}
      label={p.text ? undefined : lbl}
      icon={I.RefreshCw}
      onClick={p.onClick}
      className={p.className}
    >
      {p.text ? lbl : null}
    </Button>
  );
}

export const BRAND_MARK_PATH_D = 'M12 2.4L21.6 19.8H2.4L12 2.4ZM12 7.8L6.8 17.2H17.2L12 7.8Z';

export function BrandLogo({ src, className }: SO<'src' | 'className'>) {
  const gradId = React.useId();
  const [bad, setBad] = React.useState<string>();
  const custom = src?.trim();
  if (custom && bad !== custom) {
    return (
      <img
        src={custom}
        alt=""
        aria-hidden="true"
        data-brand-logo="true"
        width={24}
        height={24}
        decoding="async"
        onError={() => setBad(custom)}
        className={cn(C.logo, 'object-contain', className)}
      />
    );
  }
  return (
    <svg
      viewBox="0 0 24 24"
      width={24}
      height={24}
      fill="none"
      aria-hidden="true"
      data-brand-logo="true"
      className={cn(C.logo, className)}
    >
      <defs>
        <linearGradient id={gradId} x1="3" y1="2" x2="21" y2="20" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#8052ff" />
          <stop offset="52%" stopColor="#4f70e5" />
          <stop offset="100%" stopColor="#15846e" />
        </linearGradient>
      </defs>
      <path d={BRAND_MARK_PATH_D} fillRule="evenodd" clipRule="evenodd" fill={`url(#${gradId})`} />
    </svg>
  );
}
export function UserAvatar(p: SO<'src' | 'alt' | 'className'> & { name: string }) {
  const [bad, setBad] = React.useState<string>();
  return (
    <span className={cn(C.avatar, p.className)}>
      {p.src && bad !== p.src ? (
        <img
          src={p.src}
          alt={p.alt ?? p.name}
          width={32}
          height={32}
          loading="lazy"
          decoding="async"
          onError={() => setBad(p.src)}
          className="h-full w-full object-cover"
        />
      ) : (
        <span className="text-box-trim flex h-full w-full items-center justify-center text-xs font-medium">
          {getInitials(p.name)}
        </span>
      )}
    </span>
  );
}
export const EmptyState = (
  p: RO<'action'> & { icon?: IconLike; title: RN; className?: string },
) => (
  <div className={cn(C.empty, p.className)}>
    {p.icon && (
      <div className="mb-3 text-muted-foreground/50">{renderIcon(p.icon, 'h-8 w-8 shrink-0')}</div>
    )}
    <p className="text-box-trim text-sm font-medium">{p.title}</p>
    {p.action && <div className="mt-4">{p.action}</div>}
  </div>
);
const ALERT_IC = {
  default: 'text-muted-foreground',
  destructive: 'text-destructive',
  success: 'text-terminal-green',
  warning: 'text-warning',
  info: 'text-secondary-foreground',
} as const;
export const AlertBox = (
  p: RO<'title' | 'children'> & {
    variant?: keyof typeof TINT;
    icon?: IconLike;
    className?: string;
  },
) => {
  const v = p.variant ?? 'default';
  return (
    <div
      role="alert"
      className={cn(
        C.alert,
        (!p.title || p.children === undefined) && 'items-center',
        'border-border bg-card text-foreground',
        p.className,
      )}
    >
      {p.icon && (
        <span
          className={cn(
            'shrink-0',
            ALERT_IC[v],
            Boolean(p.title && p.children !== undefined) && 'mt-1',
          )}
        >
          {renderIcon(p.icon)}
        </span>
      )}
      <div className="min-w-0 flex-1 space-y-1">
        {p.title && (
          <h5
            className={cn('text-box-trim font-medium leading-snug', v !== 'default' && ALERT_IC[v])}
          >
            {p.title}
          </h5>
        )}
        {p.children !== undefined && (
          <div className="text-xs leading-relaxed text-secondary-foreground">{p.children}</div>
        )}
      </div>
    </div>
  );
};
export function ErrAlert(p: RO<'title' | 'msg'> & { onRetry?: () => void; className?: string }) {
  const { t } = useTranslation();
  return (
    <AlertBox variant="destructive" icon={I.AlertCircle} title={p.title} className={p.className}>
      <div className={p.onRetry ? 'flex items-center justify-between gap-3' : undefined}>
        <span>{p.msg}</span>
        {p.onRetry && (
          <Button variant="outline" size="sm" onClick={p.onRetry}>
            {t('common.retry')}
          </Button>
        )}
      </div>
    </AlertBox>
  );
}
export const Box = (
  p: RO<'title' | 'desc' | 'right' | 'footer' | 'children'> &
    SO<'className' | 'bodyCls'> & { icon?: IconLike },
) => {
  const head = Boolean(p.title || p.desc || p.right);
  return (
    <Card className={p.className}>
      {head && (
        <div
          className={cn(
            'flex flex-col gap-1 p-6 pb-4',
            p.right && 'flex-row items-center justify-between gap-3',
          )}
        >
          <div className="min-w-0 space-y-1">
            {p.title && (
              <h3
                className={cn(
                  'type-heading text-box-trim text-body font-medium',
                  p.icon && 'flex items-center gap-2',
                )}
              >
                {renderIcon(p.icon, 'h-4 w-4 shrink-0 text-muted-foreground')}
                {p.title}
              </h3>
            )}
            {p.desc && <p className="text-sm text-muted-foreground">{p.desc}</p>}
          </div>
          {p.right}
        </div>
      )}
      {p.children !== undefined && (
        <div className={cn('p-6 pt-0', !head && 'pt-6', p.bodyCls)}>{p.children}</div>
      )}
      {p.footer && <div className={C.boxFoot}>{p.footer}</div>}
    </Card>
  );
};
export const Progress = (p: SO<'className' | 'indicatorClassName'> & { value?: number | null }) => {
  const c = Math.max(0, Math.min(100, Number(p.value ?? 0)));
  return (
    <div
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={c}
      className={cn(C.prog, p.className)}
    >
      <div
        className={cn(
          'h-full w-full bg-control-active transition-transform duration-200 ease-snappy',
          p.indicatorClassName,
        )}
        style={{ transform: `translateX(-${100 - c}%)` }}
      />
    </div>
  );
};
