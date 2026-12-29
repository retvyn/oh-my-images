import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useOutletContext } from 'react-router';
import { BlockPageRenderer, readSsrSiteAppearance } from '@/components/BlockPageRenderer';
import { ConstellationCanvas } from '@/components/dala/ConstellationCanvas';
import { OpticalSpecimenStage } from '@/components/dala/OpticalSpecimenStage';
import { type ParsedHref, SafeActionLink } from '@/components/home-blocks';
import { Magnetic } from '@/components/home-optical';
import { CapabilityWidget, HeroCliTerminal } from '@/components/home-vercel-widgets';
import { PLANS_QUERY_KEY, useConfigs, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as A from '@/lib/api';
import { formatCurrency } from '@/lib/format';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

type PortalOutletCtx = { hasPinned?: boolean } | null | undefined;

const FEATHERED_SCRIM_STYLE: React.CSSProperties = {
  maskImage: 'radial-gradient(ellipse 50% 50% at 50% 50%, #000 32%, transparent 100%)',
  WebkitMaskImage: 'radial-gradient(ellipse 50% 50% at 50% 50%, #000 32%, transparent 100%)',
};

function TextScrim({ className }: { className?: string }) {
  return (
    <div
      aria-hidden="true"
      style={FEATHERED_SCRIM_STYLE}
      className={cn(
        'pointer-events-none absolute -inset-x-8 -inset-y-6 -z-10 bg-stage-bg opacity-95',
        className,
      )}
    />
  );
}

interface StagePillar {
  id: string;
  widget: 'upload' | 'storage' | 'manage' | 'api';
  title: string;
  to: string;
  cta: string;
}

function LivePlansBand(p: { plans: T.PlanItem[]; title: string; viewLabel: string; lang: string }) {
  if (!p.plans.length) return null;
  return (
    <section className="relative z-10 border-t border-stage-hairline py-20 sm:py-28">
      <div className="mx-auto max-w-[1280px] px-page-x sm:px-page-x-lg">
        <div className="mb-12 flex flex-col justify-between gap-4 sm:flex-row sm:items-end">
          <h2 className="type-dala-heading-sm max-w-2xl text-balance text-stage-fg">{p.title}</h2>
          <Link
            to="/pricing"
            onPointerEnter={() => prefetchRoute('/pricing')}
            onFocus={() => prefetchRoute('/pricing')}
            className="type-dala-nav hit-target inline-flex items-center gap-2 text-stage-accent-link transition-opacity duration-150 hover:opacity-80"
          >
            <span>{p.viewLabel}</span>
            <I.ArrowUpRight className="h-4 w-4 shrink-0" />
          </Link>
        </div>
        <div className="grid grid-cols-1 gap-6 md:grid-cols-2 lg:grid-cols-3">
          {p.plans.slice(0, 3).map((plan) => {
            const sortedPrices = [...plan.prices].sort((a, b) => a.price_cents - b.price_cents);
            const lowest = sortedPrices[0];
            return (
              <div
                key={plan.id}
                className="stage-card stagger-item flex min-w-0 flex-col justify-between gap-6 bg-stage-surface/95 p-6 sm:p-8"
              >
                <div className="space-y-4">
                  <div className="space-y-2">
                    <h3 className="type-dala-heading-2xs text-stage-fg">{plan.name}</h3>
                    {plan.intro && (
                      <p className="text-sm leading-relaxed text-stage-fg-subtle">{plan.intro}</p>
                    )}
                  </div>
                  {lowest && (
                    <div className="flex items-baseline gap-2 border-y border-stage-hairline py-4">
                      <span className="type-dala-subheading text-stage-fg tabular-nums">
                        {formatCurrency(lowest.price_cents, lowest.currency, p.lang)}
                      </span>
                      <span className="type-dala-nav text-stage-fg-subtle tabular-nums">
                        {lowest.name}
                      </span>
                    </div>
                  )}
                  {plan.features.length > 0 && (
                    <ul className="space-y-2 text-sm text-stage-fg-muted">
                      {plan.features.slice(0, 6).map((feat) => (
                        <li key={feat} className="flex items-start gap-2">
                          <I.Check
                            aria-hidden="true"
                            className="mt-1 h-4 w-4 shrink-0 text-deep-verdant"
                          />
                          <span>{feat}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
                <Link
                  to="/pricing"
                  onPointerEnter={() => prefetchRoute('/pricing')}
                  onFocus={() => prefetchRoute('/pricing')}
                  className="dala-btn-ghost hit-target h-11 w-full rounded-full"
                >
                  <span>{p.viewLabel}</span>
                  <I.ArrowUpRight className="h-4 w-4 shrink-0" />
                </Link>
              </div>
            );
          })}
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
  const resolvedTheme = useUiStore((s) => s.resolvedTheme);
  const stageRef = React.useRef<HTMLDivElement | null>(null);

  const publishedBlocks = React.useMemo(() => {
    const fromCfg = configs?.appearance?.published_home_blocks;
    if (Array.isArray(fromCfg)) return fromCfg;
    const fromSsr = readSsrSiteAppearance().published_home_blocks;
    return Array.isArray(fromSsr) ? fromSsr : [];
  }, [configs?.appearance?.published_home_blocks]);

  const allowReg = configs?.auth?.allow_register ?? true;
  const allowGuest = configs?.auth?.allow_guest_upload ?? false;
  const allowExplore = configs?.auth?.allow_public_explore !== false;
  const siteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const heroSubtitle =
    configs?.site?.subtitle?.trim() ||
    configs?.site?.description?.trim() ||
    t('portal.home.defaultSubtitle');

  const primaryHref: ParsedHref = {
    kind: 'internal',
    href: user || allowGuest ? '/upload' : '/login',
  };
  const primaryState = !user && primaryHref.href === '/login' ? { from: '/upload' } : undefined;
  const primaryLabel = t('portal.home.goUpload');

  const secondary: { href: ParsedHref; label: string } | null = user
    ? { href: { kind: 'internal', href: '/photos' }, label: t('portal.home.myPhotos') }
    : allowExplore
      ? { href: { kind: 'internal', href: '/explore' }, label: t('portal.home.browseExplore') }
      : allowReg
        ? { href: { kind: 'internal', href: '/register' }, label: t('common.register') }
        : null;

  const plansQ = useQuery({
    queryKey: PLANS_QUERY_KEY,
    enabled: Boolean(user) && publishedBlocks.length === 0,
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      A.api.get<T.PlansCatalogResponse>('/api/v1/plans', undefined, { signal }),
  });

  if (publishedBlocks.length > 0) {
    return (
      <BlockPageRenderer
        blocks={publishedBlocks}
        schemes={configs?.appearance?.modular_config?.color_schemes}
      />
    );
  }

  const activePlans = (plansQ.data?.plans ?? []).filter((pl) => pl.is_enabled !== false);
  const pillars: StagePillar[] = [
    {
      id: 'upload',
      widget: 'upload',
      title: t('portal.home.capUploadTitle'),
      to: '/upload',
      cta: t('portal.home.goUpload'),
    },
    {
      id: 'storage',
      widget: 'storage',
      title: t('portal.home.capStorageTitle'),
      to: '/photos',
      cta: t('portal.home.myPhotos'),
    },
    {
      id: 'manage',
      widget: 'manage',
      title: t('portal.home.capManageTitle'),
      to: allowExplore ? '/explore' : '/albums',
      cta: allowExplore ? t('portal.home.browseExplore') : t('portal.nav.albums'),
    },
    {
      id: 'api',
      widget: 'api',
      title: t('portal.home.capApiTitle'),
      to: '/settings/tokens',
      cta: t('portal.nav.tokens'),
    },
  ];

  return (
    <div
      ref={stageRef}
      data-home-stage="dala"
      className="relative overflow-x-clip bg-stage-bg text-stage-fg"
    >
      {/* Persistent full-page sticky constellation field that follows and morphs smoothly on scroll */}
      <div aria-hidden="true" className="pointer-events-none absolute inset-0 z-0">
        <div
          className="sticky top-0 h-dvh w-full overflow-hidden"
          style={{ contain: 'layout paint' }}
        >
          <ConstellationCanvas
            variant="hero"
            containerRef={stageRef}
            scrollTrackRef={stageRef}
            className="absolute inset-0"
          />
          <div className="absolute inset-0 bg-gradient-to-b from-stage-bg/35 via-transparent to-stage-bg/50" />
        </div>
      </div>

      {/* 1. Asymmetric Split Hero with Live Triangular Constellation */}
      <section
        className={cn(
          'relative z-10 flex min-h-[min(840px,calc(100dvh-4rem))] w-full flex-col justify-between overflow-hidden',
          hasPinned && 'pt-4',
        )}
      >
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 bg-gradient-to-r from-stage-bg/85 via-stage-bg/30 to-transparent"
        />
        <div className="relative z-10 mx-auto grid w-full max-w-[1280px] flex-1 grid-cols-1 items-center gap-12 px-page-x py-16 sm:px-page-x-lg sm:py-24 lg:grid-cols-12">
          <div className="relative min-w-0 space-y-6 lg:col-span-7">
            <TextScrim className="lg:hidden" />
            <h1 className="type-dala-display text-balance text-stage-fg">{siteName}</h1>
            {heroSubtitle && (
              <p className="type-dala-lead max-w-xl text-pretty text-stage-fg-muted">
                {heroSubtitle}
              </p>
            )}
            <div className="gap-bridge-row flex flex-wrap items-center gap-6 pt-4">
              <Magnetic strength={0.14} maxOffset={6}>
                <SafeActionLink
                  href={primaryHref}
                  state={primaryState}
                  className="dala-btn-primary hit-target h-12 rounded-full px-8"
                >
                  <I.Upload className="h-4 w-4 shrink-0" />
                  <span>{primaryLabel}</span>
                </SafeActionLink>
              </Magnetic>
              {secondary && (
                <SafeActionLink
                  href={secondary.href}
                  className="type-dala-nav hit-target group inline-flex h-12 items-center gap-2 text-stage-fg transition-colors duration-150 hover:text-stage-accent-link"
                >
                  <span>{secondary.label}</span>
                  <I.ArrowUpRight className="h-4 w-4 shrink-0 transition-transform duration-200 ease-snappy group-hover:translate-x-1 group-hover:-translate-y-1" />
                </SafeActionLink>
              )}
            </div>
          </div>
          {/* Open negative space letting the interactive triangular constellation breathe */}
          <div aria-hidden="true" className="hidden min-h-72 lg:col-span-5 lg:block" />
        </div>

        <div className="relative z-10 flex items-center justify-center pb-6">
          <a
            href="#home-intro"
            aria-label={t('portal.home.scrollIntroAria')}
            className="hit-target inline-flex h-10 w-10 items-center justify-center rounded-full text-stage-fg-subtle transition-colors duration-150 hover:text-stage-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-electric-iris"
          >
            <span className="sr-only">{t('portal.home.scrollIntroAria')}</span>
            <span
              aria-hidden="true"
              className="relative block h-6 w-px overflow-hidden bg-stage-hairline"
            >
              <span className="animate-omi-scroll-line absolute inset-x-0 top-0 h-1/2 bg-stage-fg" />
            </span>
          </a>
        </div>
      </section>

      {/* 2. Optical Specimen & Programmable Delivery Pipeline */}
      <section
        id="home-intro"
        className="relative z-10 scroll-mt-16 border-t border-stage-hairline py-20 sm:py-28"
      >
        <div className="mx-auto max-w-[1280px] space-y-12 px-page-x sm:px-page-x-lg">
          <div className="relative max-w-3xl">
            <TextScrim />
            <h2 className="type-dala-heading-lg text-balance text-stage-fg">
              {t('portal.stage.specimenHeadline')}
            </h2>
          </div>

          <div className="grid grid-cols-1 items-center gap-8 lg:grid-cols-12">
            <div className="stage-card overflow-hidden bg-stage-surface/95 lg:col-span-7">
              <OpticalSpecimenStage
                theme={resolvedTheme}
                ariaLabel={t('portal.stage.specimenAlt')}
              />
            </div>
            <div className="stage-card min-w-0 overflow-hidden bg-stage-surface/95 lg:col-span-5 [&>*]:rounded-none [&>*]:border-0 [&>*]:shadow-none">
              <HeroCliTerminal inStage />
            </div>
          </div>
        </div>
      </section>

      {/* 3. Alternating Zigzag Editorial Capability Architecture */}
      <section
        id="home-features"
        className="relative z-10 scroll-mt-16 border-t border-stage-hairline py-20 sm:py-28"
      >
        <div className="mx-auto max-w-[1280px] px-page-x sm:px-page-x-lg">
          <div className="relative mb-16 max-w-3xl">
            <TextScrim />
            <h2 className="type-dala-heading-lg text-balance text-stage-fg">
              {t('portal.home.introTitle')}
            </h2>
          </div>

          <div className="space-y-16 sm:space-y-20">
            {pillars.map((pillar, idx) => {
              const visualFirst = idx % 2 === 1;
              return (
                <div
                  key={pillar.id}
                  data-zigzag-row={visualFirst ? 'visual-left' : 'text-left'}
                  className="stagger-item grid grid-cols-1 items-center gap-8 lg:grid-cols-12 lg:gap-12"
                >
                  <div
                    className={cn(
                      'relative space-y-6 py-2 lg:col-span-6',
                      visualFirst ? 'lg:order-2' : 'lg:order-1',
                    )}
                  >
                    <TextScrim />
                    <h3 className="type-dala-subheading text-balance text-stage-fg">
                      {pillar.title}
                    </h3>
                    <div>
                      <Link
                        to={pillar.to}
                        onPointerEnter={() => prefetchRoute(pillar.to)}
                        onFocus={() => prefetchRoute(pillar.to)}
                        className="type-dala-nav hit-target group inline-flex items-center gap-2 text-stage-accent-link transition-opacity duration-150 hover:opacity-80"
                      >
                        <span>{pillar.cta}</span>
                        <I.ArrowUpRight className="h-4 w-4 shrink-0 transition-transform duration-200 ease-snappy group-hover:translate-x-1 group-hover:-translate-y-1" />
                      </Link>
                    </div>
                  </div>
                  <div
                    className={cn(
                      'stage-card min-w-0 overflow-hidden bg-stage-surface lg:col-span-6 [&>*]:rounded-none [&>*]:border-0',
                      visualFirst ? 'lg:order-1' : 'lg:order-2',
                    )}
                  >
                    <CapabilityWidget kind={pillar.widget} />
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </section>

      {/* 4. Live Plans Band (when available) */}
      {activePlans.length > 0 && (
        <LivePlansBand
          plans={activePlans}
          title={t('portal.home.plansSectionTitle')}
          viewLabel={t('portal.home.viewPlans')}
          lang={i18n.language}
        />
      )}

      {/* 5. Sculptural Closing Statement */}
      <section className="relative z-10 overflow-hidden border-t border-stage-hairline py-24 sm:py-32">
        <div className="relative z-10 mx-auto flex max-w-[1280px] flex-col items-start justify-between gap-10 px-page-x sm:px-page-x-lg lg:flex-row lg:items-end">
          <div className="max-w-3xl space-y-4">
            <h2 className="type-dala-heading-lg text-balance text-stage-fg">
              {t('portal.home.closingTitle')}
            </h2>
          </div>
          <Magnetic strength={0.14} maxOffset={6}>
            <SafeActionLink
              href={primaryHref}
              state={primaryState}
              className="dala-btn-primary hit-target h-12 shrink-0 rounded-full px-8"
            >
              <I.Upload className="h-4 w-4 shrink-0" />
              <span>{primaryLabel}</span>
              <I.ArrowUpRight className="h-4 w-4 shrink-0" />
            </SafeActionLink>
          </Magnetic>
        </div>
      </section>
    </div>
  );
}
