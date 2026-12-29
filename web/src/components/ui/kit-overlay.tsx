import * as React from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import * as I from '@/components/ui/icons';
import {
  type BO,
  Button,
  type IconLike,
  type RN,
  type RO,
  renderIcon,
  Tooltip,
} from '@/components/ui/kit-primitives';
import { cn, isSafeHttpUrl, isSafeInternalPath } from '@/lib/utils';
import { useToastStore } from '@/stores/toast-store';

export { Tooltip } from '@/components/ui/kit-primitives';
export { showErrorToast, toast } from '@/stores/toast-store';

const supportsPopover = () =>
  typeof HTMLElement !== 'undefined' && typeof HTMLElement.prototype.showPopover === 'function';

const supportsAnchor = () =>
  supportsPopover() &&
  typeof CSS !== 'undefined' &&
  typeof CSS.supports === 'function' &&
  CSS.supports('position-anchor', '--a') &&
  CSS.supports('top', 'anchor(bottom)');

const openModalIds = new Set<string>();

const ITEM =
  'hit-target text-box-trim relative flex w-full cursor-default select-none items-center rounded-inset-1 py-1 text-left text-sm font-normal outline-none transition-[background-color,color,transform] duration-150 ease-snappy hover:bg-accent hover:text-accent-foreground focus:bg-accent focus:text-accent-foreground active:scale-[0.98] disabled:pointer-events-none disabled:opacity-40';
const C = {
  pop: 'vercel-elevated fixed inset-auto z-50 m-0 rounded-card border-0 bg-popover text-popover-foreground [background-clip:padding-box] pointer-events-none opacity-0 [transform:scale(0.98)] transition-[opacity,transform,display,overlay] transition-discrete duration-150 ease-snappy open:pointer-events-auto open:opacity-100 open:[transform:scale(1)] data-[popover-open=true]:pointer-events-auto data-[popover-open=true]:opacity-100 data-[popover-open=true]:[transform:scale(1)] data-[popover-open=false]:hidden starting:open:opacity-0 starting:open:[transform:scale(0.98)]',
  dlgBase:
    'vercel-elevated border-0 p-0 text-foreground [background-clip:padding-box] backdrop:bg-overlay backdrop:backdrop-blur-xs backdrop:animate-omi-fade-in',
  dlgCenter:
    'm-auto flex max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] max-w-lg flex-col overflow-hidden rounded-card bg-popover animate-omi-zoom-in',
  dlgLeft:
    'fixed inset-y-0 left-0 right-auto m-0 flex h-dvh max-h-dvh w-72 max-w-[85vw] flex-col overflow-hidden border-r border-border bg-background animate-omi-slide-left',
  dlgRight:
    'fixed inset-y-0 right-0 left-auto m-0 flex h-dvh max-h-dvh w-full max-w-sm flex-col overflow-hidden border-l border-border bg-background animate-omi-slide-right',
  toasts:
    'pointer-events-none fixed inset-auto bottom-0 right-0 z-[60] m-0 flex max-h-screen w-full flex-col gap-2 overflow-visible border-0 bg-transparent p-4 text-foreground sm:max-w-sm',
  toast:
    'vercel-elevated pointer-events-auto relative flex w-full items-start gap-2 rounded-card bg-popover p-4 pr-10 text-popover-foreground [background-clip:padding-box] animate-omi-zoom-in',
  tClose:
    'hit-target inline-flex h-8 w-8 items-center justify-center rounded-inset-1 text-muted-foreground transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
  menu: cn(ITEM, 'gap-2 px-2 [&_svg]:h-4 [&_svg]:w-4 [&_svg]:shrink-0'),
  closeBtn:
    'hit-target inline-flex h-8 w-8 items-center justify-center rounded-inset-1 text-muted-foreground transition-[background-color,color,transform] duration-150 ease-snappy hover:bg-accent hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
};

type AnchorStyle = React.CSSProperties & {
  positionAnchor?: string;
  positionTryFallbacks?: string;
  anchorName?: string;
};

type RowMenuItemBase = BO<'destructive' | 'sep'> & {
  id?: string;
  label: RN;
  icon?: IconLike;
};
export type RowMenuActionItem = RowMenuItemBase & {
  onClick: () => void;
  disabled?: boolean;
  href?: never;
  external?: never;
};
type RowMenuLinkItem = RowMenuItemBase & {
  href: string;
  external?: boolean;
  onClick?: never;
  disabled?: never;
};
export type RowMenuItem = RowMenuActionItem | RowMenuLinkItem;
export type AnchorTriggerProps = {
  ref: React.RefObject<HTMLButtonElement | null>;
  popoverTarget?: string;
  'aria-expanded': boolean;
  onClick?: () => void;
  style?: React.CSSProperties;
};
type ModalBaseProps = RO<'title' | 'description' | 'children'> &
  BO<'hideClose' | 'srHeader'> & {
    open: boolean;
    onOpenChange: (o: boolean) => void;
    icon?: IconLike;
    side?: 'left' | 'right';
    className?: string;
    bodyClassName?: string;
  };
