import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { GridCrosshair, HairlineReveal, PrismMark } from '@/components/home-optical';
import {
  AlbumShareShowcaseWidget,
  CapabilityWidget,
  SyncLinkShowcaseWidget,
} from '@/components/home-vercel-widgets';
import * as I from '@/components/ui/icons';
import { Badge, BrandLogo } from '@/components/ui/kit-primitives';
import { MorphIcon } from '@/components/ui/motion';
import { prefetchRoute } from '@/lib/prefetch';
import type { HomeFeatureIcon, HomeFeatureItem, HomeShowcaseItem } from '@/lib/types';
import { cn, isSafeHttpUrl, isSafeInternalPath, isSafeUrl, safeCssUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;

const HOME_ICON_MAP: Record<HomeFeatureIcon, IconCmp> = {
  upload: I.Upload,
  images: I.Images,
  folder: I.FolderOpen,
  share: I.Share2,
  key: I.KeyRound,
  'hard-drive': I.HardDrive,
  shield: I.Shield,
  sparkles: I.Sparkles,
  zap: I.Zap,
  compass: I.Compass,
  globe: I.Globe,
  layers: I.Layers,
};

const isHomeIcon = (name: string): name is HomeFeatureIcon => Object.hasOwn(HOME_ICON_MAP, name);

export function resolveHomeIcon(name?: string | null): IconCmp {
  return name && isHomeIcon(name) ? HOME_ICON_MAP[name] : I.Sparkles;
}

export function createKeyPool(): (base: string) => string {
  const seen = new Map<string, number>();
  return (base: string) => {
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    return `${n}:${base}`;
  };
}

export type ParsedHref = { kind: 'internal' | 'external'; href: string };

const UTF8_ENCODER = new TextEncoder();
const UNSAFE_HREF_CHARS = /[\p{Cc}\s\\]/u;

export function parseSafeHref(raw?: string | null): ParsedHref | null {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s || UTF8_ENCODER.encode(s).length > 512 || UNSAFE_HREF_CHARS.test(s)) return null;
  if (isSafeInternalPath(s)) return { kind: 'internal', href: s };
  if (isSafeHttpUrl(s)) return { kind: 'external', href: s };
  return null;
}

export type SafeBackgroundMedia =
  { kind: 'video'; url: string } | { kind: 'image'; url: string; cssUrl: string };

