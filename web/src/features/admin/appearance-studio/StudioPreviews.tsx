import { useTranslation } from 'react-i18next';
import { ConstellationCanvas } from '@/components/dala/ConstellationCanvas';
import { OpticalSpecimenStage } from '@/components/dala/OpticalSpecimenStage';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';
import type { ViewportKind } from './helpers';

export function StudioSiteHeaderPreview(p: {
  siteName: string;
  logoSrc?: string;
  viewport: ViewportKind;
  navItems: ReadonlyArray<{ id: string; label: string }>;
  primaryLabel: string;
  secondaryLabel: string;
}) {
  const isMobile = p.viewport === 'mobile';
  return (
    <div
      data-preview-header="true"
      className="flex h-14 shrink-0 items-center justify-between gap-3 border-b border-stage-hairline bg-stage-bg px-4 sm:px-6"
    >
      <div className="flex min-w-0 items-center gap-3">
        {isMobile && <I.Menu className="h-4 w-4 shrink-0 text-stage-fg-subtle" />}
        <span className="flex min-w-0 items-center gap-2">
          <K.BrandLogo src={p.logoSrc} className="h-5 w-5 shrink-0" />
          <span className="truncate text-sm font-semibold tracking-tight text-stage-fg">
            {p.siteName}
          </span>
        </span>
        {!isMobile && (
          <div className="ml-2 flex items-center gap-3 text-xs font-medium text-stage-fg-subtle">
            {p.navItems.slice(0, p.viewport === 'tablet' ? 4 : 6).map((item, idx) => (
              <span key={item.id} className={cn('whitespace-nowrap', idx === 0 && 'text-stage-fg')}>
                {item.label}
              </span>
            ))}
          </div>
        )}
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {!isMobile && <span className="px-2 text-xs text-stage-fg-subtle">{p.secondaryLabel}</span>}
        <span className="dala-btn-primary inline-flex h-8 items-center rounded-full px-3 text-xs font-medium">
          {p.primaryLabel}
        </span>
      </div>
    </div>
  );
}

