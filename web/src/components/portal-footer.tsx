import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { createKeyPool, parseSafeHref, SafeActionLink } from '@/components/home-blocks';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import type { SiteConfigs } from '@/lib/api';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { cn, isSafeHttpUrl, isSafeUrl } from '@/lib/utils';

const LazyQrCodeCanvas = React.lazy(async () => ({
  default: (await import('@/components/qr/QrCodeCanvas')).QrCodeCanvas,
}));

type IconCmp = React.ComponentType<{ className?: string }>;

const HOV =
  'text-box-trim text-muted-foreground transition-colors duration-150 hover:text-foreground';

function resolveContactIcon(name?: string): [IconCmp, string] {
  switch (name) {
    case 'qq':
      return [I.MessageSquare, 'text-info'];
    case 'wechat':
      return [I.MessageSquare, 'text-success'];
    case 'mail':
      return [I.Mail, 'text-info'];
    case 'phone':
      return [I.Phone, 'text-success'];
    case 'globe':
      return [I.Globe, 'text-secondary-foreground'];
    default:
      return [I.MessageSquare, 'text-secondary-foreground'];
  }
}

function parseSafeMailto(raw?: string | null): string | null {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s || s.length > 256 || /[\s\\<>]/.test(s)) return null;
  if (/^mailto:[^@\s]+@[^@\s]+$/i.test(s)) return s;
  return null;
}

function mergeFooterColumns(
  configured: ReadonlyArray<T.FooterColumn>,
  footerPages: ReadonlyArray<T.CustomPageItem>,
  defaults: {
    productsTitle: string;
    supportTitle: string;
    aboutTitle: string;
    allowExplore: boolean;
    labels: {
      upload: string;
      explore: string;
      plans: string;
      tokens: string;
      photos: string;
      albums: string;
      shares: string;
      tickets: string;
    };
  },
): Array<{ title: string; links: Array<{ label: string; href: string }> }> {
  const cols: Array<{ title: string; links: Array<{ label: string; href: string }> }> =
    configured.length > 0
      ? configured.slice(0, 4).map((c) => ({
          title: (c.title ?? '').trim(),
          links: (Array.isArray(c.links) ? c.links : [])
            .filter((l) => (l.label ?? '').trim().length > 0)
            .map((l) => ({ label: (l.label ?? '').trim(), href: (l.href ?? '').trim() })),
        }))
      : [
          {
            title: defaults.productsTitle,
            links: [
              { label: defaults.labels.upload, href: '/upload' },
              ...(defaults.allowExplore
                ? [{ label: defaults.labels.explore, href: '/explore' }]
                : []),
              { label: defaults.labels.plans, href: '/pricing' },
              { label: defaults.labels.tokens, href: '/settings/tokens' },
            ],
          },
          {
            title: defaults.supportTitle,
            links: [
              { label: defaults.labels.photos, href: '/photos' },
              { label: defaults.labels.albums, href: '/albums' },
              { label: defaults.labels.shares, href: '/shares' },
              { label: defaults.labels.tickets, href: '/user/tickets' },
            ],
          },
        ];

  const unmatched: Array<{ label: string; href: string }> = [];
  const pushUnique = (
    target: { links: Array<{ label: string; href: string }> },
    item: { label: string; href: string },
  ) => {
    if (!target.links.some((x) => x.href === item.href && x.label === item.label)) {
      target.links.push(item);
    }
  };

  for (const pg of footerPages) {
    const href =
      pg.type === 'external' && pg.url && isSafeHttpUrl(pg.url) ? pg.url : `/p/${pg.slug}`;
    const item = { label: pg.name, href };
    const grp = (pg.footer_group ?? '').trim();
    if (grp) {
      const hit = cols.find((c) => c.title.toLowerCase() === grp.toLowerCase());
      if (hit) {
        pushUnique(hit, item);
        continue;
      }
      if (cols.length < 4) {
        cols.push({ title: grp, links: [item] });
        continue;
      }
    }
    unmatched.push(item);
  }

  if (unmatched.length > 0) {
    const aboutCol = cols.find(
      (c) =>
        c.title.toLowerCase() === defaults.aboutTitle.toLowerCase() ||
        c.title === '关于我们' ||
        c.title.toLowerCase() === 'about',
    );
    if (aboutCol) {
      for (const item of unmatched) pushUnique(aboutCol, item);
    } else if (cols.length < 4) {
      cols.push({ title: defaults.aboutTitle, links: unmatched });
    } else {
      const last = cols[cols.length - 1];
      if (last) {
        for (const item of unmatched) pushUnique(last, item);
      }
    }
  }

  return cols.filter((c) => c.title.length > 0 || c.links.length > 0);
}