const UNSAFE_MEDIA_CHARS = /["'()\\\r\n]/;

export function parseSafeBackgroundMedia(raw?: string | null): SafeBackgroundMedia | null {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s || !isSafeUrl(s) || UNSAFE_MEDIA_CHARS.test(s)) return null;
  const path = s.split(/[?#]/, 1)[0] ?? '';
  if (/\.(mp4|webm)$/i.test(path)) {
    return { kind: 'video', url: encodeURI(s) };
  }
  const cssUrl = safeCssUrl(s);
  if (!cssUrl) return null;
  return { kind: 'image', url: encodeURI(s), cssUrl };
}

export function SafeActionLink(p: {
  href: ParsedHref;
  state?: unknown;
  className?: string;
  children: React.ReactNode;
}) {
  if (p.href.kind === 'internal') {
    const target = p.href.href;
    return (
      <Link
        to={target}
        state={p.state}
        onPointerEnter={() => prefetchRoute(target)}
        onFocus={() => prefetchRoute(target)}
        className={p.className}
      >
        {p.children}
      </Link>
    );
  }
  return (
    <a href={p.href.href} target="_blank" rel="noopener noreferrer" className={p.className}>
      {p.children}
    </a>
  );
}

export function FrameCrosshairs({
  top = false,
  bottom = true,
}: {
  top?: boolean;
  bottom?: boolean;
}) {
  return (
    <>
      {top && (
        <>
          <GridCrosshair className="text-border-strong absolute top-0 left-0 z-10 -translate-x-1/2 -translate-y-1/2" />
          <GridCrosshair className="text-border-strong absolute top-0 right-0 z-10 translate-x-1/2 -translate-y-1/2" />
        </>
      )}
      {bottom && (
        <>
          <GridCrosshair className="text-border-strong absolute bottom-0 left-0 z-10 -translate-x-1/2 translate-y-1/2" />
          <GridCrosshair className="text-border-strong absolute right-0 bottom-0 z-10 translate-x-1/2 translate-y-1/2" />
        </>
      )}
    </>
  );
}

export interface DefaultCapabilityItem {
  key: string;
  icon: HomeFeatureIcon;
  title: string;
  desc: string;
  href?: string;
}

export function buildDefaultHomeCapabilities(
  t: (k: string) => string,
  allowExplore = true,
): DefaultCapabilityItem[] {
  return [
    {
      key: 'upload',
      icon: 'upload',
      title: t('portal.home.capUploadTitle'),
      desc: t('portal.home.capUploadDesc'),
      href: '/upload',
    },
    {
      key: 'manage',
      icon: 'images',
      title: t('portal.home.capManageTitle'),
      desc: t('portal.home.capManageDesc'),
      href: '/photos',
    },
    {
      key: 'storage',
      icon: 'hard-drive',
      title: t('portal.home.capStorageTitle'),
      desc: t('portal.home.capStorageDesc'),
    },
    {
      key: 'process',
      icon: 'zap',
      title: t('portal.home.capProcessTitle'),
      desc: t('portal.home.capProcessDesc'),
    },
    {
      key: 'album',
      icon: 'folder',
      title: t('portal.home.capAlbumTitle'),
      desc: t('portal.home.capAlbumDesc'),
      href: allowExplore ? '/explore' : undefined,
    },
    {
      key: 'share',
      icon: 'share',
      title: t('portal.home.capShareTitle'),
      desc: t('portal.home.capShareDesc'),
    },
    {
      key: 'scan',
      icon: 'shield',
      title: t('portal.home.capScanTitle'),
      desc: t('portal.home.capScanDesc'),
    },
    {
      key: 'api',
      icon: 'key',
      title: t('portal.home.capApiTitle'),
      desc: t('portal.home.capApiDesc'),
      href: '/tokens',
    },
  ];
}

export function buildDefaultHomeShowcases(t: (k: string) => string): Required<HomeShowcaseItem>[] {
  return [
    {
      title: t('portal.home.showcaseSyncTitle'),
      desc: t('portal.home.showcaseSyncDesc'),
      points: [
        t('portal.home.showcaseSyncPoint1'),
        t('portal.home.showcaseSyncPoint2'),
        t('portal.home.showcaseSyncPoint3'),
      ],
      image_url: '',
    },
    {
      title: t('portal.home.showcaseAlbumTitle'),
      desc: t('portal.home.showcaseAlbumDesc'),
      points: [
        t('portal.home.showcaseAlbumPoint1'),
        t('portal.home.showcaseAlbumPoint2'),
        t('portal.home.showcaseAlbumPoint3'),
      ],
      image_url: '',
    },
  ];
}

type CapabilityWidgetKind =
  'upload' | 'manage' | 'storage' | 'process' | 'album' | 'share' | 'scan' | 'api';

const CAPABILITY_LAYOUT: Readonly<
  Record<
    CapabilityWidgetKind,
    { order: number; colCls: string; compact?: boolean; inverted?: boolean }
  >
> = {
  upload: { order: 0, colCls: 'lg:col-span-6' },
  process: { order: 1, colCls: 'lg:col-span-6' },
  storage: { order: 2, colCls: 'lg:col-span-7' },
  api: { order: 3, colCls: 'lg:col-span-5', inverted: true },
  manage: { order: 4, colCls: 'lg:col-span-3', compact: true },
  album: { order: 5, colCls: 'lg:col-span-3', compact: true },
  share: { order: 6, colCls: 'lg:col-span-3', compact: true },
  scan: { order: 7, colCls: 'lg:col-span-3', compact: true },
};

const isCapabilityWidgetKind = (key: string): key is CapabilityWidgetKind =>
  Object.hasOwn(CAPABILITY_LAYOUT, key);

function CapabilityCell(p: {
  item: DefaultCapabilityItem;
  colCls: string;
  compact: boolean;
  inverted: boolean;
}) {
  const [hovered, setHovered] = React.useState(false);
  const Icon = resolveHomeIcon(p.item.icon);
  const widgetKind = isCapabilityWidgetKind(p.item.key) ? p.item.key : null;
  const target = p.item.href;

  const headerContent = (
    <div className="flex items-start justify-between gap-4">
      <div className="min-w-0 space-y-2">
        <h3
          className={cn(
            'type-vercel-heading-sm text-box-trim text-balance',
            p.inverted ? 'text-[var(--inv-fg)]' : 'text-foreground',
          )}
        >
          {p.item.title}
        </h3>
        <p
          className={cn(
            'text-pretty text-sm leading-relaxed',
            p.inverted ? 'text-[var(--inv-muted)]' : 'text-secondary-foreground',
          )}
        >
          {p.item.desc}
        </p>
      </div>
      <span
        className={cn(
          'inline-flex h-8 w-8 shrink-0 items-center justify-center border transition-[border-color,color,background-color] duration-150',
          p.inverted
            ? 'rounded-inset-2 border-[var(--inv-border)] bg-[var(--inv-surface)] text-[var(--inv-muted)] group-hover:text-[var(--inv-fg)]'
            : 'rounded-md border-border bg-card text-muted-foreground group-hover:border-border-strong group-hover:text-foreground',
        )}
      >
        {target ? (
          <MorphIcon swapped={hovered} a={Icon} b={I.ArrowUpRight} iconClassName="h-4 w-4" />
        ) : (
          <Icon className="h-4 w-4" />
        )}
      </span>
    </div>
  );

  const body = (
    <HairlineReveal className="flex h-full flex-col justify-between gap-6">
      {target ? (
        <Link
          to={target}
          onMouseEnter={() => {
            setHovered(true);
            prefetchRoute(target);
          }}
          onMouseLeave={() => setHovered(false)}
          onFocus={() => {
            setHovered(true);
            prefetchRoute(target);
          }}
          onBlur={() => setHovered(false)}
          className={cn(
            'group block focus-visible:outline-none focus-visible:ring-2',
            p.inverted
              ? 'rounded-inset-2 focus-visible:ring-[var(--inv-fg)]'
              : 'rounded-md focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background',
          )}
        >
          {headerContent}
        </Link>
      ) : (
        <div>{headerContent}</div>
      )}
      {widgetKind && (
        <div className="mt-auto min-w-0">
          <CapabilityWidget kind={widgetKind} />
        </div>
      )}
    </HairlineReveal>
  );

  if (p.inverted) {
    return (
      <div
        className={cn(
          'stagger-item min-w-0 border-r border-b border-border bg-background p-2 sm:p-3',
          p.colCls,
        )}
      >
        <div className="vercel-card-inverted h-full p-5 sm:p-6">{body}</div>
      </div>
    );
  }

  return (
    <div
      className={cn(
        'stagger-item min-w-0 border-r border-b border-border bg-background p-6 transition-colors duration-150 hover:bg-card/70',
        !p.compact && 'sm:p-8',
        p.colCls,
      )}
    >
      {body}
    </div>
  );
}

export function DefaultCapabilitiesGrid(p: {
  title: string;
  subtitle?: string;
  items: ReadonlyArray<DefaultCapabilityItem>;
}) {
  const ordered = p.items
    .map((item, idx) => {
      const spec = isCapabilityWidgetKind(item.key) ? CAPABILITY_LAYOUT[item.key] : null;
      return {
        item,
        order: spec ? spec.order : 100 + idx,
        colCls: spec ? spec.colCls : 'lg:col-span-3',
        compact: spec ? Boolean(spec.compact) : true,
        inverted: spec ? Boolean(spec.inverted) : false,
      };
    })
    .sort((a, b) => a.order - b.order);

  return (
    <section className="relative border-b border-border bg-background pt-section">
      {(p.title || p.subtitle) && (
        <div className="flex flex-col gap-4 border-b border-border px-6 pb-8 sm:px-8 lg:flex-row lg:items-end lg:justify-between lg:px-10">
          {p.title && (
            <h2 className="type-vercel-heading text-box-trim max-w-2xl text-balance text-foreground">
              {p.title}
            </h2>
          )}
          {p.subtitle && (
            <p className="max-w-md text-pretty text-sm leading-relaxed text-secondary-foreground lg:text-right">
              {p.subtitle}
            </p>
          )}
        </div>
      )}
      <div className="overflow-hidden">
        <div
          data-home-bento="default"
          className="-mr-px -mb-px grid grid-cols-1 md:grid-cols-2 lg:grid-cols-12"
        >
          {ordered.map((entry) => (
            <CapabilityCell
              key={entry.item.key}
              item={entry.item}
              colCls={entry.colCls}
              compact={entry.compact}
              inverted={entry.inverted}
            />
          ))}
        </div>
      </div>
      <FrameCrosshairs bottom />
    </section>
  );
}

export function CustomFeaturesGrid(p: {
  title: string;
  subtitle?: string;
  items: ReadonlyArray<HomeFeatureItem>;
}) {
  if (!p.items.length) return null;
  const count = p.items.length;
  const gridCls =
    count === 1
      ? 'grid-cols-1'
      : count === 2
        ? 'grid-cols-1 sm:grid-cols-2'
        : count === 3
          ? 'grid-cols-1 sm:grid-cols-3'
          : 'grid-cols-1 sm:grid-cols-2 lg:grid-cols-4';
  const nextKey = createKeyPool();

  return (
    <section className="relative border-b border-border bg-background pt-section">
      {(p.title || p.subtitle) && (
        <div className="flex flex-col gap-4 border-b border-border px-6 pb-8 sm:px-8 lg:flex-row lg:items-end lg:justify-between lg:px-10">
          {p.title && (
            <h2 className="type-vercel-heading text-box-trim max-w-2xl text-balance text-foreground">
              {p.title}
            </h2>
          )}
          {p.subtitle && (
            <p className="max-w-md text-pretty text-sm leading-relaxed text-secondary-foreground lg:text-right">
              {p.subtitle}
            </p>
          )}
        </div>
      )}
      <div className="overflow-hidden">
        <div className={cn('-mr-px -mb-px grid', gridCls)}>
          {p.items.map((item) => {
            const Icon = resolveHomeIcon(item.icon);
            const href = parseSafeHref(item.link);
            const desc = item.desc?.trim() || undefined;
            const Arrow = href?.kind === 'external' ? I.ArrowUpRight : I.ChevronRight;
            const key = nextKey(item.title);
            const inner = (
              <>
                <div className="flex w-full items-center justify-between gap-4">
                  <span className="inline-flex h-8 w-8 items-center justify-center rounded-md border border-border bg-card text-secondary-foreground transition-colors duration-150 group-hover:border-border-strong group-hover:text-foreground">
                    <Icon className="h-4 w-4" />
                  </span>
                  {href && (
                    <Arrow className="h-4 w-4 shrink-0 text-muted-foreground transition-[transform,color] duration-150 group-hover:translate-x-1 group-hover:text-foreground" />
                  )}
                </div>
                <div className="mt-6 min-w-0 space-y-2">
                  <h3 className="type-vercel-heading-sm text-box-trim truncate text-foreground">
                    {item.title}
                  </h3>
                  {desc && (
                    <p className="text-pretty text-sm leading-relaxed text-secondary-foreground">
                      {desc}
                    </p>
                  )}
                </div>
              </>
            );
            const cellCls =
              'stagger-item flex h-full min-w-0 flex-col items-start border-r border-b border-border bg-background p-6 sm:p-8';
            if (href) {
              return (
                <SafeActionLink
                  key={key}
                  href={href}
                  className={cn(
                    cellCls,
                    'group transition-colors duration-150 hover:bg-card focus-visible:z-10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring',
                  )}
                >
                  {inner}
                </SafeActionLink>
              );
            }
            return (
              <div key={key} className={cellCls}>
                {inner}
              </div>
            );
          })}
        </div>
      </div>
      <FrameCrosshairs bottom />
    </section>
  );
}

export function MultiDeviceSyncIllustration() {
  return (
    <div className="vercel-card overflow-hidden bg-card [&>*]:border-0 [&>*]:shadow-none">
      <SyncLinkShowcaseWidget />
    </div>
  );
}

const isLegacyHomeAsset = (url: string) => url.startsWith('/home-') && url.endsWith('.webp');

export function ProductShowcaseSection(p: { items: ReadonlyArray<HomeShowcaseItem> }) {
  const visible = p.items.slice(0, 4);
  if (!visible.length) return null;
  const nextItemKey = createKeyPool();

  return (
    <section className="relative border-b border-border bg-background">
      <div className="overflow-hidden">
        <div
          className={cn('-mr-px -mb-px grid grid-cols-1', visible.length > 1 && 'lg:grid-cols-2')}
        >
          {visible.map((item, idx) => {
            const title = item.title?.trim() ?? '';
            const desc = item.desc?.trim() ?? '';
            const rawUrl = item.image_url?.trim() ?? '';
            const legacyAsset = isLegacyHomeAsset(rawUrl);
            const hasCustomImage = Boolean(rawUrl && isSafeUrl(rawUrl) && !legacyAsset);
            const isAlbum =
              (legacyAsset && rawUrl.includes('album')) ||
              (!(legacyAsset && rawUrl.includes('sync')) && idx % 2 === 1);
            const pts = (item.points ?? [])
              .map((x) => x.trim())
              .filter(Boolean)
              .slice(0, 5);
            const nextPtKey = createKeyPool();

            return (
              <div
                key={nextItemKey(`${title}|${rawUrl}|${desc}`)}
                className="stagger-item flex h-full min-w-0 flex-col border-r border-b border-border bg-background p-6 sm:p-8 lg:p-10"
              >
                <HairlineReveal className="flex h-full flex-1 flex-col gap-6">
                  <div className="space-y-3">
                    {title && (
                      <h2 className="type-vercel-heading text-box-trim text-balance text-foreground">
                        {title}
                      </h2>
                    )}
                    {desc && (
                      <p className="max-w-xl text-pretty text-sm leading-relaxed text-secondary-foreground">
                        {desc}
                      </p>
                    )}
                  </div>
                  {pts.length > 0 && (
                    <ul className="space-y-2 border-t border-border pt-4 text-sm text-secondary-foreground">
                      {pts.map((pt) => (
                        <li key={nextPtKey(pt)} className="flex items-start gap-2">
                          <I.Check
                            aria-hidden="true"
                            className="text-terminal-green mt-1 h-4 w-4 shrink-0"
                          />
                          <span className="leading-relaxed">{pt}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                  {hasCustomImage ? (
                    <div className="mt-auto min-w-0 pt-2">
                      <div className="vercel-card overflow-hidden bg-card">
                        <img
                          src={rawUrl}
                          alt={title}
                          width={1280}
                          height={800}
                          decoding="async"
                          loading="lazy"
                          className="block aspect-[16/10] w-full object-cover object-center"
                        />
                      </div>
                    </div>
                  ) : (
                    <div className="mt-auto flex min-w-0 flex-1 flex-col pt-2">
                      <div className="vercel-card mt-auto flex h-full flex-1 flex-col overflow-hidden bg-background [&>*]:border-0 [&>*]:shadow-none">
                        {isAlbum ? <AlbumShareShowcaseWidget /> : <SyncLinkShowcaseWidget />}
                      </div>
                    </div>
                  )}
                </HairlineReveal>
              </div>
            );
          })}
        </div>
      </div>
      <FrameCrosshairs bottom />
    </section>
  );
}

const INLINE_RE = /(\[([^\]]+)\]\(([^)\s]+)\)|`([^`]+)`|\*\*([^*]+)\*\*|\*([^*]+)\*)/g;

function renderInline(text: string, keyPrefix: string): React.ReactNode[] {
  const nodes: React.ReactNode[] = [];
  let last = 0;
  let idx = 0;
  INLINE_RE.lastIndex = 0;
  let match = INLINE_RE.exec(text);
  while (match !== null) {
    if (match.index > last) {
      nodes.push(text.slice(last, match.index));
    }
    const key = `${keyPrefix}-${idx++}`;
    const linkLabel = match[2];
    const linkHref = match[3];
    const codeText = match[4];
    const boldText = match[5];
    const italicText = match[6];
    if (linkLabel !== undefined && linkHref !== undefined) {
      const safe = parseSafeHref(linkHref);
      if (safe) {
        nodes.push(
          <SafeActionLink
            key={key}
            href={safe}
            className="font-medium text-foreground underline decoration-border underline-offset-4 transition-colors hover:decoration-foreground"
          >
            {linkLabel}
          </SafeActionLink>,
        );
      } else {
        nodes.push(<React.Fragment key={key}>{linkLabel}</React.Fragment>);
      }
    } else if (codeText !== undefined) {
      nodes.push(
        <code
          key={key}
          className="rounded-xs border border-border bg-muted px-1 font-mono text-xs text-foreground"
        >
          {codeText}
        </code>,
      );
    } else if (boldText !== undefined) {
      nodes.push(
        <strong key={key} className="font-semibold text-foreground">
          {boldText}
        </strong>,
      );
    } else if (italicText !== undefined) {
      nodes.push(
        <em key={key} className="italic">
          {italicText}
        </em>,
      );
    }
    last = match.index + match[0].length;
    match = INLINE_RE.exec(text);
  }
  if (last < text.length) {
    nodes.push(text.slice(last));
  }
  return nodes;
}

type MdBlock =
  | { kind: 'h'; level: 2 | 3 | 4; text: string }
  | { kind: 'p'; lines: string[] }
  | { kind: 'ul'; items: string[] }
  | { kind: 'ol'; items: string[] }
  | { kind: 'quote'; lines: string[] }
  | { kind: 'code'; lines: string[] }
  | { kind: 'hr' };

function parseMarkdownBlocks(raw: string): MdBlock[] {
  const lines = raw.replace(/\r\n?/g, '\n').split('\n');
  const blocks: MdBlock[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i] ?? '';
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    if (trimmed.startsWith('```')) {
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !(lines[i] ?? '').trim().startsWith('```')) {
        codeLines.push(lines[i] ?? '');
        i += 1;
      }
      if (i < lines.length) i += 1;
      blocks.push({ kind: 'code', lines: codeLines });
      continue;
    }

    if (/^([-*_])\1{2,}$/.test(trimmed)) {
      blocks.push({ kind: 'hr' });
      i += 1;
      continue;
    }

    const heading = trimmed.match(/^(#{1,3})\s+(.+)$/);
    if (heading?.[1] && heading[2]) {
      const level = Math.min(4, heading[1].length + 1) as 2 | 3 | 4;
      blocks.push({ kind: 'h', level, text: heading[2].trim() });
      i += 1;
      continue;
    }

    if (trimmed.startsWith('> ')) {
      const quoteLines: string[] = [];
      while (i < lines.length && (lines[i] ?? '').trim().startsWith('> ')) {
        quoteLines.push((lines[i] ?? '').trim().slice(2));
        i += 1;
      }
      blocks.push({ kind: 'quote', lines: quoteLines });
      continue;
    }

    if (/^[-*+]\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^[-*+]\s+/.test((lines[i] ?? '').trim())) {
        items.push((lines[i] ?? '').trim().replace(/^[-*+]\s+/, ''));
        i += 1;
      }
      blocks.push({ kind: 'ul', items });
      continue;
    }

    if (/^\d+\.\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s+/.test((lines[i] ?? '').trim())) {
        items.push((lines[i] ?? '').trim().replace(/^\d+\.\s+/, ''));
        i += 1;
      }
      blocks.push({ kind: 'ol', items });
      continue;
    }

    const pLines: string[] = [];
    while (i < lines.length) {
      const cur = (lines[i] ?? '').trim();
      if (
        !cur ||
        cur.startsWith('```') ||
        /^([-*_])\1{2,}$/.test(cur) ||
        /^#{1,3}\s+/.test(cur) ||
        cur.startsWith('> ') ||
        /^[-*+]\s+/.test(cur) ||
        /^\d+\.\s+/.test(cur)
      ) {
        break;
      }
      pLines.push(cur);
      i += 1;
    }
    if (pLines.length) {
      blocks.push({ kind: 'p', lines: pLines });
    } else {
      i += 1;
    }
  }

  return blocks;
}