export type FormModalProps = ModalBaseProps &
  RO<'submitLabel' | 'leftFooter'> &
  BO<'busy' | 'disabled'> & {
    onSubmit: () => void;
    footer?: never;
    closeBtn?: never;
  };
type DisplayModalProps = ModalBaseProps & {
  onSubmit?: never;
  submitLabel?: never;
  leftFooter?: never;
  busy?: never;
  disabled?: never;
  footer?: RN;
  closeBtn?: boolean;
};
export type ModalProps = FormModalProps | DisplayModalProps;

export function Modal(p: ModalProps) {
  const { t } = useTranslation();
  const id = React.useId();
  const dlgRef = React.useRef<HTMLDialogElement>(null);
  const innerRef = React.useRef<HTMLDivElement>(null);

  React.useLayoutEffect(() => {
    const dlg = dlgRef.current;
    if (!dlg || !p.open) return;
    openModalIds.add(id);
    if (typeof document !== 'undefined') {
      document.body.classList.add('omi-modal-open');
    }
    if (!dlg.open) {
      dlg.showModal();
      if (!dlg.querySelector('[autofocus]')) {
        innerRef.current?.focus({ preventScroll: true });
      }
    }
    return () => {
      openModalIds.delete(id);
      if (typeof document !== 'undefined' && openModalIds.size === 0) {
        document.body.classList.remove('omi-modal-open');
      }
      if (dlg.open) dlg.close();
    };
  }, [p.open, id]);

  if (!p.open) return null;

  const close = () => p.onOpenChange(false);
  const footer = p.onSubmit
    ? undefined
    : (p.footer ??
      (p.closeBtn ? (
        <Button variant="neutral" onClick={close}>
          {t('common.close')}
        </Button>
      ) : undefined));
  const dlgCls = cn(
    C.dlgBase,
    p.side === 'left' ? C.dlgLeft : p.side === 'right' ? C.dlgRight : C.dlgCenter,
    p.className,
  );
  const innerCls = cn(
    'relative flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain',
    p.side === 'left' ? 'p-0' : 'gap-4 p-6',
    p.bodyClassName,
  );
  const headCls = p.srHeader ? 'sr-only' : 'flex flex-col gap-1 text-left';
  const footBar = cn(
    'gap-bridge-row flex flex-wrap items-center gap-2',
    p.leftFooter ? 'justify-between' : 'justify-end',
  );

  return (
    <dialog
      ref={dlgRef}
      aria-labelledby={`${id}-t`}
      aria-describedby={p.description ? `${id}-d` : undefined}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) close();
      }}
      onKeyDown={(e) => {
        if (e.key === 'Escape' && e.target === e.currentTarget) close();
      }}
      className={dlgCls}
    >
      <div ref={innerRef} tabIndex={-1} className={cn(innerCls, 'outline-none')}>
        <div className={headCls}>
          <h2
            id={`${id}-t`}
            className="type-heading text-box-trim flex items-center gap-2 text-body font-medium"
          >
            {renderIcon(p.icon)}
            {p.title}
          </h2>
          {p.description && (
            <p id={`${id}-d`} className="text-sm text-muted-foreground">
              {p.description}
            </p>
          )}
        </div>
        {p.onSubmit ? (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              p.onSubmit?.();
            }}
            className="space-y-4"
          >
            {p.children}
            <div className={footBar}>
              {p.leftFooter}
              <div className="gap-bridge-row flex gap-2">
                <Button variant="outline" onClick={close}>
                  {t('common.cancel')}
                </Button>
                <Button type="submit" loading={p.busy} disabled={p.disabled}>
                  {p.submitLabel ?? t('common.save')}
                </Button>
              </div>
            </div>
          </form>
        ) : (
          p.children
        )}
        {footer && (
          <div className="gap-bridge-col-sm-row flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
            {footer}
          </div>
        )}
        {!p.hideClose && (
          <div className="absolute top-3 right-3">
            <Tooltip content={t('common.close')}>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={close}
                className={C.closeBtn}
              >
                <I.X className="h-4 w-4 shrink-0" />
              </button>
            </Tooltip>
          </div>
        )}
      </div>
    </dialog>
  );
}

export function AnchorPopoverPortal(p: {
  triggerRef: React.RefObject<HTMLButtonElement | null>;
  enabled: boolean;
  children: RN;
}) {
  if (!p.enabled || typeof document === 'undefined') {
    return p.children;
  }
  const host = p.triggerRef.current?.closest('dialog') ?? document.body;
  return createPortal(p.children, host);
}

