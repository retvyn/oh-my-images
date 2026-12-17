import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useSearchParams } from 'react-router';
import { FormGrid } from '@/components/forms';
import {
  buildDefaultHomeCapabilities,
  buildDefaultHomeShowcases,
  HomePreviewCanvas,
  parseSafeHref,
} from '@/components/home-blocks';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import {
  CONFIGS_QUERY_KEY,
  useApiMutation,
  useConfigs,
  useOptimisticMutation,
} from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { idempOpt, useAdminT } from '@/features/admin/admin-helpers';
import { Repeater, str, sub } from '@/features/admin/crud';
import { api } from '@/lib/api';
import * as T from '@/lib/types';
import { cn, toggleArrayItem } from '@/lib/utils';

type CssVar = { key: string; value: string };
type HomeLayoutMode = 'minimal' | 'split' | 'hero_only';
type HomeFeatureDraft = { title: string; desc: string; link: string; icon: string };
type HomeShowcaseDraft = { title: string; desc: string; pointsText: string; image_url: string };
type HomeDraft = {
  layout: HomeLayoutMode;
  hero_title: string;
  hero_subtitle: string;
  show_logo: boolean;
  primary_cta_label: string;
  primary_cta_href: string;
  secondary_cta_label: string;
  secondary_cta_href: string;
  show_features: boolean;
  features_title: string;
  features_subtitle: string;
  features: HomeFeatureDraft[];
  show_showcases: boolean;
  showcases: HomeShowcaseDraft[];
  closing_title: string;
  closing_desc: string;
  custom_markdown: string;
};
const PRESET_VARS: CssVar[] = [
  { key: '--omi-primary', value: '#171717' },
  { key: '--omi-primary-foreground', value: '#ffffff' },
  { key: '--omi-primary-dark', value: '#ededed' },
  { key: '--omi-primary-foreground-dark', value: '#0a0a0a' },
  { key: '--omi-radius', value: '0.375rem' },
];
const DARK_PRIMARY_DEFAULTS: readonly CssVar[] = [
  { key: '--omi-primary-dark', value: '#ededed' },
  { key: '--omi-primary-foreground-dark', value: '#0a0a0a' },
];
const PRIMARY_SWATCHES: ReadonlyArray<{
  light: string;
  lightFg: string;
  dark: string;
  darkFg: string;
}> = [
  { light: '#171717', lightFg: '#ffffff', dark: '#ededed', darkFg: '#0a0a0a' },
  { light: '#4d4d4d', lightFg: '#ffffff', dark: '#c9c9c9', darkFg: '#0a0a0a' },
  { light: '#666666', lightFg: '#ffffff', dark: '#a8a8a8', darkFg: '#0a0a0a' },
  { light: '#297a3a', lightFg: '#ffffff', dark: '#46a758', darkFg: '#0a0a0a' },
];
const LOGIN_METHODS: ReadonlyArray<readonly [string, string]> = [
  ['password', 'Password'],
  ['oauth', 'OAuth'],
  ['email_code', 'EmailCode'],
  ['sms_code', 'SmsCode'],
];
type CssVarStyle = React.CSSProperties & Partial<Record<`--${string}`, string>>;
const isCssVarName = (k: string): k is `--${string}` => k.startsWith('--');
const BAD_CSS =
  /(url\s*\(\s*['"]?\s*javascript:|@import|expression\s*\(|<script|data:\s*text\/html|[;{}])/i;
const safeVar = (r: CssVar) =>
  (!r.key.trim() && !r.value.trim()) ||
  (/^--omi-[a-z0-9-]+$/i.test(r.key.trim()) && !BAD_CSS.test(r.value.trim()));
const isColor = (v?: string) =>
  /^(#[0-9a-f]{3,8}|rgb\(|rgba\(|hsl\(|oklch\()/i.test(v?.trim() ?? '');
const swatch = (v: string, cls = 'h-3 w-3 rounded-inset-1') =>
  isColor(v) && (
    <span className={cn('shrink-0 border border-border', cls)} style={{ backgroundColor: v }} />
  );
function toHex6(raw: string): string | null {
  const h = raw.trim().replace(/^#/, '');
  if (/^[0-9a-f]{6}$/i.test(h)) return `#${h.toLowerCase()}`;
  if (/^[0-9a-f]{3}$/i.test(h))
    return `#${h
      .split('')
      .map((c) => c + c)
      .join('')
      .toLowerCase()}`;
  return null;
}
function hexLuminance(raw: string): number | null {
  const h = raw.trim().replace(/^#/, '');
  if (!/^[0-9a-f]{3}([0-9a-f]{3})?$/i.test(h)) return null;
  const full = h.length === 3 ? h.replace(/./g, (c) => c + c) : h;
  const lin = (hex: string) => {
    const s = Number.parseInt(hex, 16) / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return (
    0.2126 * lin(full.slice(0, 2)) + 0.7152 * lin(full.slice(2, 4)) + 0.0722 * lin(full.slice(4, 6))
  );
}
const DARK_BG_LUM = hexLuminance('#0a0a0a') ?? 0;
function darkModeContrast(raw: string): number | null {
  const l = hexLuminance(raw);
  if (l === null) return null;
  return (Math.max(l, DARK_BG_LUM) + 0.05) / (Math.min(l, DARK_BG_LUM) + 0.05);
}
const isValidOptionalHref = (raw: string) => !raw.trim() || Boolean(parseSafeHref(raw));
const normalizeHomeLayout = (v?: string): HomeLayoutMode =>
  v === 'split' || v === 'hero_only' ? v : 'minimal';
const buildDefaultFeatureDrafts = (t: (k: string) => string): HomeFeatureDraft[] =>
  buildDefaultHomeCapabilities(t).map((it) => ({
    title: it.title,
    desc: it.desc,
    link: it.href ?? '',
    icon: it.icon,
  }));
const buildDefaultShowcaseDrafts = (t: (k: string) => string): HomeShowcaseDraft[] =>
  buildDefaultHomeShowcases(t).map((sc) => ({
    title: sc.title,
    desc: sc.desc,
    pointsText: sc.points.join('\n'),
    image_url: sc.image_url,
  }));
const homeToDraft = (h?: T.HomeConfig, t?: (k: string) => string): HomeDraft => {
  const savedFeatures = (h?.features ?? []).slice(0, 8).map((it) => ({
    title: it.title ?? '',
    desc: it.desc ?? '',
    link: it.link ?? '',
    icon: it.icon || 'layers',
  }));
  const savedShowcases = (h?.showcases ?? []).slice(0, 4).map((sc) => ({
    title: sc.title ?? '',
    desc: sc.desc ?? '',
    pointsText: (sc.points ?? []).join('\n'),
    image_url: sc.image_url ?? '',
  }));
  return {
    layout: normalizeHomeLayout(h?.layout),
    hero_title: h?.hero_title ?? '',
    hero_subtitle: h?.hero_subtitle ?? '',
    show_logo: h?.show_logo !== false,
    primary_cta_label: h?.primary_cta_label ?? '',
    primary_cta_href: h?.primary_cta_href ?? '',
    secondary_cta_label: h?.secondary_cta_label ?? '',
    secondary_cta_href: h?.secondary_cta_href ?? '',
    show_features: h?.show_features !== false,
    features_title: h?.features_title ?? '',
    features_subtitle: h?.features_subtitle ?? '',
    features: savedFeatures.length > 0 ? savedFeatures : t ? buildDefaultFeatureDrafts(t) : [],
    show_showcases: h?.show_showcases !== false,
    showcases: savedShowcases.length > 0 ? savedShowcases : t ? buildDefaultShowcaseDrafts(t) : [],
    closing_title: h?.closing_title ?? '',
    closing_desc: h?.closing_desc ?? '',
    custom_markdown: h?.custom_markdown ?? '',
  };
};

const HOME_ICON_LABEL_KEYS: Record<T.HomeFeatureIcon, string> = {
  upload: 'homeIconUpload',
  images: 'homeIconImages',
  folder: 'homeIconFolder',
  share: 'homeIconShare',
  key: 'homeIconKey',
  'hard-drive': 'homeIconHardDrive',
  shield: 'homeIconShield',
  sparkles: 'homeIconSparkles',
  zap: 'homeIconZap',
  compass: 'homeIconCompass',
  globe: 'homeIconGlobe',
  layers: 'homeIconLayers',
};

type ThemesData = { items: T.ThemeItem[]; allowImport: boolean };

export function ThemesPage() {
  const { t, tx } = useAdminT('admin.themesAdmin');
  const { data: configs } = useConfigs();
  const [searchParams, setSearchParams] = useSearchParams();
  const m = useApiMutation(['admin', 'themes'], CONFIGS_QUERY_KEY);
  const activateMut = useOptimisticMutation<ThemesData, string>({
    queryKey: ['admin', 'themes'],
    invalidateKeys: [CONFIGS_QUERY_KEY],
    idempotencyKey: true,
    successMessage: tx('activatedSuccess'),
    mutationFn: (id, { idempotencyKey }) =>
      api.post(`/api/v2/admin/themes/${id}/activate`, undefined, idempOpt(idempotencyKey)),
    update: (prev, id) => ({
      ...prev,
      items: prev.items.map((th) => ({ ...th, is_active: th.id === id })),
    }),
  });
  const delMut = useOptimisticMutation<ThemesData, string>({
    queryKey: ['admin', 'themes'],
    invalidateKeys: [CONFIGS_QUERY_KEY],
    idempotencyKey: true,
    successMessage: t('common.deletedSuccess'),
    mutationFn: (id, { idempotencyKey }) =>
      api.delete(`/api/v2/admin/themes/${id}`, undefined, idempOpt(idempotencyKey)),
    update: (prev, id) => ({
      ...prev,
      items: prev.items.filter((th) => th.id !== id),
    }),
  });
  const mod = useEntityModal<
    T.ThemeItem,
    { name: string; title: string; subtitle: string; background_url: string }
  >((th) => ({
    name: th?.name ?? '',
    title: th?.payload?.title ?? '',
    subtitle: th?.payload?.subtitle ?? '',
    background_url: th?.payload?.background_url ?? '',
  }));
  const [modalTab, setModalTab] = React.useState<'style' | 'home'>('style');
  const [homeDraft, setHomeDraft] = React.useState<HomeDraft>(() => homeToDraft(undefined, t));
  const [vars, setVars] = React.useState<CssVar[]>([]);
  const [methods, setMethods] = React.useState<string[]>([]);
  const [zip, setZip] = React.useState<File | null | undefined>();
  const themesQ = useQuery({
    queryKey: ['admin', 'themes'],
    queryFn: async ({ signal }) => {
      const r = await api.getEnvelope<T.ThemeItem[], { allow_import?: boolean }>(
        '/api/v2/admin/themes',
        undefined,
        { signal },
      );
      return {
        items: Array.isArray(r.data) ? r.data : [],
        allowImport: Boolean(r.meta?.allow_import),
      };
    },
  });
  const [themes, allowImport] = [themesQ.data?.items ?? [], themesQ.data?.allowImport ?? false];
  const siteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const badVar = vars.some((r) => !safeVar(r));
  const findVar = (k: string) => vars.find((r) => r.key.trim() === k)?.value.trim() ?? '';
  const darkPrimaryVal = findVar('--omi-primary-dark');
  const lightPrimaryVal = findVar('--omi-primary');
  const effectiveDarkPrimary = darkPrimaryVal || lightPrimaryVal;
  const darkContrast = effectiveDarkPrimary ? darkModeContrast(effectiveDarkPrimary) : null;
  const lowDarkContrast = darkContrast !== null && darkContrast < 4.5;
  const badPrimaryHref = !isValidOptionalHref(homeDraft.primary_cta_href);
  const badSecondaryHref = !isValidOptionalHref(homeDraft.secondary_cta_href);
  const badFeatureHref = homeDraft.features.some((f) => !isValidOptionalHref(f.link));
  const badShowcaseImg = homeDraft.showcases.some((sc) => !isValidOptionalHref(sc.image_url));
  const badHomeHref = badPrimaryHref || badSecondaryHref || badFeatureHref || badShowcaseImg;
  const patchHome = (u: Partial<HomeDraft>) => setHomeDraft((prev) => ({ ...prev, ...u }));
  const addDarkPrimaryPair = () =>
    setVars((prev) => {
      const next = [...prev];
      for (const def of DARK_PRIMARY_DEFAULTS) {
        if (!next.some((x) => x.key.trim() === def.key)) next.push(def);
      }
      return next;
    });
  const applySwatch = (sw: (typeof PRIMARY_SWATCHES)[number]) =>
    setVars((prev) => {
      const pairs: ReadonlyArray<CssVar> = [
        { key: '--omi-primary', value: sw.light },
        { key: '--omi-primary-foreground', value: sw.lightFg },
        { key: '--omi-primary-dark', value: sw.dark },
        { key: '--omi-primary-foreground-dark', value: sw.darkFg },
      ];
      const next = [...prev];
      for (const pair of pairs) {
        const idx = next.findIndex((x) => x.key.trim() === pair.key);
        if (idx >= 0) next[idx] = pair;
        else next.push(pair);
      }
      return next;
    });

  const openModal = (th: T.ThemeItem | null, tab: 'style' | 'home' = 'style') => {
    mod.openFor(th);
    setModalTab(tab);
    setHomeDraft(homeToDraft(th?.payload?.home, t));
    setVars(
      (th ? Object.entries(th.payload?.css_vars ?? {}) : []).map(([key = '', value = '']) => ({
        key,
        value,
      })),
    );
    setMethods(
      th?.payload?.login_methods?.length ? th.payload.login_methods : ['password', 'oauth'],
    );
  };
  const onOpenActiveDesign = React.useEffectEvent((target: T.ThemeItem) =>
    openModal(target, 'home'),
  );

  const designParam = searchParams.get('design');
  React.useEffect(() => {
    if (designParam !== 'active' || !themes.length) return;
    const target = themes.find((th) => th.is_active) ?? themes[0];
    if (!target) return;
    onOpenActiveDesign(target);
    setSearchParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        next.delete('design');
        return next;
      },
      { replace: true },
    );
  }, [designParam, themes, setSearchParams]);

  const layoutLabelMap: Record<HomeLayoutMode, string> = {
    minimal: tx('homeLayoutMinimal'),
    split: tx('homeLayoutSplit'),
    hero_only: tx('homeLayoutHeroOnly'),
  };
  const iconOptions: K.OptInput[] = T.HOME_FEATURE_ICONS.map((ic) => [
    ic,
    tx(HOME_ICON_LABEL_KEYS[ic]),
  ]);

  const save = () => {
    const d = mod.draft.v;
    const name = str(d.name);
    if (!name || badVar || badHomeHref) return;
    const cleanedFeatures: T.HomeFeatureItem[] = homeDraft.features
      .slice(0, 8)
      .map((it) => ({
        title: str(it.title),
        ...(str(it.desc) ? { desc: str(it.desc) } : {}),
        ...(str(it.link) ? { link: str(it.link) } : {}),
        ...(str(it.icon) ? { icon: str(it.icon) } : {}),
      }))
      .filter((it) => it.title.length > 0);
    const cleanedShowcases: T.HomeShowcaseItem[] = homeDraft.showcases
      .slice(0, 4)
      .map((sc) => {
        const pts = sc.pointsText
          .split(/\r?\n/)
          .map((x) => x.trim())
          .filter(Boolean)
          .slice(0, 5);
        return {
          title: str(sc.title),
          ...(str(sc.desc) ? { desc: str(sc.desc) } : {}),
          ...(pts.length > 0 ? { points: pts } : {}),
          ...(str(sc.image_url) ? { image_url: str(sc.image_url) } : {}),
        };
      })
      .filter((sc) => sc.title.length > 0);
    const home: T.HomeConfig = {
      layout: homeDraft.layout,
      ...(str(homeDraft.hero_title) ? { hero_title: str(homeDraft.hero_title) } : {}),
      ...(str(homeDraft.hero_subtitle) ? { hero_subtitle: str(homeDraft.hero_subtitle) } : {}),
      ...(str(homeDraft.primary_cta_label)
        ? { primary_cta_label: str(homeDraft.primary_cta_label) }
        : {}),
      ...(str(homeDraft.primary_cta_href)
        ? { primary_cta_href: str(homeDraft.primary_cta_href) }
        : {}),
      ...(str(homeDraft.secondary_cta_label)
        ? { secondary_cta_label: str(homeDraft.secondary_cta_label) }
        : {}),
      ...(str(homeDraft.secondary_cta_href)
        ? { secondary_cta_href: str(homeDraft.secondary_cta_href) }
        : {}),
      show_logo: homeDraft.show_logo,
      show_features: homeDraft.show_features,
      ...(str(homeDraft.features_title) ? { features_title: str(homeDraft.features_title) } : {}),
      ...(str(homeDraft.features_subtitle)
        ? { features_subtitle: str(homeDraft.features_subtitle) }
        : {}),
      ...(cleanedFeatures.length > 0 ? { features: cleanedFeatures } : {}),
      show_showcases: homeDraft.show_showcases,
      ...(cleanedShowcases.length > 0 ? { showcases: cleanedShowcases } : {}),
      ...(str(homeDraft.closing_title) ? { closing_title: str(homeDraft.closing_title) } : {}),
      ...(str(homeDraft.closing_desc) ? { closing_desc: str(homeDraft.closing_desc) } : {}),
      ...(homeDraft.custom_markdown.trim()
        ? { custom_markdown: homeDraft.custom_markdown.trim() }
        : {}),
    };
    const editing = mod.editing;
    const payload: T.ThemePayload = {
      title: str(d.title) || undefined,
      subtitle: str(d.subtitle) || undefined,
      background_url: str(d.background_url) || undefined,
      css_vars: Object.fromEntries(
        vars
          .filter((r) => r.key.trim() && r.value.trim())
          .map((r) => [r.key.trim(), r.value.trim()]),
      ),
      login_methods: methods,
      ...(editing?.payload?.assets?.length ? { assets: editing.payload.assets } : {}),
      home,
    };
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(
              `/api/v2/admin/themes/${editing.id}`,
              { name, payload },
              idempOpt(idempotencyKey),
            )
          : api.post('/api/v2/admin/themes', { name, payload }, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  const cardBusy = m.isPending || activateMut.isPending || delMut.isPending;
  const previewFeatures = homeDraft.show_features
    ? homeDraft.features.filter((f) => str(f.title)).slice(0, 8)
    : [];
  const previewShowcases = homeDraft.show_showcases
    ? homeDraft.showcases.filter((sc) => str(sc.title)).slice(0, 4)
    : [];
  const previewStyle: CssVarStyle = {};
  for (const r of vars) {
    const k = r.key.trim();
    const v = r.value.trim();
    if (safeVar(r) && isCssVarName(k) && v) previewStyle[k] = v;
  }

  return (
    <PageHeader
      title={tx('title')}
      actions={
        <div className="gap-bridge-row flex flex-wrap items-center gap-2">
          <K.Button
            variant="outline"
            size="sm"
            icon={I.LayoutGrid}
            disabled={!themes.length}
            onClick={() => {
              const active = themes.find((th) => th.is_active) ?? themes[0];
              if (active) openModal(active, 'home');
            }}
          >
            {tx('editActiveHome')}
          </K.Button>
          <K.Button variant="outline" size="sm" icon={I.Upload} onClick={() => setZip(null)}>
            {tx('importZip')}
          </K.Button>
          <K.Button size="sm" icon={I.Plus} onClick={() => openModal(null, 'style')}>
            {tx('createTheme')}
          </K.Button>
        </div>
      }
    >
      <K.AsyncBlock
        q={themesQ}
        empty={!themes.length}
        sk={[3, 'h-56 rounded-card', 'grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3']}
        emptyIcon={I.Palette}
        emptyTitle={tx('noThemes')}
      >
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
          {themes.map((th) => {
            const cv = th.payload?.css_vars ?? {};
            const builtin = th.is_builtin || th.name.toLowerCase() === 'default';
            const prot = th.is_active || builtin;
            const sw = cv['--omi-primary'];
            const swStyle = isColor(sw)
              ? {
                  backgroundColor: sw,
                  color: cv['--omi-primary-foreground'] ?? 'var(--primary-foreground)',
                }
              : undefined;
            const homeLayout = th.payload?.home?.layout
              ? normalizeHomeLayout(th.payload.home.layout)
              : null;
            return (
              <K.Box
                key={th.id}
                className={cn(
                  'vercel-card stagger-item',
                  th.is_active && 'ring-1 ring-border-strong',
                )}
                bodyCls="space-y-3 text-xs"
                title={
                  <div className="flex min-w-0 items-center gap-2">
                    <span
                      aria-hidden="true"
                      className="flex h-6 w-6 shrink-0 items-center justify-center rounded-inset-1 border border-border bg-muted"
                      style={swStyle}
                    >
                      {!swStyle && <I.Palette className="h-3 w-3 text-muted-foreground" />}
                    </span>
                    <div className="min-w-0 truncate text-sm">
                      {sub(
                        <span className="inline-flex items-baseline gap-2">
                          <span className="truncate">{th.name}</span>
                          {th.version && (
                            <span className="text-xs font-normal tabular-nums text-muted-foreground">
                              {th.version.startsWith('v') ? th.version : `v${th.version}`}
                            </span>
                          )}
                        </span>,
                        th.payload?.title,
                      )}
                    </div>
                  </div>
                }
                right={
                  <div className="flex shrink-0 items-center gap-1">
                    {th.is_active && (
                      <K.Badge variant="success" icon={I.CheckCircle2} className="text-box-trim">
                        {tx('activeBadge')}
                      </K.Badge>
                    )}
                    {builtin && !th.is_active && (
                      <span className="text-xs text-muted-foreground">{tx('builtinBadge')}</span>
                    )}
                  </div>
                }
                footer={
                  <>
                    <K.Button
                      size="sm"
                      variant={th.is_active ? 'secondary' : 'outline'}
                      disabled={th.is_active || cardBusy}
                      className="hit-target px-2 text-xs text-box-trim"
                      onClick={() => activateMut.mutate(th.id)}
                    >
                      {tx(th.is_active ? 'activeBadge' : 'activate')}
                    </K.Button>
                    <div className="gap-bridge-row flex items-center gap-1">
                      <K.Button
                        variant="outline"
                        size="sm"
                        icon={I.LayoutGrid}
                        className="hit-target px-2 text-xs text-box-trim"
                        onClick={() => openModal(th, 'home')}
                      >
                        {tx('designHome')}
                      </K.Button>
                      <K.Button
                        variant="ghost"
                        size="icon-sm"
                        icon={I.Pencil}
                        label={t('common.edit')}
                        className="hit-target"
                        onClick={() => openModal(th, 'style')}
                      />
                      <K.Button
                        variant="ghost"
                        size="icon-sm"
                        icon={I.Trash2}
                        label={t('common.delete')}
                        disabled={prot || cardBusy}
                        className="hit-target text-destructive"
                        onClick={() => {
                          if (prot) {
                            K.toast({ variant: 'destructive', title: tx('cannotDeleteActive') });
                          } else if (window.confirm(tx('deleteConfirm', { name: th.name }))) {
                            delMut.mutate(th.id);
                          }
                        }}
                      />
                    </div>
                  </>
                }
              >
                {th.payload?.subtitle && (
                  <p className="line-clamp-2 text-muted-foreground">{th.payload.subtitle}</p>
                )}
                {(() => {
                  const entries = Object.entries(cv);
                  const shown = entries.slice(0, 3);
                  const extra = entries.length - shown.length;
                  const meta = [
                    homeLayout ? layoutLabelMap[homeLayout] : null,
                    th.payload?.login_methods?.length ? th.payload.login_methods.join(' · ') : null,
                  ].filter(Boolean);
                  if (!shown.length && !meta.length) return null;
                  return (
                    <div className="space-y-2 text-muted-foreground">
                      {shown.length > 0 && (
                        <div className="flex flex-wrap items-center gap-3 font-mono text-xs">
                          {shown.map(([k, v]) => (
                            <span key={k} className="inline-flex items-center gap-1">
                              {swatch(v)}
                              <span>{k.replace('--omi-', '')}</span>
                            </span>
                          ))}
                          {extra > 0 && <span className="font-sans tabular-nums">+{extra}</span>}
                        </div>
                      )}
                      {meta.length > 0 && <p className="truncate text-xs">{meta.join(' · ')}</p>}
                    </div>
                  );
                })()}
              </K.Box>
            );
          })}
        </div>
      </K.AsyncBlock>
      <K.Modal
        {...mod.modalProps}
        className="max-w-5xl"
        title={
          mod.editing && modalTab === 'home'
            ? `${tx('tabHome')} — ${mod.editing.name}`
            : tx(mod.editing ? 'editTheme' : 'createTheme')
        }
        busy={m.isPending}
        disabled={badVar || badHomeHref || !str(mod.draft.v.name)}
        onSubmit={save}
      >
        <K.TabBar<'style' | 'home'>
          keepAlive
          value={modalTab}
          onChange={setModalTab}
          items={[
            {
              value: 'style',
              label: <span className="text-box-trim">{tx('tabStyle')}</span>,
              icon: I.Palette,
              body: (
                <div className="space-y-6 px-1 pt-1 pb-2 lg:max-h-[calc(100dvh-16rem)] lg:overflow-y-auto lg:pr-3">
                  <FormGrid
                    idPrefix="theme-"
                    {...mod.draft.bind}
                    fields={[
                      {
                        name: 'name',
                        label: tx('themeName'),
                        type: 'text',
                        required: true,
                        disabled: Boolean(mod.editing?.is_builtin),
                      },
                      { name: 'title', label: tx('heroTitle'), type: 'text' },
                      { name: 'subtitle', label: tx('heroSubtitle'), type: 'text', span: true },
                      {
                        name: 'background_url',
                        label: tx('backgroundUrl'),
                        type: 'text',
                        placeholder: tx('backgroundUrlPlaceholder'),
                        span: true,
                      },
                    ]}
                  />
                  <Repeater<CssVar>
                    label={tx('cssVarsTitle')}
                    add={tx('addCssVar')}
                    items={vars}
                    set={setVars}
                    blank={{ key: '--omi-', value: '' }}
                    className="pt-2"
                    rowCls="grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] sm:items-center"
                    delCls="hit-target"
                    head={
                      <div className="space-y-2">
                        <div className="gap-bridge-row flex flex-wrap gap-2">
                          {PRIMARY_SWATCHES.map((sw) => {
                            const active = lightPrimaryVal.toLowerCase() === sw.light;
                            return (
                              <button
                                key={sw.light}
                                type="button"
                                aria-pressed={active}
                                onClick={() => applySwatch(sw)}
                                className={cn(
                                  'stagger-item hit-target inline-flex items-center gap-2 rounded-card border px-2 py-1 font-mono text-xs tabular-nums transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98]',
                                  active
                                    ? 'border-border-strong bg-card text-foreground'
                                    : 'border-border bg-subtle text-muted-foreground hover:border-border-strong hover:text-foreground',
                                )}
                              >
                                <span
                                  aria-hidden="true"
                                  className="h-3 w-3 shrink-0 rounded-inset-1 border border-border"
                                  style={{ backgroundColor: sw.light }}
                                />
                                <span className="text-box-trim">{sw.light}</span>
                              </button>
                            );
                          })}
                        </div>
                        <div className="gap-bridge-row flex flex-wrap gap-1">
                          {PRESET_VARS.map((pr) => (
                            <button
                              key={pr.key}
                              type="button"
                              onClick={() =>
                                setVars((p) =>
                                  p.some((x) => x.key.trim() === pr.key) ? p : [...p, pr],
                                )
                              }
                              className="hit-target rounded-inset-1 border border-border bg-muted px-2 py-1 font-mono text-xs text-muted-foreground text-box-trim transition-[background-color,border-color,color,transform] duration-150 hover:border-border-strong hover:text-foreground active:scale-[0.98]"
                            >
                              + {pr.key}
                            </button>
                          ))}
                        </div>
                      </div>
                    }
                    foot={
                      (badVar || lowDarkContrast) && (
                        <div className="space-y-2 pt-1">
                          {badVar && (
                            <p className="text-xs text-destructive">{tx('cssVarInvalidWarning')}</p>
                          )}
                          {lowDarkContrast && darkContrast !== null && (
                            <div className="flex flex-wrap items-center justify-between gap-2 rounded-card border border-warning/40 bg-subtle px-3 py-2 text-xs text-foreground">
                              <span className="inline-flex items-center gap-2">
                                <I.AlertTriangle className="h-4 w-4 shrink-0 text-warning" />
                                <span className="tabular-nums">
                                  <code className="font-mono">
                                    {darkPrimaryVal ? '--omi-primary-dark' : '--omi-primary'}
                                  </code>{' '}
                                  {darkContrast.toFixed(2)}:1 / 4.5:1
                                </span>
                              </span>
                              {!darkPrimaryVal && (
                                <K.Button
                                  type="button"
                                  variant="outline"
                                  size="sm"
                                  className="hit-target px-2 font-mono text-xs text-box-trim"
                                  onClick={addDarkPrimaryPair}
                                >
                                  + --omi-primary-dark
                                </K.Button>
                              )}
                            </div>
                          )}
                        </div>
                      )
                    }
                    row={(r, patch) => {
                      const hexVal = toHex6(r.value);
                      const isColorKey = /^--omi-(primary|accent|ring)/i.test(r.key.trim());
                      return (
                        <>
                          <K.Input
                            value={r.key}
                            onChange={(e) => patch({ key: e.target.value })}
                            placeholder={tx('cssVarKeyPlaceholder')}
                            className="min-w-0 font-mono text-xs"
                          />
                          <div className="flex min-w-0 items-center gap-2">
                            {hexVal || (isColorKey && !r.value.trim()) ? (
                              <input
                                type="color"
                                value={hexVal ?? '#171717'}
                                aria-label={r.key.trim() || tx('cssVarValuePlaceholder')}
                                onChange={(e) => patch({ value: e.target.value })}
                                className="hit-target h-8 w-8 shrink-0 cursor-pointer rounded-inset-1 border border-border bg-card p-1"
                              />
                            ) : (
                              swatch(r.value, 'h-6 w-6 rounded-inset-1')
                            )}
                            <K.Input
                              value={r.value}
                              onChange={(e) => patch({ value: e.target.value })}
                              placeholder={tx('cssVarValuePlaceholder')}
                              className={cn(
                                'min-w-0 font-mono text-xs',
                                !safeVar(r) && 'border-destructive',
                              )}
                            />
                          </div>
                        </>
                      );
                    }}
                  />
                  <K.Field label={tx('loginMethods')}>
                    <K.CheckGrid
                      prefix="tl"
                      className="bg-transparent"
                      selected={methods}
                      onToggle={(id) => setMethods((p) => toggleArrayItem(p, id))}
                      items={LOGIN_METHODS.map(([id, lk]) => ({ id, label: tx(`method${lk}`) }))}
                    />
                  </K.Field>
                </div>
              ),
            },
            {
              value: 'home',
              label: <span className="text-box-trim">{tx('tabHome')}</span>,
              icon: I.LayoutGrid,
              body: (
                <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-12">
                  <div className="space-y-6 px-1 pt-1 pb-2 lg:col-span-7 lg:max-h-[calc(100dvh-16rem)] lg:overflow-y-auto lg:pr-3">
                    <K.Field label={tx('homeLayout')}>
                      <K.SegSwitch<HomeLayoutMode>
                        aria-label={tx('homeLayout')}
                        value={homeDraft.layout}
                        onChange={(layout) => patchHome({ layout })}
                        items={[
                          ['minimal', tx('homeLayoutMinimal')],
                          ['split', tx('homeLayoutSplit')],
                          ['hero_only', tx('homeLayoutHeroOnly')],
                        ]}
                      />
                    </K.Field>
                    <div className="grid grid-cols-1 items-start gap-4 sm:grid-cols-2">
                      <K.TextField
                        id="theme-home-title"
                        label={tx('homeHeroTitle')}
                        placeholder={siteName}
                        maxLength={160}
                        fieldClassName="min-w-0"
                        value={homeDraft.hero_title}
                        onValue={(hero_title) => patchHome({ hero_title })}
                      />
                      <K.TextField
                        id="theme-home-subtitle"
                        label={tx('homeHeroSubtitle')}
                        placeholder={t('portal.home.defaultSubtitle')}
                        maxLength={400}
                        fieldClassName="min-w-0"
                        value={homeDraft.hero_subtitle}
                        onValue={(hero_subtitle) => patchHome({ hero_subtitle })}
                      />
                    </div>
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                      <K.SwitchRow
                        id="theme-home-show-logo"
                        label={tx('homeShowLogo')}
                        checked={homeDraft.show_logo}
                        onChange={(show_logo) => patchHome({ show_logo })}
                        className="h-full"
                      />
                      <K.SwitchRow
                        id="theme-home-show-features"
                        label={tx('homeShowFeatures')}
                        checked={homeDraft.show_features}
                        onChange={(show_features) => patchHome({ show_features })}
                        className="h-full"
                      />
                      <K.SwitchRow
                        id="theme-home-show-showcases"
                        label={tx('homeShowShowcases')}
                        checked={homeDraft.show_showcases}
                        onChange={(show_showcases) => patchHome({ show_showcases })}
                        className="h-full"
                      />
                    </div>
                    <div className="grid grid-cols-1 items-start gap-4 sm:grid-cols-2">
                      <K.TextField
                        id="theme-home-primary-label"
                        label={tx('homePrimaryCtaLabel')}
                        maxLength={60}
                        fieldClassName="min-w-0"
                        value={homeDraft.primary_cta_label}
                        onValue={(primary_cta_label) => patchHome({ primary_cta_label })}
                      />
                      <K.TextField
                        id="theme-home-primary-href"
                        label={tx('homePrimaryCtaHref')}
                        placeholder="/upload"
                        maxLength={512}
                        fieldClassName="min-w-0"
                        value={homeDraft.primary_cta_href}
                        onValue={(primary_cta_href) => patchHome({ primary_cta_href })}
                        error={badPrimaryHref ? tx('homeHrefInvalid') : undefined}
                        className={cn('font-mono text-xs', badPrimaryHref && 'border-destructive')}
                      />
                      <K.TextField
                        id="theme-home-secondary-label"
                        label={tx('homeSecondaryCtaLabel')}
                        maxLength={60}
                        fieldClassName="min-w-0"
                        value={homeDraft.secondary_cta_label}
                        onValue={(secondary_cta_label) => patchHome({ secondary_cta_label })}
                      />
                      <K.TextField
                        id="theme-home-secondary-href"
                        label={tx('homeSecondaryCtaHref')}
                        placeholder="/explore"
                        maxLength={512}
                        fieldClassName="min-w-0"
                        value={homeDraft.secondary_cta_href}
                        onValue={(secondary_cta_href) => patchHome({ secondary_cta_href })}
                        error={badSecondaryHref ? tx('homeHrefInvalid') : undefined}
                        className={cn(
                          'font-mono text-xs',
                          badSecondaryHref && 'border-destructive',
                        )}
                      />
                    </div>
                    {homeDraft.show_features && (
                      <div className="space-y-4 pt-2">
                        <div className="grid grid-cols-1 items-start gap-4 sm:grid-cols-2">
                          <K.TextField
                            id="theme-home-features-title"
                            label={tx('homeFeaturesTitle')}
                            placeholder={t('portal.home.introTitle')}
                            maxLength={120}
                            fieldClassName="min-w-0"
                            value={homeDraft.features_title}
                            onValue={(features_title) => patchHome({ features_title })}
                          />
                          <K.TextField
                            id="theme-home-features-subtitle"
                            label={tx('homeFeaturesSubtitle')}
                            maxLength={240}
                            fieldClassName="min-w-0"
                            value={homeDraft.features_subtitle}
                            onValue={(features_subtitle) => patchHome({ features_subtitle })}
                          />
                        </div>
                        <Repeater<HomeFeatureDraft>
                          label={tx('homeFeaturesList')}
                          add={tx('homeAddFeature')}
                          items={homeDraft.features}
                          set={(features) => patchHome({ features: features.slice(0, 8) })}
                          blank={{ title: '', desc: '', link: '', icon: 'layers' }}
                          max={8}
                          head={
                            <div className="flex justify-end">
                              <K.Button
                                type="button"
                                variant="ghost"
                                size="sm"
                                icon={I.RefreshCw}
                                className="hit-target px-2 text-xs text-box-trim"
                                onClick={() =>
                                  patchHome({ features: buildDefaultFeatureDrafts(t) })
                                }
                              >
                                {tx('homeResetFeatures')}
                              </K.Button>
                            </div>
                          }
                          rowCls="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-inline rounded-card border border-border bg-subtle p-cell"
                          delCls="hit-target"
                          foot={
                            badFeatureHref && (
                              <p className="text-xs text-destructive">{tx('homeHrefInvalid')}</p>
                            )
                          }
                          row={(item, patch) => (
                            <div className="grid min-w-0 grid-cols-1 gap-2 sm:grid-cols-2">
                              <div className="grid grid-cols-[7rem_minmax(0,1fr)] gap-2 sm:col-span-2">
                                <K.SelectField
                                  value={item.icon}
                                  onChange={(icon) => patch({ icon })}
                                  options={iconOptions}
                                  aria-label={tx('homeFeatureIcon')}
                                  className="min-w-0"
                                />
                                <K.Input
                                  value={item.title}
                                  maxLength={80}
                                  onChange={(e) => patch({ title: e.target.value })}
                                  placeholder={tx('homeFeatureTitle')}
                                  className="min-w-0"
                                />
                              </div>
                              <K.Input
                                value={item.desc}
                                maxLength={240}
                                onChange={(e) => patch({ desc: e.target.value })}
                                placeholder={tx('homeFeatureDesc')}
                                className="min-w-0"
                              />
                              <K.Input
                                value={item.link}
                                maxLength={512}
                                onChange={(e) => patch({ link: e.target.value })}
                                placeholder="/explore"
                                className={cn(
                                  'min-w-0 font-mono text-xs',
                                  !isValidOptionalHref(item.link) && 'border-destructive',
                                )}
                              />
                            </div>
                          )}
                        />
                      </div>
                    )}
                    {homeDraft.show_showcases && (
                      <div className="space-y-4 pt-2">
                        <p className="type-vercel-mono text-muted-foreground text-box-trim">
                          {tx('homeShowcasesSection')}
                        </p>
                        <Repeater<HomeShowcaseDraft>
                          label={tx('homeShowcasesList')}
                          add={tx('homeAddShowcase')}
                          items={homeDraft.showcases}
                          set={(showcases) => patchHome({ showcases: showcases.slice(0, 4) })}
                          blank={{ title: '', desc: '', pointsText: '', image_url: '' }}
                          max={4}
                          head={
                            <div className="flex justify-end">
                              <K.Button
                                type="button"
                                variant="ghost"
                                size="sm"
                                icon={I.RefreshCw}
                                className="hit-target px-2 text-xs text-box-trim"
                                onClick={() =>
                                  patchHome({ showcases: buildDefaultShowcaseDrafts(t) })
                                }
                              >
                                {tx('homeResetShowcases')}
                              </K.Button>
                            </div>
                          }
                          rowCls="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-inline rounded-card border border-border bg-subtle p-cell"
                          delCls="hit-target"
                          foot={
                            badShowcaseImg && (
                              <p className="text-xs text-destructive">{tx('homeHrefInvalid')}</p>
                            )
                          }
                          row={(item, patch) => (
                            <div className="grid min-w-0 grid-cols-1 gap-2 sm:grid-cols-2">
                              <K.Input
                                value={item.title}
                                maxLength={120}
                                onChange={(e) => patch({ title: e.target.value })}
                                placeholder={tx('homeShowcaseTitle')}
                                className="min-w-0"
                              />
                              <K.Input
                                value={item.image_url}
                                maxLength={512}
                                onChange={(e) => patch({ image_url: e.target.value })}
                                placeholder={tx('homeShowcaseImage')}
                                className={cn(
                                  'min-w-0 font-mono text-xs',
                                  !isValidOptionalHref(item.image_url) && 'border-destructive',
                                )}
                              />
                              <K.Input
                                value={item.desc}
                                maxLength={400}
                                onChange={(e) => patch({ desc: e.target.value })}
                                placeholder={tx('homeShowcaseDesc')}
                                className="min-w-0 sm:col-span-2"
                              />
                              <K.Textarea
                                value={item.pointsText}
                                rows={3}
                                onChange={(e) => patch({ pointsText: e.target.value })}
                                placeholder={tx('homeShowcasePoints')}
                                className="min-h-16 min-w-0 text-xs sm:col-span-2"
                              />
                            </div>
                          )}
                        />
                        <div className="grid grid-cols-1 items-start gap-4 pt-2 sm:grid-cols-2">
                          <K.TextField
                            id="theme-home-closing-title"
                            label={tx('homeClosingTitle')}
                            placeholder={t('portal.home.closingTitle')}
                            maxLength={120}
                            fieldClassName="min-w-0"
                            value={homeDraft.closing_title}
                            onValue={(closing_title) => patchHome({ closing_title })}
                          />
                          <K.TextField
                            id="theme-home-closing-desc"
                            label={tx('homeClosingDesc')}
                            maxLength={240}
                            fieldClassName="min-w-0"
                            value={homeDraft.closing_desc}
                            onValue={(closing_desc) => patchHome({ closing_desc })}
                          />
                        </div>
                      </div>
                    )}
                    <K.TextField
                      id="theme-home-markdown"
                      label={tx('homeCustomMarkdown')}
                      multiline
                      rows={4}
                      maxLength={16384}
                      value={homeDraft.custom_markdown}
                      onValue={(custom_markdown) => patchHome({ custom_markdown })}
                      className="font-mono text-xs"
                    />
                  </div>
                  <div className="px-1 pt-1 pb-2 lg:col-span-5 lg:max-h-[calc(100dvh-16rem)] lg:overflow-y-auto">
                    <HomePreviewCanvas
                      layout={homeDraft.layout}
                      title={str(homeDraft.hero_title) || str(mod.draft.v.title) || siteName}
                      subtitle={
                        str(homeDraft.hero_subtitle) ||
                        str(mod.draft.v.subtitle) ||
                        t('portal.home.defaultSubtitle')
                      }
                      showLogo={homeDraft.show_logo}
                      primaryLabel={str(homeDraft.primary_cta_label) || t('portal.home.goUpload')}
                      secondaryLabel={
                        str(homeDraft.secondary_cta_label) || t('portal.home.browseExplore')
                      }
                      backgroundUrl={mod.draft.v.background_url}
                      showFeatures={homeDraft.show_features}
                      featuresTitle={
                        str(homeDraft.features_title) ||
                        (previewFeatures.length === 0 ? t('portal.home.introTitle') : '')
                      }
                      featuresSubtitle={str(homeDraft.features_subtitle)}
                      features={previewFeatures}
                      showShowcases={homeDraft.show_showcases}
                      showcases={previewShowcases}
                      customMarkdown={homeDraft.custom_markdown.trim()}
                      closingTitle={str(homeDraft.closing_title) || t('portal.home.closingTitle')}
                      headerLabel={tx('homeLivePreview')}
                      layoutLabel={layoutLabelMap[homeDraft.layout]}
                      style={previewStyle}
                    />
                  </div>
                </div>
              ),
            },
          ]}
        />
      </K.Modal>
      <K.Modal
        open={zip !== undefined}
        onOpenChange={(o) => !o && setZip(undefined)}
        className="max-w-md"
        title={tx('importTitle')}
        busy={m.isPending}
        disabled={allowImport && !zip}
        submitLabel={allowImport ? tx('uploadAndImport') : t('common.close')}
        onSubmit={() => {
          if (!allowImport || !zip) return setZip(undefined);
          const fd = new FormData();
          fd.append('file', zip);
          m.fire(
            ({ idempotencyKey }) =>
              api.post('/api/v2/admin/themes/import', fd, idempOpt(idempotencyKey)),
            tx('importSuccess'),
            () => setZip(undefined),
            { idempotencyKey: true },
          );
        }}
      >
        {allowImport ? (
          <K.Field htmlFor="theme-zip-file" label={tx('selectZipFile')}>
            <K.Input
              id="theme-zip-file"
              type="file"
              accept=".zip,application/zip"
              onChange={(e) => setZip(e.target.files?.[0] ?? null)}
            />
          </K.Field>
        ) : (
          <K.AlertBox variant="warning" icon={I.ShieldAlert} title={tx('importDisabledTitle')} />
        )}
      </K.Modal>
    </PageHeader>
  );
}