export function SafeMarkdown(p: { content: string; compact?: boolean; className?: string }) {
  const blocks = React.useMemo(() => parseMarkdownBlocks(p.content), [p.content]);
  if (!blocks.length) return null;
  const textCls = p.compact ? 'text-xs leading-relaxed' : 'text-sm leading-7';

  const nextBlockKey = createKeyPool();

  return (
    <div
      className={cn(
        p.compact ? 'space-y-2' : 'space-y-4',
        'text-secondary-foreground',
        p.className,
      )}
    >
      {blocks.map((b) => {
        const sig =
          b.kind === 'hr'
            ? 'hr'
            : b.kind === 'h'
              ? `h${b.level}:${b.text}`
              : b.kind === 'ul' || b.kind === 'ol'
                ? `${b.kind}:${b.items.join('\n')}`
                : `${b.kind}:${b.lines.join('\n')}`;
        const k = `md-${nextBlockKey(sig)}`;
        if (b.kind === 'hr') return <hr key={k} className="border-border" />;
        if (b.kind === 'h') {
          if (b.level === 2) {
            return (
              <h2
                key={k}
                className={cn(
                  'type-heading',
                  p.compact ? 'text-sm font-semibold' : 'text-subheading',
                  'text-foreground',
                )}
              >
                {renderInline(b.text, k)}
              </h2>
            );
          }
          if (b.level === 3) {
            return (
              <h3
                key={k}
                className={cn(
                  'type-heading',
                  p.compact ? 'text-xs font-semibold' : 'text-body font-semibold',
                  'text-foreground',
                )}
              >
                {renderInline(b.text, k)}
              </h3>
            );
          }
          return (
            <h4
              key={k}
              className={cn('font-semibold text-foreground', p.compact ? 'text-xs' : 'text-sm')}
            >
              {renderInline(b.text, k)}
            </h4>
          );
        }
        if (b.kind === 'code') {
          return (
            <pre
              key={k}
              className={cn(
                'overflow-x-auto rounded-md border border-border bg-muted font-mono text-xs text-foreground',
                p.compact ? 'p-2' : 'p-4',
              )}
            >
              <code>{b.lines.join('\n')}</code>
            </pre>
          );
        }
        if (b.kind === 'quote') {
          const nextLine = createKeyPool();
          return (
            <blockquote key={k} className={cn('border-l border-border pl-4', textCls)}>
              {b.lines.map((ln) => {
                const lk = `${k}-q-${nextLine(ln)}`;
                return <p key={lk}>{renderInline(ln, lk)}</p>;
              })}
            </blockquote>
          );
        }
        if (b.kind === 'ul') {
          const nextItem = createKeyPool();
          return (
            <ul key={k} className={cn('list-disc space-y-1 pl-5', textCls)}>
              {b.items.map((it) => {
                const lk = `${k}-u-${nextItem(it)}`;
                return <li key={lk}>{renderInline(it, lk)}</li>;
              })}
            </ul>
          );
        }
        if (b.kind === 'ol') {
          const nextItem = createKeyPool();
          return (
            <ol key={k} className={cn('list-decimal space-y-1 pl-5', textCls)}>
              {b.items.map((it) => {
                const lk = `${k}-o-${nextItem(it)}`;
                return <li key={lk}>{renderInline(it, lk)}</li>;
              })}
            </ol>
          );
        }
        const nextLine = createKeyPool();
        return (
          <p key={k} className={cn('text-pretty', textCls)}>
            {b.lines.map((ln, li) => {
              const lk = `${k}-p-${nextLine(ln)}`;
              return (
                <React.Fragment key={lk}>
                  {li > 0 && <br />}
                  {renderInline(ln, lk)}
                </React.Fragment>
              );
            })}
          </p>
        );
      })}
    </div>
  );
}

