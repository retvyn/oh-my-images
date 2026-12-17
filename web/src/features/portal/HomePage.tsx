import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useOutletContext } from 'react-router';
import {
  buildDefaultHomeCapabilities,
  buildDefaultHomeShowcases,
  CustomFeaturesGrid,
  DefaultCapabilitiesGrid,
  FrameCrosshairs,
  MultiDeviceSyncIllustration,
  type ParsedHref,
  ProductShowcaseSection,
  parseSafeBackgroundMedia,
  parseSafeHref,
  SafeActionLink,
  type SafeBackgroundMedia,
  SafeMarkdown,
} from '@/components/home-blocks';
import { Magnetic, TiltPlate, VercelPrismCanvas } from '@/components/home-optical';
import { HeroCliTerminal } from '@/components/home-vercel-widgets';
import { PLANS_QUERY_KEY, useConfigs, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import * as A from '@/lib/api';
import { formatCurrency } from '@/lib/format';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

type IconCmp = React.ComponentType<{ className?: string }>;
type PortalOutletCtx = { hasPinned?: boolean } | null | undefined;

function HeroActions(p: {
  primaryHref: ParsedHref;
  primaryState?: unknown;
  primaryLabel: string;
  PrimaryIcon: IconCmp;
  secondary: { label: string; href: ParsedHref } | null;
  className?: string;
}) {
  return (
    <div className={cn('gap-bridge-x flex shrink-0 flex-wrap items-center gap-3', p.className)}>
      <Magnetic strength={0.14} maxOffset={6}>
        <SafeActionLink
          href={p.primaryHref}
          state={p.primaryState}
          className="vercel-btn-primary text-box-trim inline-flex h-11 items-center justify-center gap-2 whitespace-nowrap px-5 py-3 text-sm font-normal focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background"
        >
          <p.PrimaryIcon className="h-4 w-4 shrink-0" />
          <span>{p.primaryLabel}</span>
        </SafeActionLink>
      </Magnetic>
      {p.secondary && (
        <Magnetic strength={0.12} maxOffset={5}>
          <SafeActionLink
            href={p.secondary.href}
            className="vercel-btn-ghost text-box-trim group inline-flex h-11 items-center justify-center gap-2 whitespace-nowrap bg-background/90 px-5 py-3 text-sm font-normal backdrop-blur-xs focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background"
          >
            <span>{p.secondary.label}</span>
            <I.ArrowUpRight className="h-4 w-4 shrink-0 transition-transform duration-200 group-hover:translate-x-1 group-hover:-translate-y-1" />
          </SafeActionLink>
        </Magnetic>
      )}
    </div>
  );
}

function PrismDraftingHero(p: {
  bgMedia: SafeBackgroundMedia | null;
  showLogo: boolean;
  logoSrc?: string;
  heroTitle: string;
  heroSubtitle: string;
  scrollAria: string;
  showScroll: boolean;
  primaryHref: ParsedHref;
  primaryState?: unknown;
  primaryLabel: string;
  PrimaryIcon: IconCmp;
  secondary: { label: string; href: ParsedHref } | null;
}) {
  const heroRef = React.useRef<HTMLElement | null>(null);
  const prismWindowRef = React.useRef<HTMLDivElement | null>(null);
  const resolvedTheme = useUiStore((s) => s.resolvedTheme);
  const isDark = resolvedTheme === 'dark';

  return (
    <section
      ref={heroRef}
      className="hero-atmosphere relative flex min-h-[min(780px,calc(100dvh-4rem))] w-full flex-col justify-between border-x border-y border-border bg-background"
    >
      <FrameCrosshairs top bottom />
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 -z-10 overflow-hidden bg-background"
      >
        {p.bgMedia?.kind === 'video' ? (
          <>
            <video
              autoPlay
              loop
              muted
              playsInline
              tabIndex={-1}
              src={p.bgMedia.url}
              className="block h-full w-full object-cover object-center"
            />
            <div className="hero-veil pointer-events-none absolute inset-0 bg-background/45" />
          </>
        ) : p.bgMedia?.kind === 'image' ? (
          <>
            <img
              src={p.bgMedia.url}
              alt=""
              width={1600}
              height={960}
              decoding="async"
              fetchPriority="high"
              className="block h-full w-full object-cover object-center select-none"
            />
            <div className="hero-veil pointer-events-none absolute inset-0 bg-background/45" />
          </>
        ) : (
          <VercelPrismCanvas
            isDark={isDark}
            containerRef={heroRef}
            prismAnchorRef={prismWindowRef}
            className="pointer-events-none absolute inset-0"
          />
        )}
      </div>

      {/* Asymmetric 3-zone Vercel composition: display type left, open prism window center, CLI panel right */}
      <div className="relative z-10 grid flex-1 grid-cols-1 items-center gap-8 px-6 py-12 sm:px-8 sm:py-16 lg:grid-cols-12 lg:gap-6 lg:px-8 lg:py-20 xl:px-12">
        <div className="min-w-0 lg:col-span-5">
          {p.showLogo && (
            <div className="stagger-item mb-6">
              <K.BrandLogo src={p.logoSrc} className="h-9 w-9" />
            </div>
          )}
          <h1 className="type-vercel-display stagger-item pb-3 text-balance text-foreground">
            {p.heroTitle}
          </h1>
          {p.heroSubtitle && (
            <p className="stagger-item mt-4 max-w-md text-pretty text-body leading-relaxed text-secondary-foreground">
              {p.heroSubtitle}
            </p>
          )}
          <div className="stagger-item mt-8">
            <HeroActions
              primaryHref={p.primaryHref}
              primaryState={p.primaryState}
              primaryLabel={p.primaryLabel}
              PrimaryIcon={p.PrimaryIcon}
              secondary={p.secondary}
            />
          </div>
        </div>

        <div
          ref={prismWindowRef}
          aria-hidden="true"
          className="h-60 lg:col-span-3 lg:h-auto lg:min-h-48"
        />

        <div className="stagger-item min-w-0 lg:col-span-4">
          <div className="vercel-card overflow-hidden bg-transparent [&>*]:border-0 [&>*]:shadow-none">
            <HeroCliTerminal />
          </div>
        </div>
      </div>

      {p.showScroll && (
        <div className="relative z-10 flex items-center justify-center pb-4">
          <a
            href="#home-intro"
            aria-label={p.scrollAria}
            className="hit-target inline-flex h-8 w-8 items-center justify-center rounded-md text-muted-foreground transition-colors duration-150 hover:bg-muted/60 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="sr-only">{p.scrollAria}</span>
            <span
              aria-hidden="true"
              className="relative block h-6 w-px overflow-hidden bg-border-strong"
            >
              <span className="animate-omi-scroll-line absolute inset-x-0 top-0 h-1/2 bg-foreground" />
            </span>
          </a>
        </div>
      )}
    </section>
  );
}

function LivePlansSection(p: {
  plans: T.PlanItem[];
  title: string;
  viewLabel: string;
  lang: string;
}) {
  if (!p.plans.length) return null;
  return (
    <section className="relative border-b border-border bg-background pt-section">
      <div className="border-b border-border px-6 pb-8 sm:px-8 lg:px-10">
        <h2 className="type-vercel-heading text-box-trim max-w-2xl text-balance text-foreground">
          {p.title}
        </h2>
      </div>
      <div className="overflow-hidden">
        <div className="-mr-px -mb-px grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3">
          {p.plans.slice(0, 3).map((plan) => {
            const sortedPrices = [...plan.prices].sort((a, b) => a.price_cents - b.price_cents);
            const lowest = sortedPrices[0];
            return (
              <div
                key={plan.id}
                className="stagger-item flex min-w-0 flex-col justify-between gap-6 border-r border-b border-border bg-card p-6 sm:p-8"
              >
                <div className="space-y-4">
                  <div className="space-y-2">
                    <h3 className="type-vercel-heading-sm text-box-trim text-foreground">
                      {plan.name}
                    </h3>
                    {plan.intro && (
                      <p className="text-sm leading-relaxed text-secondary-foreground">
                        {plan.intro}
                      </p>
                    )}
                  </div>
                  {lowest && (
                    <div className="flex items-baseline gap-2 border-y border-border py-4">
                      <span className="text-heading text-box-trim font-normal tracking-[-0.04em] text-foreground tabular-nums">
                        {formatCurrency(lowest.price_cents, lowest.currency, p.lang)}
                      </span>
                      <span className="type-vercel-mono text-box-trim tabular-nums text-muted-foreground">
                        {lowest.name}
                      </span>
                    </div>
                  )}
                  {plan.features.length > 0 && (
                    <ul className="space-y-2 text-sm text-secondary-foreground">
                      {plan.features.slice(0, 6).map((feat) => (
                        <li key={feat} className="flex items-start gap-2">
                          <I.Check
                            aria-hidden="true"
                            className="text-terminal-green mt-1 h-4 w-4 shrink-0"
                          />
                          <span>{feat}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
                <Link
                  to="/plans"
                  onPointerEnter={() => prefetchRoute('/plans')}
                  onFocus={() => prefetchRoute('/plans')}
                  className="vercel-btn-ghost text-box-trim inline-flex h-10 w-full items-center justify-center gap-2 px-4 text-sm font-normal focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span>{p.viewLabel}</span>
                  <I.ArrowUpRight className="h-4 w-4 shrink-0" />
                </Link>
              </div>
            );
          })}
        </div>
      </div>
      <FrameCrosshairs bottom />
    </section>
  );
}

function ClosingCtaSection(p: {
  title: string;
  desc?: string;
  primaryHref: ParsedHref;
  primaryState?: unknown;
  primaryLabel: string;
  PrimaryIcon: IconCmp;
}) {
  return (
    <section className="relative bg-background pt-section">
      <div className="relative border-t border-border bg-card">
        <FrameCrosshairs top bottom />
        <div className="flex flex-col items-start justify-between gap-8 px-6 py-16 sm:px-10 sm:py-20 lg:flex-row lg:items-end lg:px-12">
          <div className="max-w-3xl space-y-4">
            <h2 className="type-vercel-heading text-box-trim text-balance text-foreground">
              {p.title}
            </h2>
            {p.desc && (
              <p className="max-w-xl text-pretty text-body leading-relaxed text-secondary-foreground">
                {p.desc}
              </p>
            )}
          </div>
          <Magnetic strength={0.14} maxOffset={6}>
            <SafeActionLink
              href={p.primaryHref}
              state={p.primaryState}
              className="vercel-btn-primary text-box-trim inline-flex h-12 shrink-0 items-center justify-center gap-2 whitespace-nowrap px-6 py-3 text-sm font-normal focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-card"
            >
              <p.PrimaryIcon className="h-4 w-4 shrink-0" />
              <span>{p.primaryLabel}</span>
              <I.ArrowUpRight className="h-4 w-4 shrink-0" />
            </SafeActionLink>
          </Magnetic>
        </div>
      </div>
    </section>
  );
}

export function HomePage() {
  const { t, i18n } = useTranslation();
  const outletCtx = useOutletContext<PortalOutletCtx>();
  const hasPinned = Boolean(outletCtx?.hasPinned);
  const { data: configs } = useConfigs();
  const user = useCurrentUser();

  const allowReg = configs?.auth?.allow_register ?? true;
  const allowGuest = configs?.auth?.allow_guest_upload ?? false;
  const allowExplore = configs?.auth?.allow_public_explore !== false;
  const siteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const logoSrc =
    configs?.site?.logo && isSafeUrl(configs.site.logo) ? configs.site.logo : undefined;
  const tp = configs?.theme?.payload;
  const home = tp?.home;
  const layout = home?.layout === 'split' || home?.layout === 'hero_only' ? home.layout : 'minimal';
  const bgMedia = parseSafeBackgroundMedia(tp?.background_url);
  // Avoid duplicating the header emblem above the monumental hero title unless explicitly enabled.
  const showLogo = home?.show_logo === true;
  const heroTitle = home?.hero_title?.trim() || tp?.title?.trim() || siteName;
  const heroSubtitle =
    home?.hero_subtitle?.trim() ||
    tp?.subtitle?.trim() ||
    configs?.site?.subtitle?.trim() ||
    configs?.site?.description?.trim() ||
    t('portal.home.defaultSubtitle');

  const uploadTo = user || allowGuest ? '/upload' : '/login';
  const customPrimaryHref = parseSafeHref(home?.primary_cta_href);
  const primaryHref = customPrimaryHref ?? { kind: 'internal' as const, href: uploadTo };
  const primaryState =
    !customPrimaryHref && primaryHref.href === '/login' ? { from: '/upload' } : undefined;
  const primaryLabel = home?.primary_cta_label?.trim() || t('portal.home.goUpload');
  const PrimaryIcon: IconCmp =
    !customPrimaryHref || primaryHref.href === '/upload'
      ? I.Upload
      : primaryHref.kind === 'external'
        ? I.ArrowUpRight
        : I.ArrowRight;

  const defaultSecondary: { href: string; label: string } | null = user
    ? { href: '/photos', label: t('portal.home.myPhotos') }
    : allowExplore
      ? { href: '/explore', label: t('portal.home.browseExplore') }
      : allowReg
        ? { href: '/register', label: t('common.register') }
        : null;
  const hasCustomSecHref = Boolean(home?.secondary_cta_href?.trim());
  const customSecHref = parseSafeHref(home?.secondary_cta_href);
  const customSecLabel = home?.secondary_cta_label?.trim() || '';
  const secondary = (() => {
    const label = customSecLabel || defaultSecondary?.label || '';
    const href = hasCustomSecHref
      ? customSecHref
      : defaultSecondary
        ? { kind: 'internal' as const, href: defaultSecondary.href }
        : null;
    if (!label || !href) return null;
    return { label, href };
  })();

  const plansQ = useQuery({
    queryKey: PLANS_QUERY_KEY,
    enabled: Boolean(user) && layout !== 'hero_only',
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      A.api.get<T.PlansCatalogResponse>('/api/v2/plans', undefined, { signal }),
  });

  const fullHero = (
    <PrismDraftingHero
      bgMedia={bgMedia}
      showLogo={showLogo}
      logoSrc={logoSrc}
      heroTitle={heroTitle}
      heroSubtitle={heroSubtitle}
      scrollAria={t('portal.home.scrollIntroAria')}
      showScroll={layout === 'minimal'}
      primaryHref={primaryHref}
      primaryState={primaryState}
      primaryLabel={primaryLabel}
      PrimaryIcon={PrimaryIcon}
      secondary={secondary}
    />
  );

  const frameCls = cn(
    'mx-auto w-full max-w-[1280px] px-page-x sm:px-page-x-lg',
    hasPinned && 'mt-4',
  );

  if (layout === 'hero_only') {
    return (
      <div className="overflow-x-clip">
        <div className={frameCls}>{fullHero}</div>
      </div>
    );
  }

  const activePlans = (plansQ.data?.plans ?? []).filter((pl) => pl.is_enabled !== false);
  const showFeatures = home?.show_features !== false;
  const visibleFeatures = showFeatures
    ? (home?.features ?? []).filter((f) => f.title.trim().length > 0).slice(0, 8)
    : [];
  const featuresTitle = home?.features_title?.trim() || '';
  const featuresSubtitle = home?.features_subtitle?.trim() || '';
  const showShowcases = home?.show_showcases !== false;
  const customShowcases = (home?.showcases ?? [])
    .filter((sc) => (sc.title ?? '').trim().length > 0)
    .slice(0, 4);
  const activeShowcases =
    customShowcases.length > 0 ? customShowcases : buildDefaultHomeShowcases(t);
  const closingTitle = home?.closing_title?.trim() || t('portal.home.closingTitle');
  const closingDesc = home?.closing_desc?.trim() || '';
  const customMarkdown = home?.custom_markdown?.trim() ?? '';

  const featuresBlock = showFeatures ? (
    visibleFeatures.length > 0 ? (
      <CustomFeaturesGrid
        title={featuresTitle || t('portal.home.introTitle')}
        subtitle={featuresSubtitle || undefined}
        items={visibleFeatures}
      />
    ) : (
      <DefaultCapabilitiesGrid
        title={featuresTitle || t('portal.home.introTitle')}
        subtitle={featuresSubtitle || undefined}
        items={buildDefaultHomeCapabilities(t, allowExplore)}
      />
    )
  ) : null;

  const hero =
    layout === 'split' ? (
      <section className="hero-atmosphere relative w-full border-x border-y border-border bg-background">
        <FrameCrosshairs top bottom />
        <div className="grid w-full grid-cols-1 items-center gap-8 px-6 py-12 sm:px-8 sm:py-16 lg:grid-cols-12 lg:gap-12 lg:px-10 lg:py-20 xl:px-12">
          <div className="min-w-0 text-left lg:col-span-5">
            {showLogo && (
              <div className="stagger-item mb-6">
                <K.BrandLogo src={logoSrc} className="h-9 w-9" />
              </div>
            )}
            <h1 className="type-vercel-display stagger-item pb-3 text-balance text-foreground">
              {heroTitle}
            </h1>
            {heroSubtitle && (
              <p className="stagger-item mt-4 max-w-lg text-pretty text-body leading-relaxed text-secondary-foreground">
                {heroSubtitle}
              </p>
            )}
            <div className="stagger-item mt-8">
              <HeroActions
                primaryHref={primaryHref}
                primaryState={primaryState}
                primaryLabel={primaryLabel}
                PrimaryIcon={PrimaryIcon}
                secondary={secondary}
              />
            </div>
          </div>
          <div className="stagger-item min-w-0 lg:col-span-7">
            {bgMedia?.kind === 'video' ? (
              <div className="vercel-card overflow-hidden bg-card">
                <video
                  autoPlay
                  loop
                  muted
                  playsInline
                  tabIndex={-1}
                  src={bgMedia.url}
                  className="block aspect-[16/10] w-full object-cover"
                />
              </div>
            ) : bgMedia?.kind === 'image' ? (
              <TiltPlate className="vercel-card rounded-card bg-card">
                <img
                  src={bgMedia.url}
                  alt=""
                  width={1600}
                  height={960}
                  decoding="async"
                  fetchPriority="high"
                  className="block aspect-[16/10] w-full object-cover object-center"
                />
              </TiltPlate>
            ) : (
              <MultiDeviceSyncIllustration />
            )}
          </div>
        </div>
      </section>
    ) : (
      fullHero
    );

  return (
    <div className="overflow-x-clip">
      <div className={frameCls}>
        {hero}
        <div id="home-intro" className="scroll-mt-16 border-x border-border">
          {showShowcases && <ProductShowcaseSection items={activeShowcases} />}
          {featuresBlock && (
            <div id="home-features" className="scroll-mt-16">
              {featuresBlock}
            </div>
          )}
          {activePlans.length > 0 && (
            <LivePlansSection
              plans={activePlans}
              title={t('portal.home.plansSectionTitle')}
              viewLabel={t('portal.home.viewPlans')}
              lang={i18n.language}
            />
          )}
          {customMarkdown && (
            <section className="relative border-b border-border bg-background px-6 py-12 sm:px-10 lg:px-12">
              <SafeMarkdown content={customMarkdown} className="max-w-3xl" />
              <FrameCrosshairs bottom />
            </section>
          )}
          {(showFeatures || showShowcases) && (
            <ClosingCtaSection
              title={closingTitle}
              desc={closingDesc}
              primaryHref={primaryHref}
              primaryState={primaryState}
              primaryLabel={primaryLabel}
              PrimaryIcon={PrimaryIcon}
            />
          )}
        </div>
      </div>
    </div>
  );
}