export function useAnchorPopover(align: 'start' | 'center' | 'end' = 'end') {
  const uid = React.useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const popId = `omi-pop-${uid}`;
  const anchorName = `--omi-anc-${uid}`;
  const triggerRef = React.useRef<HTMLButtonElement>(null);
  const popRef = React.useRef<HTMLDivElement>(null);
  const [open, setOpen] = React.useState(false);
  const hasPopover = supportsPopover();
  const useAnchor = supportsAnchor();

  React.useLayoutEffect(() => {
    if (!open || useAnchor) return;
    let raf = 0;
    const place = () => {
      raf = 0;
      const r = triggerRef.current?.getBoundingClientRect();
      const pop = popRef.current;
      if (!r || !pop) return;
      const w = pop.offsetWidth || Math.max(r.width, 180);
      const h = pop.offsetHeight || 220;
      const left =
        align === 'end' ? r.right - w : align === 'center' ? r.left + r.width / 2 - w / 2 : r.left;
      const top =
        r.bottom + 4 + h > window.innerHeight && r.top - 4 > h
          ? Math.max(8, r.top - h - 4)
          : Math.min(r.bottom + 4, window.innerHeight - 40);
      const x = Math.round(Math.max(8, Math.min(left, window.innerWidth - w - 8)));
      const y = Math.round(top);
      // Direct DOM style update inside rAF/scroll avoids React re-render churn on scroll frames.
      pop.style.top = `${y}px`;
      pop.style.left = `${x}px`;
    };
    const schedule = () => {
      if (!raf) raf = window.requestAnimationFrame(place);
    };
    place();
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, { capture: true, passive: true });
    return () => {
      if (raf) window.cancelAnimationFrame(raf);
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
    };
  }, [open, align, useAnchor]);

  React.useEffect(() => {
    if (!open || hasPopover || typeof document === 'undefined') return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (popRef.current?.contains(target) || triggerRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open, hasPopover]);

  const close = React.useCallback(() => {
    const el = popRef.current;
    if (supportsPopover() && el && typeof el.hidePopover === 'function') {
      try {
        el.hidePopover();
      } catch {
        setOpen(false);
      }
    } else {
      setOpen(false);
    }
  }, []);

  const computedAnchorStyle: AnchorStyle = {
    positionAnchor: anchorName,
    top: 'calc(anchor(bottom) + var(--space-1))',
    ...(align === 'end'
      ? { right: 'anchor(right)', left: 'auto' }
      : align === 'center'
        ? { left: 'anchor(center)', translate: '-50% 0' }
        : { left: 'anchor(left)' }),
    positionTryFallbacks: 'flip-block, flip-inline',
  };
  const anchorStyle: React.CSSProperties | undefined = useAnchor ? computedAnchorStyle : undefined;

  const triggerAnchorStyle: AnchorStyle = { anchorName };
  const triggerProps: AnchorTriggerProps = hasPopover
    ? {
        ref: triggerRef,
        popoverTarget: popId,
        'aria-expanded': open,
        style: useAnchor ? triggerAnchorStyle : undefined,
      }
    : {
        ref: triggerRef,
        'aria-expanded': open,
        onClick: () => setOpen((prev) => !prev),
      };

  const popoverProps = hasPopover
    ? {
        id: popId,
        ref: popRef,
        popover: 'auto' as const,
        style: anchorStyle,
        onToggle: (e: React.ToggleEvent<HTMLDivElement>) => {
          setOpen(e.newState === 'open');
        },
      }
    : {
        id: popId,
        ref: popRef,
        'data-popover-open': open ? 'true' : 'false',
      };

  return { open, close, hasPopover, triggerRef, triggerProps, popoverProps, panelClassName: C.pop };
}