export function PortalFooter(p: {
  configs?: SiteConfigs;
  siteName: string;
  logoSrc?: string;
  allowExplore: boolean;
  compactOnly?: boolean;
  stageMode?: boolean;
  footerPages: T.CustomPageItem[];
  onOpenFeedback: () => void;
}) {
  const { t } = useTranslation();
  const fx = (k: string) => t(`portal.footer.${k}`);
  const stage = Boolean(p.stageMode);
  const linkCls = stage
    ? 'text-box-trim text-stage-fg-subtle transition-colors duration-150 hover:text-stage-accent-link'
    : HOV;
  const rawFc = p.configs?.appearance?.footer_config;
  const fc = rawFc && typeof rawFc === 'object' && !Array.isArray(rawFc) ? rawFc : undefined;
  const year = new Date().getFullYear();
  const metaParts: Array<{ key: string; text: string; numeric?: boolean }> = [
    { key: 'year', text: `© ${year}`, numeric: true },
    ...(p.configs?.site?.icp ? [{ key: 'icp', text: p.configs.site.icp }] : []),
    ...(p.configs?.appearance?.footer_text
      ? [{ key: 'footer', text: p.configs.appearance.footer_text }]
      : []),
  ];

  if (p.compactOnly || fc?.layout === 'compact') {
    return (
      <footer
        className={cn(
          'mt-auto border-t',
          stage
            ? 'border-stage-hairline bg-stage-bg text-stage-fg-subtle'
            : 'border-border bg-background text-muted-foreground',
        )}
      >
        <div className="mx-auto flex max-w-[1280px] flex-col items-start justify-between gap-6 px-page-x py-8 text-xs sm:flex-row sm:items-center sm:px-page-x-lg">
          <div className="flex flex-wrap items-center gap-2">
            <K.BrandLogo src={p.logoSrc} className="h-5 w-5" />
            <span
              className={cn(
                'text-box-trim font-medium',
                stage ? 'text-stage-fg' : 'text-foreground',
              )}
            >
              {p.siteName}
            </span>
            {metaParts.map((part) => (
              <React.Fragment key={part.key}>
                <span aria-hidden="true">|</span>
                <span className={cn('text-box-trim', part.numeric && 'tabular-nums')}>
                  {part.text}
                </span>
              </React.Fragment>
            ))}
          </div>
          <div className="gap-bridge-row flex flex-wrap items-center gap-4">
            {p.allowExplore && (
              <Link
                to="/explore"
                onPointerEnter={() => prefetchRoute('/explore')}
                onFocus={() => prefetchRoute('/explore')}
                className={linkCls}
              >
                {t('portal.nav.explore')}
              </Link>
            )}
            {p.footerPages.map((pg) =>
              pg.type === 'external' && isSafeHttpUrl(pg.url) ? (
                <a
                  key={pg.id}
                  href={pg.url}
                  target="_blank"
                  rel="noopener noreferrer"
                  className={linkCls}
                >
                  {pg.name}
                </a>
              ) : (
                <Link
                  key={pg.id}
                  to={`/p/${pg.slug}`}
                  onPointerEnter={() => prefetchRoute(`/p/${pg.slug}`)}
                  onFocus={() => prefetchRoute(`/p/${pg.slug}`)}
                  className={linkCls}
                >
                  {pg.name}
                </Link>
              ),
            )}
            <button
              type="button"
              onClick={p.onOpenFeedback}
              className={`hit-target inline-flex items-center gap-1 transition-[color,transform] duration-150 ease-snappy active:scale-[0.98] ${linkCls}`}
            >
              <I.MessageSquare className="h-3 w-3" />
              {t('ops.feedbackBtn')}
            </button>
          </div>
        </div>
      </footer>
    );
  }

  const description =
    fc?.description?.trim() ||
    p.configs?.site?.description?.trim() ||
    p.configs?.site?.subtitle?.trim() ||
    '';

  const columns = mergeFooterColumns(Array.isArray(fc?.columns) ? fc.columns : [], p.footerPages, {
    productsTitle: fx('productsTitle'),
    supportTitle: fx('supportTitle'),
    aboutTitle: fx('aboutTitle'),
    allowExplore: p.allowExplore,
    labels: {
      upload: t('portal.nav.upload'),
      explore: t('portal.nav.explore'),
      plans: t('portal.nav.plans'),
      tokens: t('portal.nav.tokens'),
      photos: t('portal.nav.photos'),
      albums: t('portal.nav.albums'),
      shares: t('portal.nav.shares'),
      tickets: t('portal.nav.tickets'),
    },
  });

  const contacts = (Array.isArray(fc?.contacts) ? fc.contacts : [])
    .filter((c) => (c.label ?? '').trim() || (c.value ?? '').trim())
    .slice(0, 6);
  const hasContact = contacts.length > 0;

  const qrMode =
    fc?.qr_mode === 'none' || fc?.qr_mode === 'custom_image' ? fc.qr_mode : 'auto_site';
  const qrTargetUrl =
    fc?.qr_target_url?.trim() ||
    p.configs?.site?.url?.trim() ||
    (typeof window !== 'undefined' ? window.location.origin : '');
  const safeQrImg =
    qrMode === 'custom_image' && fc?.qr_image_url && isSafeUrl(fc.qr_image_url)
      ? fc.qr_image_url.trim()
      : '';
  const hasQr =
    (qrMode === 'auto_site' && Boolean(qrTargetUrl)) ||
    (qrMode === 'custom_image' && Boolean(safeQrImg));
  const qrLabel = fc?.qr_title?.trim() || fx('qrDefaultTitle');
  const qrSubtitle = fc?.qr_subtitle?.trim() || '';

  const brandColSpan = hasContact ? 'lg:col-span-3' : 'lg:col-span-4';
  const midColSpan =
    hasContact && hasQr ? 'lg:col-span-4' : hasContact || hasQr ? 'lg:col-span-6' : 'lg:col-span-8';
  const midGridCols =
    columns.length <= 1
      ? 'grid-cols-1'
      : columns.length === 2
        ? 'grid-cols-2'
        : columns.length === 3
          ? 'grid-cols-2 sm:grid-cols-3'
          : 'grid-cols-2 sm:grid-cols-4';

  const nextColKey = createKeyPool();
  const nextContactKey = createKeyPool();

  return (
    <footer
      data-footer-layout="columns"
      className={cn(
        'mt-auto overflow-hidden border-t',
        stage
          ? 'border-stage-hairline bg-stage-bg text-stage-fg-subtle'
          : 'border-border bg-background text-muted-foreground',
      )}
    >
      <div className="mx-auto max-w-[1280px] px-page-x pt-band pb-page-y sm:px-page-x-lg">
        <div className="grid grid-cols-1 gap-gutter-lg lg:grid-cols-12 lg:gap-band-sm">
          {/* Zone 1: Brand & Site Description */}
          <div className={cn('min-w-0 space-y-4', brandColSpan)}>
            <Link to="/" className="inline-flex items-center gap-2">
              <K.BrandLogo src={p.logoSrc} className="h-5 w-5" />
              <span
                className={cn(
                  'text-box-trim text-sm font-semibold tracking-tight',
                  stage ? 'text-stage-fg' : 'text-foreground',
                )}
              >
                {p.siteName}
              </span>
            </Link>
            {description && (
              <p
                className={cn(
                  'max-w-xs text-pretty text-caption leading-5',
                  stage ? 'text-stage-fg-subtle' : 'text-muted-foreground',
                )}
              >
                {description}
              </p>
            )}
          </div>

          {/* Zone 2: Multi-Column Navigation Links + Footer Custom Pages */}
          {columns.length > 0 && (
            <div className={cn('grid min-w-0 gap-8', midColSpan, midGridCols)}>
              {columns.map((col) => {
                const nextLinkKey = createKeyPool();
                return (
                  <div key={nextColKey(col.title)} className="min-w-0 space-y-3">
                    {col.title && (
                      <h3
                        className={cn(
                          'type-dala-nav text-box-trim',
                          stage ? 'text-stage-fg' : 'text-foreground',
                        )}
                      >
                        {col.title}
                      </h3>
                    )}
                    <ul className="gap-bridge-col flex flex-col gap-2 text-caption">
                      {col.links.map((lnk) => {
                        const parsed = parseSafeHref(lnk.href);
                        return (
                          <li key={nextLinkKey(`${lnk.label}|${lnk.href}`)}>
                            {parsed ? (
                              <SafeActionLink href={parsed} className={cn('inline-flex', linkCls)}>
                                {lnk.label}
                              </SafeActionLink>
                            ) : (
                              <span className="text-box-trim inline-flex">{lnk.label}</span>
                            )}
                          </li>
                        );
                      })}
                    </ul>
                  </div>
                );
              })}
            </div>
          )}

          {/* Zone 3: Contact Us */}
          {hasContact && (
            <div className="min-w-0 space-y-3 lg:col-span-3">
              <h3
                className={cn(
                  'type-dala-nav text-box-trim',
                  stage ? 'text-stage-fg' : 'text-foreground',
                )}
              >
                {fc?.contact_title?.trim() || fx('contactTitle')}
              </h3>
              <ul className="gap-bridge-col flex flex-col gap-2 text-caption">
                {contacts.map((c) => {
                  const [Icon, iconCls] = resolveContactIcon(c.icon);
                  const mailto = parseSafeMailto(c.href);
                  const parsed = mailto ? null : parseSafeHref(c.href);
                  const valCls = cn(
                    'text-box-trim font-normal tabular-nums underline-offset-4 transition-colors duration-150 hover:underline',
                    stage ? 'text-stage-fg hover:text-stage-accent-link' : 'text-foreground',
                  );
                  const valNode = mailto ? (
                    <a href={mailto} className={valCls}>
                      {c.value}
                    </a>
                  ) : parsed ? (
                    <SafeActionLink href={parsed} className={valCls}>
                      {c.value}
                    </SafeActionLink>
                  ) : (
                    <span
                      className={cn(
                        'text-box-trim font-normal tabular-nums',
                        stage ? 'text-stage-fg' : 'text-foreground',
                      )}
                    >
                      {c.value}
                    </span>
                  );
                  return (
                    <li
                      key={nextContactKey(`${c.label}|${c.value}`)}
                      className="flex items-center gap-2"
                    >
                      <Icon className={cn('h-4 w-4 shrink-0', iconCls)} />
                      <span className="min-w-0 truncate">
                        {c.label && (
                          <span
                            className={cn(
                              'mr-1',
                              stage ? 'text-stage-fg-subtle' : 'text-muted-foreground',
                            )}
                          >
                            {c.label}:
                          </span>
                        )}
                        {valNode}
                      </span>
                    </li>
                  );
                })}
              </ul>
            </div>
          )}

          {/* Zone 4: QR Code Card */}
          {hasQr && (
            <div className="flex flex-col items-start gap-2 lg:col-span-2 lg:items-center lg:text-center">
              <div
                className={cn(
                  'overflow-hidden rounded-card border p-3 [background-clip:padding-box]',
                  stage ? 'border-stage-hairline bg-stage-surface' : 'border-border bg-card',
                )}
              >
                {qrMode === 'auto_site' ? (
                  <React.Suspense
                    fallback={
                      <div aria-hidden="true" className="h-24 w-24 rounded-none bg-muted" />
                    }
                  >
                    <LazyQrCodeCanvas
                      value={qrTargetUrl}
                      label={qrLabel}
                      className="block h-24 w-24 rounded-none"
                    />
                  </React.Suspense>
                ) : (
                  <img
                    src={safeQrImg}
                    alt={qrLabel}
                    width={96}
                    height={96}
                    loading="lazy"
                    decoding="async"
                    className="block h-24 w-24 rounded-none object-contain"
                  />
                )}
              </div>
              <div className="space-y-1">
                <p
                  className={cn(
                    'type-dala-nav text-box-trim',
                    stage ? 'text-stage-fg' : 'text-foreground',
                  )}
                >
                  {qrLabel}
                </p>
                {qrSubtitle && (
                  <p
                    className={cn(
                      'text-xs',
                      stage ? 'text-stage-fg-subtle' : 'text-muted-foreground',
                    )}
                  >
                    {qrSubtitle}
                  </p>
                )}
              </div>
            </div>
          )}
        </div>

        {/* Bottom Copyright, ICP & Feedback Bar */}
        <div
          className={cn(
            'mt-band-sm flex flex-col items-start justify-between gap-stack border-t pt-stack-group text-xs sm:flex-row sm:items-center',
            stage
              ? 'border-stage-hairline text-stage-fg-subtle'
              : 'border-border text-muted-foreground',
          )}
        >
          <div className="flex flex-wrap items-center gap-2">
            <span
              className={cn(
                'text-box-trim font-medium',
                stage ? 'text-stage-fg' : 'text-foreground',
              )}
            >
              {p.siteName}
            </span>
            {metaParts.map((part) => (
              <React.Fragment key={part.key}>
                <span aria-hidden="true" className="text-border-strong">
                  |
                </span>
                <span className={cn('text-box-trim', part.numeric && 'tabular-nums')}>
                  {part.text}
                </span>
              </React.Fragment>
            ))}
          </div>
          <div className="flex flex-wrap items-center gap-4">
            <button
              type="button"
              onClick={p.onOpenFeedback}
              className={`hit-target inline-flex items-center gap-1 transition-[color,transform] duration-150 ease-snappy active:scale-[0.98] ${linkCls}`}
            >
              <I.MessageSquare className="h-3 w-3" />
              {t('ops.feedbackBtn')}
            </button>
          </div>
        </div>
      </div>
    </footer>
  );
}