export interface HomePreviewCanvasProps {
  layout: 'minimal' | 'split' | 'hero_only';
  title: string;
  subtitle?: string;
  showLogo?: boolean;
  primaryLabel: string;
  secondaryLabel: string;
  backgroundUrl?: string;
  showFeatures?: boolean;
  featuresTitle?: string;
  featuresSubtitle?: string;
  features?: ReadonlyArray<{ title: string; desc?: string; icon?: string }>;
  showShowcases?: boolean;
  showcases?: ReadonlyArray<{ title?: string; desc?: string }>;
  customMarkdown?: string;
  closingTitle?: string;
  headerLabel: string;
  layoutLabel: string;
  style?: React.CSSProperties;
}

export function HomePreviewCanvas(p: HomePreviewCanvasProps) {
  const { t } = useTranslation();
  const bgMedia = parseSafeBackgroundMedia(p.backgroundUrl);
  const previewFeatures = p.showFeatures
    ? (p.features ?? []).filter((f) => f.title.trim()).slice(0, 8)
    : [];
  const previewShowcases = p.showShowcases
    ? (p.showcases ?? []).filter((sc) => sc.title?.trim()).slice(0, 4)
    : [];
  const nextFeatKey = createKeyPool();
  const nextScKey = createKeyPool();
  const markdown = (p.customMarkdown ?? '').trim();
  const defaultCaps = previewFeatures.length === 0 ? buildDefaultHomeCapabilities(t) : [];
  const featTitle =
    p.featuresTitle?.trim() || (previewFeatures.length === 0 ? t('portal.home.introTitle') : '');
  const featSub = p.featuresSubtitle?.trim() || '';
  const notHeroOnly = p.layout !== 'hero_only';

  return (
    <div className="overflow-hidden rounded-card border border-border bg-background">
      <div className="flex items-center justify-between border-b border-border bg-card px-3 py-2 text-xs">
        <span className="font-medium text-foreground">{p.headerLabel}</span>
        <Badge variant="secondary">{p.layoutLabel}</Badge>
      </div>
      <div className="space-y-4 p-4" style={p.style}>
        {p.layout === 'split' ? (
          <div className="hero-atmosphere relative overflow-hidden rounded-inset-2 border border-border bg-background p-4">
            <div className="relative grid grid-cols-1 items-center gap-4 sm:grid-cols-12">
              <div className="min-w-0 space-y-2 text-left sm:col-span-5">
                {p.showLogo && <BrandLogo className="h-6 w-6" />}
                <p className="type-vercel-heading-sm text-box-trim truncate text-foreground">
                  {p.title}
                </p>
                {p.subtitle && (
                  <p className="line-clamp-2 text-xs text-secondary-foreground">{p.subtitle}</p>
                )}
                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <span className="vercel-btn-primary text-box-trim inline-flex h-7 items-center px-3 text-xs">
                    {p.primaryLabel}
                  </span>
                  <span className="vercel-btn-ghost text-box-trim inline-flex h-7 items-center gap-1 px-2 text-xs">
                    <span>{p.secondaryLabel}</span>
                    <I.ArrowUpRight className="h-3 w-3" />
                  </span>
                </div>
              </div>
              <div className="min-w-0 sm:col-span-7">
                <div className="vercel-card overflow-hidden bg-card p-2">
                  <div className="overflow-hidden rounded-inset-2 border border-border bg-background">
                    {bgMedia?.kind === 'image' ? (
                      <div
                        className="aspect-[16/10] bg-muted bg-cover bg-center"
                        style={{ backgroundImage: bgMedia.cssUrl }}
                      />
                    ) : (
                      <div className="flex aspect-[16/10] items-center justify-center bg-background text-foreground">
                        {bgMedia?.kind === 'video' ? (
                          <I.Play className="h-5 w-5 text-muted-foreground" />
                        ) : (
                          <PrismMark size={20} />
                        )}
                      </div>
                    )}
                  </div>
                </div>
              </div>
            </div>
          </div>
        ) : (
          <div className="hero-atmosphere relative overflow-hidden rounded-inset-2 border border-border bg-background">
            {bgMedia?.kind === 'image' && (
              <div
                aria-hidden="true"
                className="absolute inset-0 bg-muted bg-cover bg-center"
                style={{ backgroundImage: bgMedia.cssUrl }}
              />
            )}
            {bgMedia?.kind === 'video' && (
              <div
                aria-hidden="true"
                className="absolute inset-0 flex items-center justify-center bg-muted"
              >
                <span className="text-box-trim inline-flex items-center gap-1 rounded-inset-2 border border-border bg-card px-2 py-1 text-eyebrow font-medium tracking-wider text-foreground">
                  <I.Play className="h-3 w-3" />
                  VIDEO
                </span>
              </div>
            )}
            {bgMedia && (
              <div aria-hidden="true" className="hero-veil pointer-events-none absolute inset-0" />
            )}
            <div className="relative grid grid-cols-1 items-center gap-4 p-4 sm:grid-cols-12">
              <div className="min-w-0 space-y-2 text-left sm:col-span-5">
                {p.showLogo && <BrandLogo className="h-5 w-5" />}
                <p className="type-vercel-heading-sm text-box-trim truncate text-foreground">
                  {p.title}
                </p>
                {p.subtitle && (
                  <p className="line-clamp-2 text-xs text-secondary-foreground">{p.subtitle}</p>
                )}
                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <span className="vercel-btn-primary text-box-trim inline-flex h-6 items-center px-2 text-eyebrow">
                    {p.primaryLabel}
                  </span>
                  <span className="vercel-btn-ghost text-box-trim inline-flex h-6 items-center gap-1 px-2 text-eyebrow">
                    <span>{p.secondaryLabel}</span>
                    <I.ArrowUpRight className="h-3 w-3" />
                  </span>
                </div>
              </div>
              <div
                aria-hidden="true"
                className="hidden items-center justify-center sm:col-span-3 sm:flex"
              >
                {!bgMedia && <PrismMark size={24} className="text-foreground" />}
              </div>
              <div
                aria-hidden="true"
                className="vercel-card hidden space-y-1 bg-card p-3 text-left sm:col-span-4 sm:block"
              >
                <p className="type-vercel-mono text-box-trim text-muted-foreground">CLI</p>
                <p className="type-vercel-code truncate text-foreground">$ omi upload</p>
                <p className="type-vercel-code text-terminal-green truncate tabular-nums">
                  ✓ 200 OK
                </p>
              </div>
            </div>
          </div>
        )}
        {notHeroOnly && p.showFeatures && (
          <div className="space-y-3 pt-1">
            <div className="space-y-1 text-left">
              <p className="text-box-trim text-xs font-medium text-foreground">{featTitle}</p>
              {featSub && (
                <p className="line-clamp-1 text-eyebrow text-muted-foreground">{featSub}</p>
              )}
            </div>
            <div className="overflow-hidden rounded-inset-2 border border-border bg-background">
              {previewFeatures.length > 0 ? (
                <div className="-mr-px -mb-px grid grid-cols-2">
                  {previewFeatures.map((item) => {
                    const Icon = resolveHomeIcon(item.icon);
                    const desc = item.desc?.trim();
                    return (
                      <div
                        key={nextFeatKey(item.title)}
                        className="min-w-0 space-y-1 border-r border-b border-border p-2 text-left"
                      >
                        <div className="flex items-center gap-2 text-xs">
                          <Icon className="h-3 w-3 shrink-0 text-secondary-foreground" />
                          <span className="truncate font-medium text-foreground">{item.title}</span>
                        </div>
                        {desc && (
                          <p className="line-clamp-2 text-eyebrow text-muted-foreground">{desc}</p>
                        )}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div className="-mr-px -mb-px grid grid-cols-2 sm:grid-cols-4">
                  {defaultCaps.map((cap) => {
                    const Icon = resolveHomeIcon(cap.icon);
                    return (
                      <div
                        key={cap.key}
                        className="min-w-0 space-y-1 border-r border-b border-border p-2 text-left"
                      >
                        <Icon className="h-3 w-3 text-secondary-foreground" />
                        <p className="truncate text-eyebrow font-medium text-foreground">
                          {cap.title}
                        </p>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}
        {notHeroOnly && p.showShowcases && previewShowcases.length > 0 && (
          <div className="space-y-2 border-t border-border pt-3">
            {previewShowcases.map((sc) => (
              <div
                key={nextScKey(sc.title ?? '')}
                className="grid grid-cols-[minmax(0,1fr)_4rem] items-center gap-2 rounded-inset-2 border border-border bg-card p-2"
              >
                <div className="min-w-0 space-y-1">
                  <p className="truncate text-xs font-medium text-foreground">{sc.title}</p>
                  {sc.desc?.trim() && (
                    <p className="line-clamp-1 text-eyebrow text-muted-foreground">
                      {sc.desc.trim()}
                    </p>
                  )}
                </div>
                <div className="flex aspect-[16/10] items-center justify-center rounded-inset-2 border border-border bg-muted text-muted-foreground">
                  <I.Image className="h-3 w-3" />
                </div>
              </div>
            ))}
          </div>
        )}
        {notHeroOnly && markdown && (
          <div className="border-t border-border pt-3">
            <SafeMarkdown content={markdown} compact />
          </div>
        )}
        {notHeroOnly && (p.showFeatures || p.showShowcases) && (
          <div className="overflow-hidden rounded-inset-2 border border-border bg-card">
            <div className="flex items-center justify-between gap-2 px-3 py-2 text-xs">
              <span className="truncate font-medium text-foreground">
                {p.closingTitle?.trim() || t('portal.home.closingTitle')}
              </span>
              <span className="vercel-btn-primary text-box-trim shrink-0 px-2 py-1 text-eyebrow">
                {p.primaryLabel}
              </span>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