export function StudioDefaultHomePreview(p: {
  siteName: string;
  subtitle: string;
  previewIsDark: boolean;
  viewport: ViewportKind;
  onAddBlock: () => void;
  onOpenTemplates: () => void;
}) {
  const { t } = useTranslation();
  const isCompact = p.viewport === 'mobile';
  const previewTheme = p.previewIsDark ? 'dark' : 'light';
  const capabilities = [
    {
      id: 'upload',
      Icon: I.Upload,
      title: t('portal.home.capUploadTitle'),
    },
    {
      id: 'storage',
      Icon: I.HardDrive,
      title: t('portal.home.capStorageTitle'),
    },
    {
      id: 'manage',
      Icon: I.Images,
      title: t('portal.home.capManageTitle'),
    },
    {
      id: 'api',
      Icon: I.Terminal,
      title: t('portal.home.capApiTitle'),
    },
  ];

  return (
    <div data-preview-default="home" className="w-full">
      <div className="gap-bridge-row flex flex-wrap items-center justify-end gap-2 border-b border-stage-hairline bg-stage-elevated/70 px-4 py-2 text-xs text-stage-fg-muted">
        <K.Button size="sm" icon={I.Plus} onClick={p.onAddBlock}>
          {t('studio.addBlock')}
        </K.Button>
        <K.Button size="sm" variant="outline" icon={I.LayoutGrid} onClick={p.onOpenTemplates}>
          {t('studio.templates')}
        </K.Button>
      </div>

      {/* Hero Band mirroring public HomePage */}
      <div className="relative overflow-hidden">
        <ConstellationCanvas variant="hero" theme={previewTheme} className="opacity-70" />
        <div
          className={cn(
            'relative z-10 mx-auto max-w-[1280px] px-5 py-10 sm:px-8',
            isCompact ? 'space-y-5' : 'grid grid-cols-12 items-center gap-8 py-14',
          )}
        >
          <div className={cn('space-y-4', !isCompact && 'col-span-7')}>
            <h2
              className={cn(
                'font-semibold tracking-tight text-stage-fg',
                isCompact ? 'text-2xl' : 'text-4xl',
              )}
            >
              {p.siteName}
            </h2>
            {p.subtitle && (
              <p className="max-w-lg text-sm leading-relaxed text-stage-fg-muted">{p.subtitle}</p>
            )}
            <div className="flex flex-wrap items-center gap-3 pt-2">
              <span className="dala-btn-primary inline-flex h-10 items-center gap-2 rounded-full px-6 text-xs font-medium">
                <I.Upload className="h-4 w-4" />
                <span>{t('portal.home.goUpload')}</span>
              </span>
              <span className="dala-btn-ghost inline-flex h-10 items-center gap-1 rounded-full px-4 text-xs font-medium">
                <span>{t('portal.home.browseExplore')}</span>
                <I.ArrowUpRight className="h-4 w-4" />
              </span>
            </div>
          </div>
          <div aria-hidden="true" className={cn('hidden', !isCompact && 'col-span-5 block')} />
        </div>
      </div>

      {/* Specimen & API Delivery Band */}
      <div className="border-t border-stage-hairline px-5 py-8 sm:px-8">
        <div className="mx-auto max-w-[1280px] space-y-5">
          <h3 className="text-lg font-semibold text-stage-fg">
            {t('portal.stage.specimenHeadline')}
          </h3>
          <div
            className={cn('grid items-center gap-4', isCompact ? 'grid-cols-1' : 'grid-cols-12')}
          >
            <div
              className={cn(
                'stage-card overflow-hidden bg-stage-surface',
                !isCompact && 'col-span-7',
              )}
            >
              <OpticalSpecimenStage
                theme={previewTheme}
                ariaLabel={t('portal.stage.specimenAlt')}
              />
            </div>
            <div
              className={cn(
                'vercel-card flex flex-col gap-3 rounded-card bg-card font-mono text-xs tabular-nums',
                !isCompact && 'col-span-5',
              )}
              style={{ padding: 'var(--space-card, 1rem)' }}
            >
              <div className="flex items-center justify-between border-b border-border pb-2 text-muted-foreground">
                <span className="font-medium text-foreground">CLI · cURL · Fetch</span>
                <span className="text-terminal-green">200 OK</span>
              </div>
              <div className="space-y-2 text-secondary-foreground">
                <p className="text-foreground">$ curl -X POST /api/v1/upload</p>
                <p className="flex items-center gap-2 text-terminal-green">
                  <I.Check className="h-3 w-3 shrink-0" aria-hidden="true" />
                  <span>sha256 deduplicated</span>
                </p>
                <p className="flex items-center gap-2 text-terminal-green">
                  <I.Check className="h-3 w-3 shrink-0" aria-hidden="true" />
                  <span>4.2 MB → 180 KB (-95.7%)</span>
                </p>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* Core Capabilities Preview Band */}
      <div className="border-t border-stage-hairline px-5 py-8 sm:px-8">
        <div className="mx-auto max-w-[1280px] space-y-5">
          <h3 className="text-lg font-semibold text-stage-fg">{t('portal.home.introTitle')}</h3>
          <div className={cn('grid gap-4', isCompact ? 'grid-cols-1' : 'grid-cols-2')}>
            {capabilities.map(({ id, Icon, title }) => (
              <div
                key={id}
                className="vercel-card stagger-item space-y-2 rounded-card bg-card"
                style={{ padding: 'var(--space-card, 1rem)' }}
              >
                <span className="inline-flex h-8 w-8 items-center justify-center rounded-inset-1 bg-muted text-foreground">
                  <Icon className="h-4 w-4" />
                </span>
                <p className="text-box-trim text-sm font-medium text-foreground">{title}</p>
              </div>
            ))}
          </div>
        </div>
      </div>

      {/* Closing CTA Band */}
      <div className="border-t border-stage-hairline px-5 py-8 sm:px-8">
        <div className="mx-auto flex max-w-[1280px] flex-wrap items-center justify-between gap-4">
          <h3 className="text-lg font-semibold text-stage-fg">{t('portal.home.closingTitle')}</h3>
          <span className="dala-btn-primary inline-flex h-10 items-center gap-2 rounded-full px-6 text-xs font-medium">
            <I.Upload className="h-4 w-4" />
            <span>{t('portal.home.goUpload')}</span>
            <I.ArrowUpRight className="h-4 w-4" />
          </span>
        </div>
      </div>
    </div>
  );
}

