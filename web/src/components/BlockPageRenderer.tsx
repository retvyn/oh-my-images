import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { SafeMarkdown } from '@/components/home-blocks';
import { PLANS_QUERY_KEY, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api, fetchList } from '@/lib/api';
import { formatBytes, formatCurrency } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn, isSafeHttpUrl, isSafeInternalPath, isSafeUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;
type PreviewViewport = 'desktop' | 'tablet' | 'mobile';

const ICON_MAP: Record<string, IconCmp> = {
  upload: I.Upload,
  link: I.Link2,
  images: I.Images,
  'hard-drive': I.HardDrive,
  shield: I.Shield,
  sparkles: I.Sparkles,
  zap: I.Zap,
  globe: I.Globe,
  layers: I.Layers,
  folder: I.FolderOpen,
};

const SAFE_COLOR_RE = /^(#[0-9a-fA-F]{3,8}|(rgb|rgba|hsl|hsla|oklch)\([0-9.,%\s/+-]+\))$/;
const SAFE_GRADIENT_RE = /^(linear-gradient|radial-gradient)\([0-9a-zA-Z#%,.\s()/+-]{3,240}\)$/;

export function isSafeBlockColor(v: unknown): v is string {
  return typeof v === 'string' && SAFE_COLOR_RE.test(v.trim());
}

function isSafeBlockGradient(v: unknown): v is string {
  if (typeof v !== 'string') return false;
  const s = v.trim();
  if (!SAFE_GRADIENT_RE.test(s)) return false;
  if (/url\s*\(|expression\s*\(|javascript:|data:|\/\*|\*\/|;|[{}<>]/i.test(s)) return false;
  return true;
}

export interface SsrAppearanceBootstrap {
  published_home_blocks?: T.PageBlockItem[];
  published_pricing_blocks?: T.PageBlockItem[];
  published_custom_slug?: string;
  published_custom_title?: string;
  published_custom_blocks?: T.PageBlockItem[];
}

export function readSsrSiteAppearance(): SsrAppearanceBootstrap {
  if (typeof document === 'undefined') return {};
  try {
    const raw = document.getElementById('site-appearance')?.textContent;
    if (!raw) return {};
    const parsed = JSON.parse(raw) as SsrAppearanceBootstrap;
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

function strProp(props: Record<string, unknown>, key: string, fb = ''): string {
  const v = props[key];
  return typeof v === 'string' ? v : fb;
}

function arrProp<R>(props: Record<string, unknown>, key: string): R[] {
  const v = props[key];
  return Array.isArray(v) ? (v as R[]) : [];
}

function blockStyleProp(props: Record<string, unknown>): T.BlockStyleConfig {
  const raw = props.style;
  return raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as T.BlockStyleConfig) : {};
}

function parseHexRgb(hex: string): [number, number, number] {
  const h = hex.trim().replace(/^#/, '');
  const full = h.length === 3 ? h.replace(/./g, (c) => c + c) : h;
  if (!/^[0-9a-f]{6}$/i.test(full)) return [0, 0, 0];
  return [
    Number.parseInt(full.slice(0, 2), 16),
    Number.parseInt(full.slice(2, 4), 16),
    Number.parseInt(full.slice(4, 6), 16),
  ];
}

function blendHex(a: string, b: string, t: number): string {
  const [ar, ag, ab] = parseHexRgb(a);
  const [br, bg, bb] = parseHexRgb(b);
  return `#${[ar * (1 - t) + br * t, ag * (1 - t) + bg * t, ab * (1 - t) + bb * t]
    .map((c) =>
      Math.max(0, Math.min(255, Math.round(c)))
        .toString(16)
        .padStart(2, '0'),
    )
    .join('')}`;
}

function hexLum(hex: string): number {
  const [r, g, b] = parseHexRgb(hex);
  const ch = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b);
}

function contrastRatio(a: string, b: string): number {
  const la = hexLum(a);
  const lb = hexLum(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

function deriveInlineSchemeStyle(sc?: T.ColorSchemeInput): React.CSSProperties | undefined {
  if (!sc) return undefined;
  const isDark = hexLum(sc.background) < 0.22;
  const surface = blendHex(sc.background, isDark ? '#ffffff' : '#000000', isDark ? 0.05 : 0.025);
  const elevated = blendHex(sc.background, isDark ? '#ffffff' : '#000000', isDark ? 0.09 : 0.045);
  const mutedFg = blendHex(sc.text, sc.background, 0.34);
  const subtleFg = blendHex(sc.text, sc.background, 0.48);
  const border = isDark ? 'rgba(255, 255, 255, 0.12)' : 'rgba(12, 12, 18, 0.09)';
  const borderStrong = isDark ? 'rgba(255, 255, 255, 0.22)' : 'rgba(12, 12, 18, 0.18)';
  const accentFg =
    contrastRatio('#ffffff', sc.accent) >= contrastRatio('#111111', sc.accent)
      ? '#ffffff'
      : '#111111';
  return {
    colorScheme: isDark ? 'dark' : 'light',
    backgroundColor: sc.background,
    color: sc.text,
    '--background': sc.background,
    '--card': surface,
    '--popover': surface,
    '--subtle': elevated,
    '--muted': elevated,
    '--foreground': sc.text,
    '--secondary-foreground': mutedFg,
    '--muted-foreground': subtleFg,
    '--border': border,
    '--border-strong': borderStrong,
    '--primary': sc.accent,
    '--primary-foreground': accentFg,
    '--stage-bg': sc.background,
    '--stage-surface': surface,
    '--stage-elevated': elevated,
    '--stage-fg': sc.text,
    '--stage-fg-muted': mutedFg,
    '--stage-fg-subtle': subtleFg,
    '--stage-hairline': border,
    '--stage-hairline-strong': borderStrong,
  } as React.CSSProperties;
}

function containerWidthClass(width?: T.BlockStyleConfig['containerWidth']): string {
  switch (width) {
    case 'narrow':
      return 'max-w-3xl px-page-x sm:px-page-x-lg';
    case 'standard':
      return 'max-w-5xl px-page-x sm:px-page-x-lg';
    case 'full':
      return 'max-w-none px-4 sm:px-6';
    default:
      return 'max-w-[1280px] px-page-x sm:px-page-x-lg';
  }
}

function paddingYClass(py?: T.BlockStyleConfig['paddingY']): string {
  switch (py) {
    case 'none':
      return 'py-0';
    case 'sm':
      return 'py-3';
    case 'lg':
      return 'py-12';
    default:
      return 'py-6';
  }
}

function PhotoCarouselBlock(p: {
  title: string;
  photos: T.PhotoItem[];
  autoplay: boolean;
  previewMode?: boolean;
}) {
  const { t } = useTranslation();
  const [idx, setIdx] = React.useState(0);
  const [paused, setPaused] = React.useState(false);
  const count = p.photos.length;
  const safeIdx = count > 0 ? ((idx % count) + count) % count : 0;

  React.useEffect(() => {
    if (!p.autoplay || paused || p.previewMode || count <= 1) return;
    if (
      typeof window !== 'undefined' &&
      window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
    ) {
      return;
    }
    const timer = window.setInterval(() => {
      setIdx((cur) => (cur + 1) % count);
    }, 5000);
    return () => window.clearInterval(timer);
  }, [p.autoplay, paused, p.previewMode, count]);

  const goPrev = () => setIdx((cur) => (cur - 1 + count) % count);
  const goNext = () => setIdx((cur) => (cur + 1) % count);
  const current = count > 0 ? p.photos[safeIdx] : undefined;

  return (
    <section
      aria-roledescription="carousel"
      aria-label={p.title}
      className="space-y-4"
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocusCapture={() => setPaused(true)}
      onBlurCapture={() => setPaused(false)}
      onKeyDown={(e) => {
        if (count <= 1) return;
        if (e.key === 'ArrowLeft') {
          e.preventDefault();
          goPrev();
        } else if (e.key === 'ArrowRight') {
          e.preventDefault();
          goNext();
        }
      }}
    >
      <div className="flex items-center justify-between gap-2">
        <h2 className="text-xl font-semibold text-foreground">{p.title}</h2>
        <Link to="/explore" className="text-xs text-muted-foreground hover:text-foreground">
          {t('common.viewAll')}
        </Link>
      </div>
      {!current ? (
        <div className="rounded-card border border-dashed border-border p-10 text-center text-xs text-muted-foreground">
          {t('common.noData')}
        </div>
      ) : (
        <div className="vercel-card relative overflow-hidden rounded-card bg-card">
          <div className="relative aspect-[16/9] w-full overflow-hidden bg-muted sm:aspect-[21/9]">
            <img
              key={current.id}
              src={current.url || current.thumbnail_url}
              alt={current.title || current.original_name}
              className="h-full w-full object-cover transition-opacity duration-200 ease-snappy"
            />
            {count > 1 && (
              <>
                <button
                  type="button"
                  aria-label={t('studio.carouselPrev')}
                  onClick={goPrev}
                  className="hit-target absolute top-1/2 left-3 z-10 inline-flex h-9 w-9 -translate-y-1/2 items-center justify-center rounded-full border border-border bg-card text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-subtle active:scale-[0.98]"
                >
                  <I.ChevronLeft className="h-4 w-4" />
                </button>
                <button
                  type="button"
                  aria-label={t('studio.carouselNext')}
                  onClick={goNext}
                  className="hit-target absolute top-1/2 right-3 z-10 inline-flex h-9 w-9 -translate-y-1/2 items-center justify-center rounded-full border border-border bg-card text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-subtle active:scale-[0.98]"
                >
                  <I.ChevronRight className="h-4 w-4" />
                </button>
              </>
            )}
          </div>
          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border bg-card px-4 py-3">
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm font-medium text-foreground">
                {current.title || current.original_name}
              </p>
            </div>
            <div className="flex items-center gap-3">
              {count > 1 && (
                <div
                  className="gap-bridge-row flex items-center gap-1"
                  role="tablist"
                  aria-label={p.title}
                >
                  {p.photos.map((ph, dotIdx) => (
                    <button
                      key={ph.id}
                      type="button"
                      role="tab"
                      aria-selected={dotIdx === safeIdx}
                      aria-label={t('studio.carouselSlide', { index: dotIdx + 1 })}
                      onClick={() => setIdx(dotIdx)}
                      className="hit-target inline-flex items-center justify-center rounded-full transition-transform duration-150 ease-snappy active:scale-[0.98]"
                    >
                      <span
                        aria-hidden="true"
                        className={cn(
                          'h-2 rounded-full transition-colors duration-150',
                          dotIdx === safeIdx
                            ? 'w-5 bg-primary'
                            : 'w-2 bg-muted-foreground/40 hover:bg-muted-foreground/70',
                        )}
                      />
                    </button>
                  ))}
                </div>
              )}
              <span className="text-xs text-muted-foreground tabular-nums">
                {safeIdx + 1} / {count}
              </span>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

export function BlockPageRenderer({
  blocks,
  schemes,
  selectedId,
  onSelectBlock,
  previewMode = false,
  previewViewport,
}: {
  blocks: T.PageBlockItem[];
  schemes?: T.ColorSchemeInput[];
  selectedId?: string | null;
  onSelectBlock?: (id: string) => void;
  previewMode?: boolean;
  previewViewport?: PreviewViewport;
}) {
  const { t, i18n } = useTranslation();
  const user = useCurrentUser();
  const visibleBlocks = blocks.filter((b) => b.visible !== false);

  const needsStats = visibleBlocks.some((b) => b.type === 'stats_bar');
  const needsPhotos = visibleBlocks.some((b) =>
    ['featured_photos', 'carousel', 'gallery_showcase'].includes(b.type),
  );
  const needsTags = visibleBlocks.some((b) => b.type === 'popular_tags');
  const needsAuthors = visibleBlocks.some((b) => b.type === 'active_authors');
  const needsPlans = visibleBlocks.some((b) => b.type === 'plans');
  const maxAuthorsLimit = Math.max(
    8,
    ...visibleBlocks
      .filter((b) => b.type === 'active_authors')
      .map((b) => Number(b.props?.limit) || 8),
  );

  const statsQ = useQuery({
    queryKey: ['public', 'stat'],
    enabled: needsStats,
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      api.get<{
        total_photos: number;
        total_users: number;
        total_bytes: number;
        today_uploads: number;
      }>('/api/v1/stat', undefined, { signal }),
  });

  const photosQ = useQuery({
    queryKey: ['public', 'explore', 'featured-blocks'],
    enabled: needsPhotos,
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      fetchList<T.PhotoItem>('/api/v1/explore/photos', { per_page: 12 }, signal),
  });

  const tagsQ = useQuery({
    queryKey: ['public', 'explore', 'popular-tags'],
    enabled: needsTags,
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      api.get<Array<{ name: string; count?: number; usage_count?: number }>>(
        '/api/v1/explore/photos/popular-tags',
        undefined,
        {
          signal,
        },
      ),
  });

  const authorsQ = useQuery({
    queryKey: ['public', 'explore', 'active-authors', maxAuthorsLimit],
    enabled: needsAuthors,
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      api.get<T.ActiveAuthorItem[]>(
        '/api/v1/explore/authors',
        { limit: maxAuthorsLimit },
        { signal },
      ),
  });

  const plansQ = useQuery({
    queryKey: PLANS_QUERY_KEY,
    enabled: needsPlans && Boolean(user),
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      api.get<T.PlansCatalogResponse>('/api/v1/plans', undefined, { signal }),
  });

  const wrap = (b: T.PageBlockItem, body: React.ReactNode) => {
    const styleCfg = blockStyleProp(b.props ?? {});
    const hideDesktop = Boolean(styleCfg.hideOnDesktop);
    const hideMobile = Boolean(styleCfg.hideOnMobile);

    // Viewport-aware visibility simulation inside Studio preview
    if (previewMode && previewViewport) {
      const hiddenInPreview =
        (previewViewport === 'mobile' && hideMobile) ||
        (previewViewport !== 'mobile' && hideDesktop);
      if (hiddenInPreview) return null;
    }

    const responsiveVisCls =
      !previewMode && hideDesktop && hideMobile
        ? 'hidden'
        : !previewMode && hideMobile
          ? 'hidden md:block'
          : !previewMode && hideDesktop
            ? 'md:hidden'
            : '';

    const isSel = previewMode && selectedId === b.id;
    const scIdx = typeof b.props?.schemeIndex === 'number' ? b.props.schemeIndex : -1;
    const blockScheme = scIdx >= 0 && schemes?.[scIdx] ? schemes[scIdx] : undefined;
    const inlineStyle: React.CSSProperties = { ...(deriveInlineSchemeStyle(blockScheme) ?? {}) };
    let hasCustomBg = Boolean(blockScheme);

    if (styleCfg.bgMode === 'color' && isSafeBlockColor(styleCfg.bgColor)) {
      inlineStyle.backgroundColor = styleCfg.bgColor.trim();
      hasCustomBg = true;
    } else if (styleCfg.bgMode === 'gradient' && isSafeBlockGradient(styleCfg.bgGradient)) {
      inlineStyle.backgroundImage = styleCfg.bgGradient.trim();
      hasCustomBg = true;
    }
    const bgImgUrl =
      styleCfg.bgMode === 'image' && styleCfg.bgImage && isSafeUrl(styleCfg.bgImage)
        ? styleCfg.bgImage
        : undefined;
    if (bgImgUrl) hasCustomBg = true;

    const widthCls = containerWidthClass(styleCfg.containerWidth);
    const padCls = paddingYClass(styleCfg.paddingY);
    const isFullBleed = styleCfg.containerWidth === 'full';

    return (
      <div
        key={b.id}
        data-block-id={b.id}
        data-block-type={b.type}
        data-block-width={styleCfg.containerWidth ?? 'wide'}
        className={cn('w-full', padCls, responsiveVisCls)}
      >
        <div className={cn('mx-auto w-full', widthCls)}>
          <div
            style={Object.keys(inlineStyle).length > 0 ? inlineStyle : undefined}
            className={cn(
              'relative w-full',
              hasCustomBg &&
                (isFullBleed
                  ? 'overflow-hidden p-4 sm:p-6'
                  : 'overflow-hidden rounded-card p-4 sm:p-6'),
              previewMode &&
                onSelectBlock &&
                'rounded-card transition-colors duration-150 hover:ring-1 hover:ring-ring',
              isSel && 'ring-2 ring-ring',
            )}
          >
            {bgImgUrl && (
              <>
                <img
                  src={bgImgUrl}
                  alt=""
                  loading="lazy"
                  className="pointer-events-none absolute inset-0 h-full w-full object-cover opacity-25"
                />
                <div
                  aria-hidden="true"
                  className="pointer-events-none absolute inset-0 bg-background/40"
                />
              </>
            )}
            {previewMode && onSelectBlock && (
              <button
                type="button"
                aria-label={b.type}
                onClick={() => onSelectBlock(b.id)}
                className="absolute inset-0 z-10 cursor-pointer border-0 bg-transparent p-0"
              />
            )}
            <div className="relative z-0">{body}</div>
          </div>
        </div>
      </div>
    );
  };

  return (
    <div className="w-full py-2">
      {visibleBlocks.map((b) => {
        const p = b.props ?? {};
        switch (b.type) {
          case 'notice_banner':
            return wrap(
              b,
              <div className="vercel-card flex items-center justify-center gap-2 rounded-card bg-subtle px-4 py-3 text-center text-sm text-foreground">
                <I.Sparkles className="h-4 w-4 shrink-0 text-primary" />
                <span>{strProp(p, 'text', t('studio.blocks.notice_banner'))}</span>
              </div>,
            );

          case 'hero': {
            const layout = strProp(p, 'layout', 'centered');
            const bgUrl = strProp(p, 'backgroundUrl');
            const showUpload = p.showUploadCard !== false;
            const subtitle = strProp(p, 'subtitle').trim();
            return wrap(
              b,
              <section className="vercel-card relative overflow-hidden rounded-card bg-card px-6 py-12 sm:px-12 sm:py-16">
                {bgUrl && isSafeUrl(bgUrl) && (
                  <img
                    src={bgUrl}
                    alt=""
                    className="pointer-events-none absolute inset-0 h-full w-full object-cover opacity-20"
                  />
                )}
                <div
                  className={cn(
                    'relative z-10 grid items-center gap-8',
                    layout === 'split' && showUpload
                      ? 'lg:grid-cols-12'
                      : 'mx-auto max-w-3xl text-center',
                  )}
                >
                  <div className={cn(layout === 'split' && showUpload ? 'lg:col-span-7' : '')}>
                    <h1 className="text-3xl font-semibold tracking-tight text-foreground sm:text-5xl">
                      {strProp(p, 'title', t('studio.defaultHeroTitle'))}
                    </h1>
                    {subtitle && <p className="mt-4 text-base text-muted-foreground">{subtitle}</p>}
                    <div
                      className={cn(
                        'gap-bridge-row mt-6 flex flex-wrap gap-3',
                        layout === 'split' && showUpload ? 'justify-start' : 'justify-center',
                      )}
                    >
                      <Link
                        to="/upload"
                        className={K.btnClass('default', 'default', 'rounded-button px-6')}
                      >
                        <I.Upload className="h-4 w-4" />
                        <span>{t('portal.nav.upload')}</span>
                      </Link>
                      <Link
                        to="/explore"
                        className={K.btnClass('outline', 'default', 'rounded-button px-6')}
                      >
                        <span>{t('portal.nav.explore')}</span>
                      </Link>
                    </div>
                  </div>
                  {showUpload && (
                    <div
                      className={cn(
                        'border-t border-border pt-6 text-center',
                        layout === 'split'
                          ? 'lg:col-span-5 lg:border-t-0 lg:border-l lg:pt-0 lg:pl-8'
                          : 'mt-4',
                      )}
                    >
                      <I.Upload className="mx-auto h-8 w-8 text-muted-foreground" />
                      <p className="mt-3 text-sm font-medium text-foreground">
                        {t('studio.uploadBoxTitle')}
                      </p>
                      <Link
                        to="/upload"
                        className={K.btnClass('outline', 'sm', 'mt-4 inline-flex')}
                      >
                        {t('portal.home.quickUpload')}
                      </Link>
                    </div>
                  )}
                </div>
              </section>,
            );
          }

          case 'stats_bar': {
            const st = statsQ.data;
            const enabledKeys = arrProp<string>(p, 'items');
            const allCells = [
              { k: 'photos', label: t('studio.statPhotos'), val: String(st?.total_photos ?? 0) },
              { k: 'users', label: t('studio.statUsers'), val: String(st?.total_users ?? 0) },
              {
                k: 'storage',
                label: t('studio.statStorage'),
                val: formatBytes(st?.total_bytes ?? 0),
              },
              { k: 'today', label: t('studio.statToday'), val: String(st?.today_uploads ?? 0) },
            ];
            const cells =
              enabledKeys.length > 0 ? allCells.filter((c) => enabledKeys.includes(c.k)) : allCells;
            return wrap(
              b,
              <div className="grid grid-cols-2 gap-4 sm:grid-cols-4">
                {cells.map((c) => (
                  <div
                    key={c.k}
                    className="vercel-card stagger-item rounded-card bg-card p-5 text-center"
                  >
                    <p className="text-2xl font-semibold text-foreground tabular-nums">{c.val}</p>
                    <p className="mt-1 text-xs text-muted-foreground">{c.label}</p>
                  </div>
                ))}
              </div>,
            );
          }

          case 'features': {
            const items = arrProp<{ icon?: string; title?: string; desc?: string }>(p, 'items');
            const cols =
              Number(p.columns) === 2
                ? 'md:grid-cols-2'
                : Number(p.columns) === 4
                  ? 'md:grid-cols-4'
                  : 'md:grid-cols-3';
            return wrap(
              b,
              <section className="space-y-6">
                {strProp(p, 'title') && (
                  <h2 className="text-center text-2xl font-semibold text-foreground">
                    {strProp(p, 'title')}
                  </h2>
                )}
                <div className={cn('grid grid-cols-1 gap-4', cols)}>
                  {items.map((it) => {
                    const Icon = ICON_MAP[it.icon ?? 'sparkles'] ?? I.Sparkles;
                    return (
                      <div
                        key={`${b.id}-f-${it.icon ?? ''}-${it.title ?? ''}-${it.desc ?? ''}`}
                        className="vercel-card stagger-item space-y-3 rounded-card bg-card p-6"
                      >
                        <div className="inline-flex h-10 w-10 items-center justify-center rounded-inset-1 bg-muted text-foreground">
                          <Icon className="h-5 w-5" />
                        </div>
                        <h3 className="text-base font-medium text-foreground">{it.title}</h3>
                        <p className="text-sm leading-relaxed text-muted-foreground">{it.desc}</p>
                      </div>
                    );
                  })}
                </div>
              </section>,
            );
          }

          case 'carousel': {
            const limit = Number(p.limit) || 8;
            const photos = (photosQ.data ?? []).slice(0, limit);
            return wrap(
              b,
              <PhotoCarouselBlock
                title={strProp(p, 'title', t('studio.blocks.carousel'))}
                photos={photos}
                autoplay={p.autoplay !== false}
                previewMode={previewMode}
              />,
            );
          }

          case 'featured_photos':
          case 'gallery_showcase': {
            const limit = Number(p.limit) || 8;
            const photos = (photosQ.data ?? []).slice(0, limit);
            const showCaption = b.type === 'gallery_showcase';
            return wrap(
              b,
              <section className="space-y-4">
                <div className="flex items-center justify-between">
                  <h2 className="text-xl font-semibold text-foreground">
                    {strProp(
                      p,
                      'title',
                      t(
                        b.type === 'gallery_showcase'
                          ? 'studio.blocks.gallery_showcase'
                          : 'studio.blocks.featured_photos',
                      ),
                    )}
                  </h2>
                  <Link
                    to="/explore"
                    className="text-xs text-muted-foreground hover:text-foreground"
                  >
                    {t('common.viewAll')}
                  </Link>
                </div>
                {photos.length === 0 ? (
                  <div className="rounded-card border border-dashed border-border p-10 text-center text-xs text-muted-foreground">
                    {t('common.noData')}
                  </div>
                ) : (
                  <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
                    {photos.map((ph) => (
                      <div
                        key={ph.id}
                        className="vercel-card stagger-item overflow-hidden rounded-card bg-card"
                      >
                        <img
                          src={ph.thumbnail_url || ph.url}
                          alt={ph.title || ph.original_name}
                          loading="lazy"
                          className="aspect-[4/3] w-full bg-muted object-cover"
                        />
                        {showCaption && (
                          <div className="border-t border-border px-3 py-2">
                            <p className="truncate text-xs font-medium text-foreground">
                              {ph.title || ph.original_name}
                            </p>
                          </div>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </section>,
            );
          }

          case 'popular_tags': {
            const tags = tagsQ.data ?? [];
            return wrap(
              b,
              <section className="space-y-4">
                <h2 className="text-xl font-semibold text-foreground">
                  {strProp(p, 'title', t('studio.blocks.popular_tags'))}
                </h2>
                {tags.length === 0 ? (
                  <div className="rounded-card border border-dashed border-border p-6 text-center text-xs text-muted-foreground">
                    {t('common.noData')}
                  </div>
                ) : (
                  <div className="gap-bridge-row flex flex-wrap gap-2">
                    {tags.map((tg) => (
                      <Link
                        key={tg.name}
                        to={`/explore?tag=${encodeURIComponent(tg.name)}`}
                        className="hit-target text-box-trim inline-flex items-center gap-2 rounded-full border border-border bg-card px-3 py-1 text-xs text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98]"
                      >
                        <span>#{tg.name}</span>
                        <span className="text-muted-foreground tabular-nums">
                          {tg.usage_count ?? tg.count ?? 0}
                        </span>
                      </Link>
                    ))}
                  </div>
                )}
              </section>,
            );
          }

          case 'active_authors': {
            const limit = Number(p.limit) || 8;
            const authors = (authorsQ.data ?? []).slice(0, limit);
            return wrap(
              b,
              <section className="space-y-4">
                <div className="flex items-center justify-between gap-2">
                  <h2 className="text-xl font-semibold text-foreground">
                    {strProp(p, 'title', t('studio.blocks.active_authors'))}
                  </h2>
                  <Link
                    to="/explore"
                    className="text-xs text-muted-foreground hover:text-foreground"
                  >
                    {t('common.viewAll')}
                  </Link>
                </div>
                {authors.length === 0 ? (
                  <div className="rounded-card border border-dashed border-border bg-card p-6 text-center text-xs text-muted-foreground">
                    {t('common.noData')}
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
                    {authors.map((au) => (
                      <Link
                        key={au.id}
                        to={`/u/${encodeURIComponent(au.username)}`}
                        className="vercel-card stagger-item flex items-center gap-3 rounded-card bg-card p-4 transition-[background-color,transform] duration-150 ease-snappy hover:bg-subtle/40 active:scale-[0.98]"
                      >
                        <K.UserAvatar
                          src={au.avatar_url}
                          name={au.nickname || au.username}
                          alt={au.username}
                          className="h-11 w-11 shrink-0 border border-border"
                        />
                        <div className="min-w-0 flex-1 space-y-1">
                          <p className="truncate text-sm font-medium text-foreground">
                            {au.nickname || au.username}
                          </p>
                          <p className="truncate font-mono text-xs text-muted-foreground">
                            @{au.username}
                          </p>
                          <div className="flex items-center gap-3 text-xs text-muted-foreground tabular-nums">
                            <span className="inline-flex items-center gap-1">
                              <I.Image className="h-3 w-3 shrink-0" />
                              {au.photo_count}
                            </span>
                            <span className="inline-flex items-center gap-1">
                              <I.Heart className="h-3 w-3 shrink-0" />
                              {au.likes_count}
                            </span>
                          </div>
                        </div>
                      </Link>
                    ))}
                  </div>
                )}
              </section>,
            );
          }

          case 'plans': {
            const plans = plansQ.data?.plans ?? [];
            return wrap(
              b,
              <section className="space-y-6">
                <h2 className="text-center text-2xl font-semibold text-foreground">
                  {strProp(p, 'title', t('portal.nav.plans'))}
                </h2>
                {plans.length === 0 ? (
                  <div className="vercel-card flex flex-col items-center gap-3 rounded-card border border-border bg-card p-8 text-center">
                    <p className="text-sm text-muted-foreground">
                      {user ? t('common.noData') : t('studio.plansSignInHint')}
                    </p>
                    <Link
                      to={user ? '/plans' : '/login'}
                      className={K.btnClass('outline', 'sm', 'inline-flex')}
                    >
                      {user ? t('portal.nav.plans') : t('common.login')}
                    </Link>
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
                    {plans.map((pl) => {
                      const first = pl.prices[0];
                      return (
                        <div
                          key={pl.id}
                          className="vercel-card flex flex-col justify-between space-y-4 rounded-card border border-border bg-card p-6"
                        >
                          <div className="space-y-2">
                            <h3 className="text-lg font-medium text-foreground">{pl.name}</h3>
                            <p className="text-xs text-muted-foreground">{pl.intro}</p>
                            {first && (
                              <p className="pt-2 text-2xl font-semibold text-foreground tabular-nums">
                                {formatCurrency(first.price_cents, first.currency, i18n.language)}
                              </p>
                            )}
                            <ul className="space-y-1 pt-2 text-xs text-secondary-foreground">
                              {pl.features.map((ft) => (
                                <li key={`${pl.id}-${ft}`} className="flex items-center gap-2">
                                  <I.Check className="h-3 w-3 shrink-0 text-success" />
                                  <span>{ft}</span>
                                </li>
                              ))}
                            </ul>
                          </div>
                          <Link to="/plans" className={K.btnClass('default', 'sm', 'w-full')}>
                            {t('portal.nav.plans')}
                          </Link>
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>,
            );
          }

          case 'faq': {
            const items = arrProp<{ q?: string; a?: string }>(p, 'items');
            return wrap(
              b,
              <section className="mx-auto max-w-3xl space-y-4">
                <h2 className="text-center text-2xl font-semibold text-foreground">
                  {strProp(p, 'title', 'FAQ')}
                </h2>
                <div className="divide-y divide-border rounded-card border border-border bg-card">
                  {items.map((it) => (
                    <div key={`${b.id}-q-${it.q ?? ''}-${it.a ?? ''}`} className="space-y-2 p-5">
                      <h3 className="text-sm font-medium text-foreground">{it.q}</h3>
                      <p className="text-sm text-muted-foreground">{it.a}</p>
                    </div>
                  ))}
                </div>
              </section>,
            );
          }

          case 'media_text': {
            const img = strProp(p, 'imageUrl');
            return wrap(
              b,
              <section className="vercel-card grid grid-cols-1 items-center gap-6 rounded-card border border-border bg-card p-6 md:grid-cols-2">
                <div className="space-y-3">
                  <h2 className="text-2xl font-semibold text-foreground">{strProp(p, 'title')}</h2>
                  <p className="text-sm leading-relaxed text-muted-foreground">
                    {strProp(p, 'body')}
                  </p>
                </div>
                {img && isSafeUrl(img) ? (
                  <img
                    src={img}
                    alt=""
                    className="aspect-[16/10] w-full rounded-inset-2 object-cover"
                  />
                ) : (
                  <div className="flex aspect-[16/10] items-center justify-center rounded-inset-2 bg-subtle text-muted-foreground">
                    <I.Image className="h-8 w-8" />
                  </div>
                )}
              </section>,
            );
          }

          case 'cta_banner': {
            const rawHref = strProp(p, 'buttonHref', '/register').trim();
            const btnLabel = strProp(p, 'buttonLabel', t('common.register'));
            const btnCls = K.btnClass('default', 'default', 'shrink-0 rounded-lg px-6');
            return wrap(
              b,
              <section className="vercel-card flex flex-col items-center justify-between gap-4 rounded-card border border-border bg-subtle px-8 py-10 text-center sm:flex-row sm:text-left">
                <div className="space-y-1">
                  <h2 className="text-xl font-semibold text-foreground">
                    {strProp(p, 'title', t('studio.blocks.cta_banner'))}
                  </h2>
                  {strProp(p, 'subtitle') && (
                    <p className="text-sm text-muted-foreground">{strProp(p, 'subtitle')}</p>
                  )}
                </div>
                {isSafeHttpUrl(rawHref) ? (
                  <a href={rawHref} target="_blank" rel="noopener noreferrer" className={btnCls}>
                    {btnLabel}
                  </a>
                ) : (
                  <Link to={isSafeInternalPath(rawHref) ? rawHref : '/register'} className={btnCls}>
                    {btnLabel}
                  </Link>
                )}
              </section>,
            );
          }

          case 'custom_markdown':
            return wrap(
              b,
              <section className="vercel-card rounded-card border border-border bg-card p-6">
                <SafeMarkdown content={strProp(p, 'markdown')} />
              </section>,
            );

          case 'spacer': {
            const sz = strProp(p, 'size', 'md');
            const hCls = sz === 'sm' ? 'h-4' : sz === 'lg' ? 'h-16' : 'h-8';
            return wrap(b, <div className={hCls} aria-hidden="true" />);
          }

          default:
            return null;
        }
      })}
    </div>
  );
}