export function Menu(p: {
  trigger: (props: AnchorTriggerProps) => RN;
  align?: 'start' | 'center' | 'end';
  className?: string;
  header?: RN;
  items: RowMenuItem[];
}) {
  const { open, close, hasPopover, triggerRef, triggerProps, popoverProps, panelClassName } =
    useAnchorPopover(p.align ?? 'end');
  const seenKeys = new Map<string, number>();
  const keyOf = (it: RowMenuItem) => {
    const base =
      it.id ??
      (it.href !== undefined
        ? `href:${it.href}`
        : typeof it.label === 'string'
          ? `act:${it.label}`
          : 'act:node');
    const n = seenKeys.get(base) ?? 0;
    seenKeys.set(base, n + 1);
    return n === 0 ? base : `${base}#${n}`;
  };
  return (
    <>
      {p.trigger(triggerProps)}
      <AnchorPopoverPortal triggerRef={triggerRef} enabled={!hasPopover}>
        <div
          {...popoverProps}
          role={open ? 'menu' : undefined}
          className={cn(panelClassName, 'flex min-w-44 flex-col overflow-hidden p-1', p.className)}
        >
          {open && (
            <>
              {p.header && (
                <>
                  <div className="px-2 py-1 text-xs font-medium text-muted-foreground">
                    {p.header}
                  </div>
                  <div className="-mx-1 py-1">
                    <div className="h-px bg-border" />
                  </div>
                </>
              )}
              {p.items.map((it) => {
                const cls = cn(C.menu, it.destructive && 'text-destructive');
                if (it.href !== undefined) {
                  const href = it.href.trim();
                  const isInternal = !it.external && isSafeInternalPath(href);
                  const isAllowedAnchor =
                    isSafeHttpUrl(href) || (Boolean(it.external) && isSafeInternalPath(href));
                  if (!isInternal && !isAllowedAnchor) return null;
                  return (
                    <React.Fragment key={keyOf(it)}>
                      {it.sep && (
                        <div className="-mx-1 py-1">
                          <div className="h-px bg-border" />
                        </div>
                      )}
                      {isInternal ? (
                        <Link role="menuitem" to={href} onClick={close} className={cls}>
                          {renderIcon(it.icon)}
                          {it.label}
                        </Link>
                      ) : (
                        <a
                          role="menuitem"
                          href={href}
                          target={it.external ? '_blank' : undefined}
                          rel={it.external ? 'noopener noreferrer' : undefined}
                          onClick={close}
                          className={cls}
                        >
                          {renderIcon(it.icon)}
                          {it.label}
                        </a>
                      )}
                    </React.Fragment>
                  );
                }
                return (
                  <React.Fragment key={keyOf(it)}>
                    {it.sep && (
                      <div className="-mx-1 py-1">
                        <div className="h-px bg-border" />
                      </div>
                    )}
                    <button
                      type="button"
                      role="menuitem"
                      disabled={it.disabled}
                      onClick={() => {
                        close();
                        it.onClick();
                      }}
                      className={cls}
                    >
                      {renderIcon(it.icon)}
                      {it.label}
                    </button>
                  </React.Fragment>
                );
              })}
            </>
          )}
        </div>
      </AnchorPopoverPortal>
    </>
  );
}

export function RowMenu({ items, label }: { items: RowMenuItem[]; label?: string }) {
  const { t } = useTranslation();
  return (
    <Menu
      trigger={(tp) => (
        <Button
          {...tp}
          variant="ghost"
          size="icon-sm"
          icon={I.MoreHorizontal}
          label={label ?? t('common.actions')}
        />
      )}
      items={items}
    />
  );
}

export function Toaster() {
  const { t } = useTranslation();
  const toasts = useToastStore((s) => s.toasts);
  const dismiss = useToastStore((s) => s.dismiss);
  const ref = React.useRef<HTMLElement>(null);
  const latestId = toasts[toasts.length - 1]?.id;
  const hasPopover = supportsPopover();

  React.useEffect(() => {
    const el = ref.current;
    if (!el || !hasPopover || typeof el.showPopover !== 'function') return;
    try {
      if (latestId) {
        if (el.matches?.(':popover-open')) el.hidePopover();
        el.showPopover();
      } else if (el.matches?.(':popover-open')) {
        el.hidePopover();
      }
    } catch {
      try {
        if (latestId) el.showPopover();
        else el.hidePopover();
      } catch {
        /* jsdom / detached guard */
      }
    }
  }, [hasPopover, latestId]);

  return (
    <section
      ref={ref}
      popover={hasPopover ? 'manual' : undefined}
      aria-label={t('common.notifications')}
      className={cn(C.toasts, !hasPopover && !toasts.length && 'hidden')}
    >
      {toasts.map((it) => (
        <output key={it.id} aria-live="polite" className={C.toast}>
          {it.variant === 'success' && (
            <I.CheckCircle2 className="mt-1 h-4 w-4 shrink-0 text-terminal-green" />
          )}
          {it.variant === 'destructive' && (
            <I.AlertCircle className="mt-1 h-4 w-4 shrink-0 text-destructive" />
          )}
          <div className="grid gap-1">
            {it.title && <div className="text-box-trim text-sm font-medium">{it.title}</div>}
            {it.description && (
              <div className="text-xs text-secondary-foreground">{it.description}</div>
            )}
          </div>
          <div className="absolute top-1 right-1">
            <button
              type="button"
              aria-label={t('common.closeNotification')}
              onClick={() => dismiss(it.id)}
              className={C.tClose}
            >
              <I.X className="h-4 w-4 shrink-0" />
            </button>
          </div>
        </output>
      ))}
    </section>
  );
}