export function StudioDefaultPricingPreview(p: {
  viewport: ViewportKind;
  onAddBlock: () => void;
  onOpenTemplates: () => void;
}) {
  const { t } = useTranslation();
  const isCompact = p.viewport === 'mobile';
  const tiers = [
    { id: 'starter', name: t('studio.previewPlanStarter'), price: '¥0', quota: '5 GB' },
    { id: 'pro', name: t('studio.previewPlanPro'), price: '¥19', quota: '100 GB', featured: true },
    { id: 'team', name: t('studio.previewPlanTeam'), price: '¥59', quota: '1 TB' },
  ];

  return (
    <div data-preview-default="pricing" className="w-full">
      <div className="gap-bridge-row flex flex-wrap items-center justify-end gap-2 border-b border-stage-hairline bg-stage-elevated/70 px-4 py-2 text-xs text-stage-fg-muted">
        <K.Button size="sm" icon={I.Plus} onClick={p.onAddBlock}>
          {t('studio.addBlock')}
        </K.Button>
        <K.Button size="sm" variant="outline" icon={I.LayoutGrid} onClick={p.onOpenTemplates}>
          {t('studio.templates')}
        </K.Button>
      </div>
      <div className="mx-auto max-w-[1280px] space-y-6 px-5 py-10 sm:px-8">
        <div className="text-center">
          <h2 className="text-2xl font-semibold text-stage-fg">{t('billing.plansTitle')}</h2>
        </div>
        <div
          className={cn(
            'grid gap-4',
            isCompact ? 'grid-cols-1' : p.viewport === 'tablet' ? 'grid-cols-2' : 'grid-cols-3',
          )}
        >
          {tiers.map((tier) => (
            <div
              key={tier.id}
              className={cn(
                'vercel-card stagger-item flex flex-col justify-between gap-4 rounded-card bg-card',
                tier.featured && 'ring-1 ring-primary',
              )}
              style={{ padding: 'var(--space-card, 1.25rem)' }}
            >
              <div className="space-y-2">
                <p className="text-box-trim text-sm font-semibold text-foreground">{tier.name}</p>
                <p className="text-2xl font-semibold text-foreground tabular-nums">
                  {tier.price}{' '}
                  <span className="text-xs font-normal text-muted-foreground">
                    {t('studio.previewPlanMonthly')}
                  </span>
                </p>
                <p className="text-xs text-muted-foreground tabular-nums">{tier.quota}</p>
              </div>
              <span
                className={cn(
                  'inline-flex h-9 w-full items-center justify-center rounded-full text-xs font-medium',
                  tier.featured ? 'dala-btn-primary' : 'dala-btn-ghost',
                )}
              >
                {t('billing.buyNow')}
              </span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

export function StudioAuthPagePreview(p: {
  siteName: string;
  subtitle: string;
  logoSrc?: string;
  authPage?: T.AuthPageAppearance;
  previewIsDark: boolean;
  viewport: ViewportKind;
}) {
  const { t } = useTranslation();
  const layout = p.authPage?.layout ?? 'split';
  const bgImg = (p.authPage?.background_images ?? []).find(isSafeUrl) ?? '';
  const bgVideo =
    p.authPage?.background_video && isSafeUrl(p.authPage.background_video)
      ? p.authPage.background_video
      : '';
  const showSplit = layout === 'split' && p.viewport === 'desktop';
  const isFullscreen = layout === 'fullscreen';
  return (
    <div
      data-preview-default="auth"
      data-preview-auth-layout={layout}
      className="relative flex min-h-[560px] flex-1 flex-col overflow-hidden bg-stage-bg text-stage-fg"
    >
      {bgVideo ? (
        <>
          <video
            autoPlay
            loop
            muted
            playsInline
            poster={bgImg || undefined}
            src={bgVideo}
            className="pointer-events-none absolute inset-0 h-full w-full object-cover opacity-40"
          />
          <div className="pointer-events-none absolute inset-0 bg-stage-bg/45" />
        </>
      ) : bgImg ? (
        <>
          <img
            src={bgImg}
            alt=""
            className={cn(
              'pointer-events-none absolute inset-0 h-full w-full object-cover',
              isFullscreen ? 'opacity-50' : 'opacity-35',
            )}
          />
          <div
            className={cn(
              'pointer-events-none absolute inset-0',
              isFullscreen ? 'bg-stage-bg/30' : 'bg-stage-bg/45',
            )}
          />
        </>
      ) : null}
      {p.authPage?.effect_layer && (
        <ConstellationCanvas
          variant="login"
          theme={p.previewIsDark ? 'dark' : 'light'}
          className="opacity-70"
        />
      )}
      <div className="relative z-10 flex h-14 shrink-0 items-center justify-between px-6">
        <span className="flex items-center gap-2">
          <K.BrandLogo src={p.logoSrc} className="h-5 w-5" />
          <span className="text-box-trim text-sm font-semibold text-stage-fg">{p.siteName}</span>
        </span>
        <span className="text-box-trim text-xs text-stage-fg-subtle">
          {t('common.backToPortal')}
        </span>
      </div>
      <div
        className={cn(
          'relative z-10 mx-auto grid w-full max-w-4xl flex-1 items-center gap-8 px-6 py-8',
          showSplit ? 'grid-cols-12' : 'grid-cols-1 justify-items-center',
        )}
      >
        {showSplit && (
          <div className="col-span-6 space-y-3">
            <h2 className="text-3xl font-semibold tracking-tight text-stage-fg">
              {t('auth.stageLoginHeadline')}
            </h2>
          </div>
        )}
        <div
          className={cn(
            'stage-card w-full max-w-sm space-y-4 bg-stage-surface',
            showSplit && 'col-span-6 ml-auto',
          )}
          style={{ padding: 'var(--space-card, 1.5rem)' }}
        >
          <p className="text-base font-semibold text-foreground">{t('auth.loginTitle')}</p>
          <div className="space-y-3">
            <div className="space-y-1">
              <span className="block text-xs text-muted-foreground">{t('auth.account')}</span>
              <div className="h-9 rounded-full border border-input-border bg-input-bg px-3 py-2 text-xs text-muted-foreground">
                you@example.com
              </div>
            </div>
            <div className="space-y-1">
              <span className="block text-xs text-muted-foreground">{t('auth.password')}</span>
              <div className="h-9 rounded-full border border-input-border bg-input-bg px-3 py-2 text-xs text-muted-foreground">
                ••••••••
              </div>
            </div>
          </div>
          <span className="dala-btn-primary flex h-9 w-full items-center justify-center rounded-full text-xs font-medium">
            {t('common.login')}
          </span>
        </div>
      </div>
    </div>
  );
}
