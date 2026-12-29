import { useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useLocation, useNavigate, useSearchParams } from 'react-router';
import { BlockPageRenderer } from '@/components/BlockPageRenderer';
import { PortalFooter } from '@/components/portal-footer';
import {
  CONFIGS_QUERY_KEY,
  useApiMutation,
  useConfigs,
  useCurrentUser,
} from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { BlockPropertyEditor } from '@/features/admin/appearance-studio/BlockPropertyEditor';
import {
  type AppearanceExportBundle,
  type AssetPickerTarget,
  blendHex,
  buildBlockCatalog,
  buildSchemePresets,
  contrastRatio,
  derivePreviewCssVars,
  hexLum,
  isSafePreviewFontUrl,
  type PreviewSurface,
  readBlockStyle,
  resolveThemeModeIsDark,
  type StudioTab,
  type ViewportKind,
  validateImportedAppearance,
} from '@/features/admin/appearance-studio/helpers';
import {
  StudioAuthPagePreview,
  StudioDefaultHomePreview,
  StudioDefaultPricingPreview,
  StudioSiteHeaderPreview,
} from '@/features/admin/appearance-studio/StudioPreviews';
import { FooterDesignerPanel } from '@/features/admin/FooterDesignerPanel';
import { firstPermittedAdminRouteExcluding, hasAdminPerm } from '@/lib/admin-permissions';
import { api, fetchList, type SiteConfigs } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn, isSafeUrl, safeRedirectPath } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

export function AppearanceStudioPage() {
  const { t, i18n } = useTranslation();
  const qc = useQueryClient();
  const location = useLocation();
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const resolvedAppTheme = useUiStore((s) => s.resolvedTheme);
  const canAppearance = hasAdminPerm(user, 'appearance:manage');
  const canAssets = hasAdminPerm(user, ['assets:manage', 'appearance:manage']);
  const canPages = hasAdminPerm(user, ['pages:manage', 'appearance:manage']);
  const rawFrom =
    typeof location.state === 'object' &&
    location.state !== null &&
    'from' in location.state &&
    typeof (location.state as { from?: unknown }).from === 'string'
      ? (location.state as { from: string }).from
      : '';
  const sanitizedFrom = rawFrom ? safeRedirectPath(rawFrom, '') : '';
  const validIncomingFrom =
    sanitizedFrom &&
    sanitizedFrom !== '/admin/appearance' &&
    !sanitizedFrom.startsWith('/admin/appearance?')
      ? sanitizedFrom
      : null;
  const [rememberedFrom, setRememberedFrom] = React.useState<string | null>(validIncomingFrom);
  React.useEffect(() => {
    if (validIncomingFrom) setRememberedFrom(validIncomingFrom);
  }, [validIncomingFrom]);
  const fromPath = validIncomingFrom ?? rememberedFrom;
  const backTo =
    fromPath ??
    (hasAdminPerm(user, 'settings:manage')
      ? '/admin/settings/general'
      : (firstPermittedAdminRouteExcluding(user, '/admin/appearance') ?? '/'));
  const hasHistoryBack =
    !fromPath &&
    typeof window !== 'undefined' &&
    typeof (window.history.state as { idx?: unknown } | null)?.idx === 'number' &&
    (window.history.state as { idx: number }).idx > 0;
  const [searchParams, setSearchParams] = useSearchParams();
  const initialTabParam = searchParams.get('tab');
  const defaultTab: StudioTab = canAppearance ? 'blocks' : canAssets ? 'assets' : 'blocks';
  const initialTab: StudioTab =
    initialTabParam === 'appearance' && canAppearance
      ? 'appearance'
      : initialTabParam === 'assets' && canAssets
        ? 'assets'
        : initialTabParam === 'blocks' && canAppearance
          ? 'blocks'
          : defaultTab;
  const [slug, setSlug] = React.useState<string>('home');
  const [tab, setTabState] = React.useState<StudioTab>(initialTab);
  const [previewSurface, setPreviewSurface] = React.useState<PreviewSurface>('page');
  const [previewThemeOverride, setPreviewThemeOverride] = React.useState<'auto' | 'light' | 'dark'>(
    'auto',
  );
  const [manualSchemeIdx, setManualSchemeIdx] = React.useState<number | null>(null);
  const setTab = React.useCallback(
    (next: StudioTab) => {
      if ((next === 'blocks' || next === 'appearance') && !canAppearance) return;
      if (next === 'assets' && !canAssets) return;
      setTabState(next);
      setSearchParams(
        (prev) => {
          const p = new URLSearchParams(prev);
          if (next === 'blocks') p.delete('tab');
          else p.set('tab', next);
          return p;
        },
        { replace: true, state: fromPath ? { from: fromPath } : location.state },
      );
    },
    [setSearchParams, canAppearance, canAssets, fromPath, location.state],
  );
  React.useEffect(() => {
    const p = searchParams.get('tab');
    if (p === 'appearance' && canAppearance) setTabState('appearance');
    else if (p === 'assets' && canAssets) setTabState('assets');
    else if (p === 'blocks' && canAppearance) setTabState('blocks');
  }, [searchParams, canAppearance, canAssets]);
  const [viewport, setViewport] = React.useState<ViewportKind>('desktop');
  const [selectedBlockId, setSelectedBlockId] = React.useState<string | null>(null);
  const [dragIdx, setDragIdx] = React.useState<number | null>(null);
  const [addBlockOpen, setAddBlockOpen] = React.useState(false);
  const [tplOpen, setTplOpen] = React.useState(false);
  const [applyGlobalStyle, setApplyGlobalStyle] = React.useState(false);
  const [revOpen, setRevOpen] = React.useState(false);
  const [newPageOpen, setNewPageOpen] = React.useState(false);
  const [newPageSlug, setNewPageSlug] = React.useState('');
  const [newPageTitle, setNewPageTitle] = React.useState('');
  const [extLinksOpen, setExtLinksOpen] = React.useState(false);
  const [extLinkDraft, setExtLinkDraft] = React.useState({
    id: '' as string,
    name: '',
    slug: '',
    url: '',
    show_in_nav: true,
    show_in_footer: true,
    footer_group: '',
    sort_order: 0,
  });
  const [importOpen, setImportOpen] = React.useState(false);
  const [importRaw, setImportRaw] = React.useState('');
  const [assetCat, setAssetCat] = React.useState('');
  const [assetPicker, setAssetPicker] = React.useState<AssetPickerTarget | null>(null);
  const [seoOpen, setSeoOpen] = React.useState(false);
  const [newBgImg, setNewBgImg] = React.useState('');
  const [footerConfig, setFooterConfig] = React.useState<T.FooterConfig>(
    () => configs?.appearance?.footer_config ?? {},
  );
  const [defaultColorMode, setDefaultColorMode] = React.useState<T.ThemeMode>(
    () => configs?.appearance?.default_color_mode ?? 'dark',
  );
  const [adminStyle, setAdminStyle] = React.useState<'comfortable' | 'compact'>(
    () => configs?.appearance?.admin_style ?? 'comfortable',
  );
  const [footerText, setFooterText] = React.useState<string>(
    () => configs?.appearance?.footer_text ?? '',
  );

  const schemePresets = React.useMemo(() => buildSchemePresets(t), [t]);
  const blockCatalog = React.useMemo(() => buildBlockCatalog(t), [t]);

  // Undo/Redo history for draft blocks
  const [blocks, setBlocks] = React.useState<T.PageBlockItem[]>([]);
  const [history, setHistory] = React.useState<T.PageBlockItem[][]>([]);
  const [future, setFuture] = React.useState<T.PageBlockItem[][]>([]);
  const [seo, setSeo] = React.useState({
    title: '',
    seo_title: '',
    seo_description: '',
    seo_keywords: '',
    og_image: '',
  });
  const [draftVersion, setDraftVersion] = React.useState(1);
  const [appCfg, setAppCfg] = React.useState<T.SiteAppearanceConfig | null>(null);
  const [schemeKeys, setSchemeKeys] = React.useState<string[]>([]);
  const nextKeySeqRef = React.useRef(1);
  const nextUid = React.useCallback((prefix: string) => {
    const n = nextKeySeqRef.current++;
    return `${prefix}-${n}`;
  }, []);

  const layoutsQ = useQuery({
    queryKey: ['admin', 'layouts'],
    enabled: canAppearance,
    queryFn: ({ signal }) =>
      api.get<T.PageLayoutItem[]>('/api/v1/admin/layouts', undefined, { signal }),
  });

  const layoutQ = useQuery({
    queryKey: ['admin', 'layout', slug],
    enabled: canAppearance,
    queryFn: ({ signal }) =>
      api.get<T.PageLayoutItem>(`/api/v1/admin/layouts/${encodeURIComponent(slug)}`, undefined, {
        signal,
      }),
  });

  const appQ = useQuery({
    queryKey: ['admin', 'appearance'],
    enabled: canAppearance,
    queryFn: ({ signal }) =>
      api.get<T.SiteAppearanceConfig>('/api/v1/admin/appearance', undefined, { signal }),
  });

  const tplsQ = useQuery({
    queryKey: ['admin', 'appearance', 'templates'],
    enabled: tplOpen && canAppearance,
    queryFn: ({ signal }) =>
      api.get<T.PageTemplateItem[]>('/api/v1/admin/appearance/templates', undefined, { signal }),
  });

  const revsQ = useQuery({
    queryKey: ['admin', 'layout', slug, 'revisions'],
    enabled: revOpen && canAppearance,
    queryFn: ({ signal }) =>
      api.get<T.PageRevisionItem[]>(
        `/api/v1/admin/layouts/${encodeURIComponent(slug)}/revisions`,
        undefined,
        { signal },
      ),
  });

  const assetsQ = useQuery({
    queryKey: ['admin', 'site-assets', assetCat],
    enabled: canAssets,
    queryFn: ({ signal }) =>
      api.get<T.SiteAssetItem[]>(
        '/api/v1/admin/site-assets',
        assetCat ? { category: assetCat } : undefined,
        { signal },
      ),
  });

  const publicPagesQ = useQuery({
    queryKey: ['public', 'pages'],
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => fetchList<T.CustomPageItem>('/api/v1/pages', undefined, signal),
  });

  const extLinksQ = useQuery({
    queryKey: ['admin', 'pages', 'studio-nav'],
    enabled: extLinksOpen && canPages,
    queryFn: async ({ signal }) => {
      const res = await api.get<T.CustomPageItem[]>(
        '/api/v1/admin/pages',
        { page: 1, per_page: 100 },
        { signal },
      );
      return Array.isArray(res) ? res : [];
    },
  });

  React.useEffect(() => {
    if (!layoutQ.data) return;
    const d = layoutQ.data;
    setBlocks(Array.isArray(d.draft_blocks) ? d.draft_blocks : []);
    setDraftVersion(d.draft_version);
    setSeo({
      title: d.title ?? '',
      seo_title: d.seo_title ?? '',
      seo_description: d.seo_description ?? '',
      seo_keywords: d.seo_keywords ?? '',
      og_image: d.og_image ?? '',
    });
    setHistory([]);
    setFuture([]);
    setSelectedBlockId(null);
  }, [layoutQ.data]);

  React.useEffect(() => {
    if (appQ.data) {
      setAppCfg(appQ.data);
      setSchemeKeys(appQ.data.color_schemes.map(() => nextUid('sc')));
    }
  }, [appQ.data, nextUid]);

  React.useEffect(() => {
    if (configs?.appearance?.footer_config) {
      setFooterConfig(configs.appearance.footer_config);
    }
    if (configs?.appearance?.default_color_mode) {
      setDefaultColorMode(configs.appearance.default_color_mode);
    }
    if (configs?.appearance?.admin_style) {
      setAdminStyle(configs.appearance.admin_style);
    }
    if (typeof configs?.appearance?.footer_text === 'string') {
      setFooterText(configs.appearance.footer_text);
    }
  }, [
    configs?.appearance?.footer_config,
    configs?.appearance?.default_color_mode,
    configs?.appearance?.admin_style,
    configs?.appearance?.footer_text,
  ]);

  const mut = useApiMutation(
    ['admin', 'layout', slug],
    ['admin', 'layouts'],
    ['admin', 'appearance'],
    CONFIGS_QUERY_KEY,
  );

  const commitBlocks = (next: T.PageBlockItem[]) => {
    setHistory((h) => [...h.slice(-29), blocks]);
    setFuture([]);
    setBlocks(next);
  };

  const undo = () => {
    if (!history.length) return;
    const prev = history[history.length - 1];
    if (!prev) return;
    setFuture((f) => [blocks, ...f]);
    setHistory((h) => h.slice(0, -1));
    setBlocks(prev);
  };

  const redo = () => {
    if (!future.length) return;
    const next = future[0];
    if (!next) return;
    setHistory((h) => [...h, blocks]);
    setFuture((f) => f.slice(1));
    setBlocks(next);
  };

  const addBlock = (type: string, defaultProps: Record<string, unknown>) => {
    const id = `b-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`;
    const item: T.PageBlockItem = {
      id,
      type,
      visible: true,
      props: structuredClone(defaultProps),
    };
    commitBlocks([...blocks, item]);
    setSelectedBlockId(id);
    setAddBlockOpen(false);
  };

  const duplicateBlock = (b: T.PageBlockItem) => {
    const id = `b-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`;
    const idx = blocks.findIndex((x) => x.id === b.id);
    const clone: T.PageBlockItem = {
      id,
      type: b.type,
      visible: b.visible,
      props: structuredClone(b.props),
    };
    const next = [...blocks];
    next.splice(idx + 1, 0, clone);
    commitBlocks(next);
    setSelectedBlockId(id);
  };

  const moveBlock = (from: number, to: number) => {
    if (from === to || to < 0 || to >= blocks.length) return;
    const copy = [...blocks];
    const [el] = copy.splice(from, 1);
    if (!el) return;
    copy.splice(to, 0, el);
    commitBlocks(copy);
  };

  const updateBlockProps = (id: string, patch: Record<string, unknown>) => {
    commitBlocks(blocks.map((b) => (b.id === id ? { ...b, props: { ...b.props, ...patch } } : b)));
  };

  const updateBlockStyle = (id: string, stylePatch: Partial<T.BlockStyleConfig>) => {
    commitBlocks(
      blocks.map((b) => {
        if (b.id !== id) return b;
        const cur = readBlockStyle(b.props);
        return {
          ...b,
          props: {
            ...b.props,
            style: { ...cur, ...stylePatch },
          },
        };
      }),
    );
  };

  const moveScheme = (from: number, to: number) => {
    setSchemeKeys((ks) => {
      if (to < 0 || to >= ks.length) return ks;
      const copy = [...ks];
      const [k] = copy.splice(from, 1);
      if (!k) return ks;
      copy.splice(to, 0, k);
      return copy;
    });
    setAppCfg((c) => {
      if (!c || to < 0 || to >= c.color_schemes.length) return c;
      const copy = [...c.color_schemes];
      const [el] = copy.splice(from, 1);
      if (!el) return c;
      copy.splice(to, 0, el);
      return {
        ...c,
        color_schemes: copy,
        active_scheme_index:
          c.active_scheme_index === from
            ? to
            : c.active_scheme_index === to
              ? from
              : c.active_scheme_index,
      };
    });
  };

  const applyPickedAsset = (url: string) => {
    if (!assetPicker) return;
    if (assetPicker.kind === 'heading_font') {
      setAppCfg((c) => (c ? { ...c, typography: { ...c.typography, heading_font: url } } : c));
    } else if (assetPicker.kind === 'body_font') {
      setAppCfg((c) => (c ? { ...c, typography: { ...c.typography, body_font: url } } : c));
    } else if (assetPicker.kind === 'auth_bg_video') {
      setPreviewSurface('auth');
      setAppCfg((c) => (c ? { ...c, auth_page: { ...c.auth_page, background_video: url } } : c));
    } else if (assetPicker.kind === 'auth_bg_image') {
      setPreviewSurface('auth');
      setAppCfg((c) => {
        if (!c) return c;
        const cur = c.auth_page.background_images ?? [];
        if (cur.includes(url)) return c;
        return {
          ...c,
          auth_page: {
            ...c.auth_page,
            background_images: [...cur, url],
          },
        };
      });
    } else if (assetPicker.kind === 'block_prop') {
      updateBlockProps(assetPicker.blockId, { [assetPicker.propKey]: url });
    } else if (assetPicker.kind === 'block_style_image') {
      updateBlockStyle(assetPicker.blockId, { bgMode: 'image', bgImage: url });
    }
    setAssetPicker(null);
  };

  const saveDraft = () => {
    mut.fire(
      () =>
        api.put<T.PageLayoutItem>(`/api/v1/admin/layouts/${encodeURIComponent(slug)}`, {
          expected_version: draftVersion,
          ...seo,
          draft_blocks: blocks,
        }),
      t('common.savedSuccess'),
      (saved) => setDraftVersion(saved.draft_version),
    );
  };

  const publishAll = async () => {
    mut.fire(
      async () => {
        if (appCfg) {
          const savedApp = await api.put<T.SiteAppearanceConfig>(
            '/api/v1/admin/appearance',
            appCfg,
          );
          setAppCfg(savedApp);
        }
        await api.put('/api/v1/admin/settings', {
          group: 'appearance',
          values: {
            default_color_mode: defaultColorMode,
            admin_style: adminStyle,
            footer_text: footerText,
            footer_config: footerConfig,
          },
        });
        const saved = await api.put<T.PageLayoutItem>(
          `/api/v1/admin/layouts/${encodeURIComponent(slug)}`,
          {
            expected_version: draftVersion,
            ...seo,
            draft_blocks: blocks,
          },
        );
        setDraftVersion(saved.draft_version);
        await api.post(`/api/v1/admin/layouts/${encodeURIComponent(slug)}/publish`, {
          note: 'Studio publish',
        });
      },
      t('studio.publishedSuccess'),
      () => {
        void qc.invalidateQueries({ queryKey: ['admin', 'layout', slug] });
        void qc.invalidateQueries({ queryKey: ['admin', 'layouts'] });
        void qc.invalidateQueries({ queryKey: ['public', 'layout', slug] });
      },
    );
  };

  const saveAppearanceOnly = () => {
    if (!appCfg) return;
    mut.fire(async () => {
      const saved = await api.put<T.SiteAppearanceConfig>('/api/v1/admin/appearance', appCfg);
      setAppCfg(saved);
      await api.put('/api/v1/admin/settings', {
        group: 'appearance',
        values: {
          default_color_mode: defaultColorMode,
          admin_style: adminStyle,
          footer_text: footerText,
          footer_config: footerConfig,
        },
      });
    }, t('common.savedSuccess'));
  };

  const handleExportJson = () => {
    if (!appCfg) return;
    const bundle: AppearanceExportBundle = {
      version: 1,
      exported_at: new Date().toISOString(),
      appearance: appCfg,
      footer_config: footerConfig,
      layout: {
        slug,
        page_kind: layoutQ.data?.page_kind,
        ...seo,
        blocks,
      },
    };
    const jsonText = JSON.stringify(bundle, null, 2);
    const blob = new Blob([jsonText], { type: 'application/json;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `omi-appearance-${slug}-${new Date().toISOString().slice(0, 10)}.json`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    K.toast({ variant: 'success', title: t('studio.exportSuccess') });
  };

  const handleImportFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    setImportRaw(text);
    e.target.value = '';
  };

  const handleApplyImport = () => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(importRaw);
    } catch {
      K.toast({ variant: 'destructive', title: t('studio.importInvalidJson') });
      return;
    }
    const validated = validateImportedAppearance(parsed, appCfg);
    if (!validated) {
      K.toast({ variant: 'destructive', title: t('studio.importInvalidSchema') });
      return;
    }
    if (validated.appearance) {
      setAppCfg(validated.appearance);
      setSchemeKeys(validated.appearance.color_schemes.map(() => nextUid('sc')));
      setManualSchemeIdx(null);
    }
    if (validated.footer_config) {
      setFooterConfig(validated.footer_config);
    }
    if (validated.layout) {
      commitBlocks(validated.layout.blocks);
      setSeo((prev) => ({
        title: validated.layout?.title ?? prev.title,
        seo_title: validated.layout?.seo_title ?? prev.seo_title,
        seo_description: validated.layout?.seo_description ?? prev.seo_description,
        seo_keywords: validated.layout?.seo_keywords ?? prev.seo_keywords,
        og_image: validated.layout?.og_image ?? prev.og_image,
      }));
    }
    setImportOpen(false);
    setImportRaw('');
    K.toast({ variant: 'success', title: t('studio.importSuccess') });
  };

  const handleCreateCustomPage = (e: React.FormEvent) => {
    e.preventDefault();
    const cleanSlug = newPageSlug.trim().toLowerCase();
    if (!cleanSlug) return;
    mut.fire(
      () =>
        api.post<T.PageLayoutItem>('/api/v1/admin/layouts', {
          slug: cleanSlug,
          title: newPageTitle.trim() || cleanSlug,
        }),
      t('studio.customPageCreated'),
      (created) => {
        setNewPageOpen(false);
        setNewPageSlug('');
        setNewPageTitle('');
        setSlug(created.slug);
        void qc.invalidateQueries({ queryKey: ['admin', 'layouts'] });
      },
    );
  };

  const handleDeleteCustomPage = () => {
    if (slug === 'home' || slug === 'pricing') return;
    mut.confirm(
      t('studio.deleteCustomPageConfirm', { slug }),
      () => api.delete(`/api/v1/admin/layouts/${encodeURIComponent(slug)}`),
      t('studio.customPageDeleted'),
      () => {
        setSlug('home');
        void qc.invalidateQueries({ queryKey: ['admin', 'layouts'] });
      },
    );
  };

  const handleAssetUpload = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const fd = new FormData();
    fd.append('file', file);
    fd.append('name', file.name);
    const inferredCat = file.type.startsWith('video/')
      ? 'video'
      : /\.(woff2?|ttf|otf)$/i.test(file.name)
        ? 'font'
        : 'image';
    fd.append('category', assetCat || inferredCat);
    mut.fire(
      () => api.post('/api/v1/admin/site-assets', fd),
      t('common.savedSuccess'),
      () => void qc.invalidateQueries({ queryKey: ['admin', 'site-assets'] }),
    );
    e.target.value = '';
  };

  const customLayouts = React.useMemo(
    () => (layoutsQ.data ?? []).filter((l) => l.page_kind === 'custom'),
    [layoutsQ.data],
  );
  const isCustomSlug = slug !== 'home' && slug !== 'pricing';
  const publicHref = slug === 'home' ? '/' : slug === 'pricing' ? '/pricing' : `/p/${slug}`;

  const selectedBlock = blocks.find((b) => b.id === selectedBlockId) ?? null;
  const isSynced =
    layoutQ.data && JSON.stringify(blocks) === JSON.stringify(layoutQ.data.published_blocks ?? []);
  const targetPreviewDark = React.useMemo(() => {
    if (manualSchemeIdx !== null && appCfg?.color_schemes[manualSchemeIdx]) {
      return hexLum(appCfg.color_schemes[manualSchemeIdx].background) < 0.22;
    }
    if (previewThemeOverride === 'light') return false;
    if (previewThemeOverride === 'dark') return true;
    return resolvedAppTheme === 'dark';
  }, [manualSchemeIdx, appCfg?.color_schemes, previewThemeOverride, resolvedAppTheme]);

  const previewScheme = React.useMemo(() => {
    const schemes = appCfg?.color_schemes ?? [];
    if (manualSchemeIdx !== null && schemes[manualSchemeIdx]) {
      return schemes[manualSchemeIdx];
    }
    if (schemes.length > 0) {
      const matched = schemes.find((sc) => hexLum(sc.background) < 0.22 === targetPreviewDark);
      return matched ?? schemes[appCfg?.active_scheme_index ?? 0] ?? schemes[0];
    }
    return undefined;
  }, [appCfg?.color_schemes, appCfg?.active_scheme_index, manualSchemeIdx, targetPreviewDark]);

  const previewIsDark = previewScheme ? hexLum(previewScheme.background) < 0.22 : targetPreviewDark;
  const previewStyle = React.useMemo(
    () => derivePreviewCssVars(previewScheme, targetPreviewDark, appCfg?.typography),
    [previewScheme, targetPreviewDark, appCfg?.typography],
  );
  const previewFontCss = React.useMemo(() => {
    const rules: string[] = [];
    const hf = appCfg?.typography.heading_font;
    const bf = appCfg?.typography.body_font;
    if (hf && isSafePreviewFontUrl(hf)) {
      rules.push(
        `@font-face{font-family:"OMI Studio Heading";src:url("${hf.trim()}");font-display:swap;}`,
      );
    }
    if (bf && isSafePreviewFontUrl(bf)) {
      rules.push(
        `@font-face{font-family:"OMI Studio Body";src:url("${bf.trim()}");font-display:swap;}`,
      );
    }
    return rules.join('\n');
  }, [appCfg?.typography.heading_font, appCfg?.typography.body_font]);

  const previewSiteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const previewLogoSrc =
    configs?.site?.logo && isSafeUrl(configs.site.logo) ? configs.site.logo : undefined;
  const previewSiteSubtitle =
    configs?.site?.subtitle?.trim() ||
    configs?.site?.description?.trim() ||
    t('portal.home.defaultSubtitle');
  const previewSourcePages = React.useMemo(
    () =>
      [...(extLinksQ.data ?? publicPagesQ.data ?? [])]
        .filter((pg) => pg.is_show)
        .sort((a, b) => (a.sort_order ?? 0) - (b.sort_order ?? 0)),
    [extLinksQ.data, publicPagesQ.data],
  );
  const previewNavPages = React.useMemo(
    () =>
      previewSourcePages
        .filter((pg) => pg.show_in_nav === true)
        .map((pg) => ({ id: `pg-${pg.id}`, label: pg.name })),
    [previewSourcePages],
  );
  const previewFooterPages = React.useMemo(
    () => previewSourcePages.filter((pg) => pg.show_in_footer !== false),
    [previewSourcePages],
  );
  const previewFooterConfigs = React.useMemo<SiteConfigs>(
    () => ({
      installed: true,
      ...(configs ?? {}),
      site: {
        ...(configs?.site ?? {}),
        name: previewSiteName,
        title: previewSiteName,
        subtitle: previewSiteSubtitle,
      },
      appearance: {
        ...(configs?.appearance ?? {}),
        default_color_mode: defaultColorMode,
        admin_style: adminStyle,
        footer_text: footerText,
        footer_config: footerConfig,
      },
    }),
    [
      configs,
      previewSiteName,
      previewSiteSubtitle,
      defaultColorMode,
      adminStyle,
      footerText,
      footerConfig,
    ],
  );
  const noopFeedback = React.useCallback(() => {}, []);
  const previewNavItems = React.useMemo(
    () => [
      { id: 'home', label: t('portal.nav.home') },
      { id: 'upload', label: t('portal.nav.upload') },
      { id: 'explore', label: t('portal.nav.explore') },
      { id: 'plans', label: t('portal.nav.plans') },
      ...previewNavPages,
    ],
    [t, previewNavPages],
  );

  const schemeOpts: K.OptInput[] = [
    ['-1', t('studio.blockSchemeDefault')],
    ...(appCfg?.color_schemes ?? []).map(
      (sc, idx): K.OptInput => [String(idx), `${idx + 1}. ${sc.name}`],
    ),
  ];

  return (
    <div className="flex h-dvh w-full flex-col bg-background text-foreground">
      {/* Top Studio Toolbar */}
      <header className="flex min-h-14 shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border bg-card px-3 py-2 sm:px-4">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Link
            to={backTo}
            onClick={(e) => {
              if (hasHistoryBack) {
                e.preventDefault();
                void navigate(-1);
              }
            }}
            aria-label={t('studio.back')}
            className={K.btnClass('ghost', 'sm', 'shrink-0 gap-1 text-secondary-foreground')}
          >
            <I.ArrowLeft className="h-4 w-4" />
            <span className="hidden sm:inline">{t('studio.back')}</span>
          </Link>
          {canAppearance && (
            <>
              <div className="inline-flex shrink-0 items-center divide-x divide-border overflow-hidden rounded-button border border-border [background-clip:padding-box]">
                {(['home', 'pricing'] as const).map((s) => (
                  <button
                    key={s}
                    type="button"
                    onClick={() => setSlug(s)}
                    className={cn(
                      'hit-target text-box-trim h-8 px-3 text-xs font-medium transition-[background-color,color] duration-150 ease-snappy',
                      slug === s
                        ? 'bg-muted text-foreground'
                        : 'bg-transparent text-muted-foreground hover:bg-subtle hover:text-foreground',
                    )}
                  >
                    {s === 'home' ? t('studio.pageHome') : t('studio.pagePricing')}
                  </button>
                ))}
              </div>

              {/* Custom Block Page Switcher + Create / Delete */}
              {customLayouts.length > 0 && (
                <K.SelectField
                  aria-label={t('studio.customPages')}
                  value={isCustomSlug ? slug : '__choose__'}
                  onChange={(v) => {
                    if (v !== '__choose__') setSlug(v);
                  }}
                  options={[
                    ['__choose__', `${t('studio.customPages')} (${customLayouts.length})`],
                    ...customLayouts.map((cl): K.OptInput => [cl.slug, cl.title || cl.slug]),
                  ]}
                  className="h-8 w-44 text-xs"
                />
              )}
              <K.Button
                size="icon-sm"
                variant="outline"
                icon={I.Plus}
                label={t('studio.newCustomPage')}
                onClick={() => setNewPageOpen(true)}
              />
            </>
          )}
          {canPages && (
            <K.Button
              size="sm"
              variant="outline"
              icon={I.ExternalLink}
              aria-label={t('studio.navLinksBtn')}
              onClick={() => setExtLinksOpen(true)}
            >
              <span className="hidden sm:inline">{t('studio.navLinksBtn')}</span>
            </K.Button>
          )}
          {canAppearance && isCustomSlug && (
            <K.Button
              size="icon-sm"
              variant="ghost"
              icon={I.Trash2}
              label={t('common.delete')}
              onClick={handleDeleteCustomPage}
            />
          )}
          <a
            href={publicHref}
            target="_blank"
            rel="noopener noreferrer"
            aria-label={t('studio.openPublicPage')}
            className={K.btnClass('ghost', 'icon-sm', 'hidden shrink-0 sm:inline-flex')}
          >
            <I.ExternalLink className="h-4 w-4" />
          </a>
          {canAppearance && (
            <K.Badge variant={isSynced ? 'success' : 'secondary'} className="hidden xl:inline-flex">
              {isSynced ? t('studio.synced') : t('studio.draftUnsaved')}
            </K.Badge>
          )}
        </div>

        {/* Center Responsive Viewport Toggle + Undo/Redo */}
        <div className="gap-bridge-row hidden items-center gap-2 lg:flex">
          <div className="inline-flex items-center divide-x divide-border overflow-hidden rounded-button border border-border [background-clip:padding-box]">
            {(
              [
                ['desktop', t('studio.vpDesktop')],
                ['tablet', t('studio.vpTablet')],
                ['mobile', t('studio.vpMobile')],
              ] as const
            ).map(([vp, lbl]) => (
              <button
                key={vp}
                type="button"
                onClick={() => setViewport(vp)}
                className={cn(
                  'hit-target text-box-trim h-8 px-3 text-xs font-medium transition-[background-color,color] duration-150 ease-snappy',
                  viewport === vp
                    ? 'bg-muted text-foreground'
                    : 'bg-transparent text-muted-foreground hover:bg-subtle hover:text-foreground',
                )}
              >
                {lbl}
              </button>
            ))}
          </div>
          <K.Button
            size="icon-sm"
            variant="outline"
            icon={I.RotateCcw}
            label={t('studio.undo')}
            disabled={!history.length}
            onClick={undo}
          />
          <K.Button
            size="icon-sm"
            variant="outline"
            icon={I.RotateCw}
            label={t('studio.redo')}
            disabled={!future.length}
            onClick={redo}
          />
        </div>

        {/* Right Actions: Export/Import JSON, Templates, Revisions, Save Draft, Publish */}
        {canAppearance && (
          <div className="gap-bridge-row flex flex-wrap items-center gap-2">
            <K.Button
              size="icon-sm"
              variant="outline"
              icon={I.Download}
              label={t('studio.exportJson')}
              disabled={!appCfg}
              onClick={handleExportJson}
            />
            <K.Button
              size="icon-sm"
              variant="outline"
              icon={I.Upload}
              label={t('studio.importJson')}
              onClick={() => setImportOpen(true)}
            />
            <K.Button
              size="sm"
              variant="outline"
              icon={I.LayoutGrid}
              onClick={() => setTplOpen(true)}
            >
              {t('studio.templates')}
            </K.Button>
            <K.Button size="sm" variant="outline" icon={I.Clock} onClick={() => setRevOpen(true)}>
              {t('studio.revisions')}
            </K.Button>
            <K.Button
              size="sm"
              variant="outline"
              icon={I.Save}
              loading={mut.isPending}
              onClick={saveDraft}
            >
              {t('studio.saveDraft')}
            </K.Button>
            <K.Button
              size="sm"
              icon={I.Send}
              loading={mut.isPending}
              onClick={() => void publishAll()}
            >
              {t('studio.publish')}
            </K.Button>
          </div>
        )}
      </header>

      {/* Main Split Studio Body: Icon Rail + Inspector Drawer + Live Preview */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left Compact Icon Rail */}
        <div className="gap-bridge-col flex w-16 shrink-0 flex-col items-center gap-2 border-r border-border bg-subtle/40 py-3">
          {(
            [
              ...(canAppearance
                ? ([
                    ['blocks', I.Layers, t('studio.tabBlocks')],
                    ['appearance', I.Palette, t('studio.tabAppearance')],
                  ] as const)
                : []),
              ...(canAssets ? ([['assets', I.Images, t('studio.tabAssets')]] as const) : []),
            ] as const
          ).map(([id, Icon, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setTab(id)}
              className={cn(
                'hit-target text-box-trim flex w-12 flex-col items-center gap-1 rounded-inset-1 py-2 text-xs font-medium transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                tab === id
                  ? 'bg-primary/12 text-primary'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground',
              )}
            >
              <Icon className="h-4 w-4" />
              <span>{label}</span>
            </button>
          ))}
        </div>

        {/* Left Configuration Panel */}
        <div className="flex w-80 shrink-0 flex-col border-r border-border bg-card lg:w-[400px]">
          {tab === 'blocks' && (
            <div className="flex min-h-0 flex-1 flex-col overflow-y-auto p-4">
              {/* Collapsible SEO & Page Settings */}
              <div className="mb-4 border-b border-border pb-3">
                <button
                  type="button"
                  onClick={() => setSeoOpen((o) => !o)}
                  className="hit-target flex w-full items-center justify-between text-xs font-medium text-foreground transition-transform duration-150 ease-snappy active:scale-[0.98]"
                >
                  <span className="text-box-trim">{t('studio.pageSettings')}</span>
                  <K.MorphIcon swapped={seoOpen} a={I.ChevronDown} b={I.ChevronUp} />
                </button>
                {seoOpen && (
                  <div className="mt-3 space-y-2">
                    <K.TextField
                      label={t('studio.customPageTitle')}
                      value={seo.title}
                      onValue={(v) => setSeo((s) => ({ ...s, title: v }))}
                    />
                    <K.TextField
                      label={t('studio.seoTitle')}
                      value={seo.seo_title}
                      onValue={(v) => setSeo((s) => ({ ...s, seo_title: v }))}
                    />
                    <K.TextField
                      label={t('studio.seoDescription')}
                      multiline
                      rows={2}
                      value={seo.seo_description}
                      onValue={(v) => setSeo((s) => ({ ...s, seo_description: v }))}
                    />
                    <K.TextField
                      label={t('studio.seoKeywords')}
                      value={seo.seo_keywords}
                      onValue={(v) => setSeo((s) => ({ ...s, seo_keywords: v }))}
                    />
                    <K.TextField
                      label={t('studio.ogImage')}
                      value={seo.og_image}
                      onValue={(v) => setSeo((s) => ({ ...s, og_image: v }))}
                    />
                  </div>
                )}
              </div>

              <div className="mb-2 flex items-center justify-between">
                <span className="text-xs font-medium text-muted-foreground">
                  {t('studio.blockList')} ({blocks.length})
                </span>
                <K.Button
                  size="sm"
                  variant="outline"
                  icon={I.Plus}
                  onClick={() => setAddBlockOpen(true)}
                >
                  {t('studio.addBlock')}
                </K.Button>
              </div>

              <ul className="divide-y divide-border border-y border-border">
                {blocks.map((b, idx) => {
                  const bStyle = readBlockStyle(b.props);
                  return (
                    <li
                      key={b.id}
                      draggable
                      onDragStart={() => setDragIdx(idx)}
                      onDragOver={(e) => e.preventDefault()}
                      onDrop={() => {
                        if (dragIdx !== null && dragIdx !== idx) moveBlock(dragIdx, idx);
                        setDragIdx(null);
                      }}
                      onDragEnd={() => setDragIdx(null)}
                      className={cn(
                        'px-2 py-2 transition-colors duration-150',
                        selectedBlockId === b.id ? 'bg-subtle/60' : 'hover:bg-subtle/40',
                        dragIdx === idx && 'opacity-50',
                      )}
                    >
                      <div className="flex items-center justify-between gap-1">
                        <button
                          type="button"
                          onClick={() => setSelectedBlockId(selectedBlockId === b.id ? null : b.id)}
                          className="hit-target text-box-trim flex min-w-0 flex-1 items-center gap-2 rounded-inset-2 text-left text-xs font-medium text-foreground transition-transform duration-150 ease-snappy active:scale-[0.98]"
                        >
                          <I.ArrowUpDown className="h-4 w-4 shrink-0 cursor-grab text-muted-foreground" />
                          <span className={cn('truncate', !b.visible && 'line-through opacity-50')}>
                            {t(`studio.blocks.${b.type}`, { defaultValue: b.type })}
                          </span>
                          {bStyle.hideOnDesktop && (
                            <K.Badge variant="outline" className="shrink-0 text-xs">
                              {t('studio.badgeDesktopHidden')}
                            </K.Badge>
                          )}
                          {bStyle.hideOnMobile && (
                            <K.Badge variant="outline" className="shrink-0 text-xs">
                              {t('studio.badgeMobileHidden')}
                            </K.Badge>
                          )}
                        </button>
                        <div className="gap-bridge-row flex items-center gap-1">
                          <K.Button
                            size="icon-sm"
                            variant="ghost"
                            icon={I.ArrowUp}
                            label={t('studio.moveUp')}
                            disabled={idx === 0}
                            onClick={() => moveBlock(idx, idx - 1)}
                          />
                          <K.Button
                            size="icon-sm"
                            variant="ghost"
                            icon={I.ArrowDown}
                            label={t('studio.moveDown')}
                            disabled={idx === blocks.length - 1}
                            onClick={() => moveBlock(idx, idx + 1)}
                          />
                          <K.Button
                            size="icon-sm"
                            variant="ghost"
                            icon={I.Copy}
                            label={t('studio.duplicateBlock')}
                            onClick={() => duplicateBlock(b)}
                          />
                          <K.Button
                            size="icon-sm"
                            variant="ghost"
                            icon={<K.MorphIcon swapped={!b.visible} a={I.Eye} b={I.EyeOff} />}
                            label={t('studio.toggleVisible')}
                            onClick={() =>
                              commitBlocks(
                                blocks.map((x) =>
                                  x.id === b.id ? { ...x, visible: !x.visible } : x,
                                ),
                              )
                            }
                          />
                          <K.Button
                            size="icon-sm"
                            variant="ghost"
                            icon={I.Trash2}
                            label={t('common.delete')}
                            onClick={() => commitBlocks(blocks.filter((x) => x.id !== b.id))}
                          />
                        </div>
                      </div>

                      {/* Inline Selected Block Property Editor */}
                      {selectedBlock?.id === b.id && (
                        <BlockPropertyEditor
                          block={b}
                          blockStyle={bStyle}
                          schemeOpts={schemeOpts}
                          updateBlockProps={updateBlockProps}
                          updateBlockStyle={updateBlockStyle}
                          setAssetPicker={setAssetPicker}
                          nextUid={nextUid}
                        />
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          )}

          {tab === 'appearance' && appCfg && (
            <div className="min-h-0 flex-1 space-y-6 overflow-y-auto p-4">
              {/* 1. Color Schemes (2-4 schemes + 4 presets + 3-color WCAG contrast meter) */}
              <div className="space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-xs font-semibold text-foreground">
                    {t('studio.colorSchemes')}
                  </h3>
                  <div className="gap-bridge-row flex flex-wrap gap-1">
                    {schemePresets.map((pr) => (
                      <button
                        key={pr.id}
                        type="button"
                        onClick={() => {
                          setSchemeKeys(pr.schemes.map(() => nextUid('sc')));
                          setManualSchemeIdx(null);
                          setAppCfg((c) =>
                            c
                              ? {
                                  ...c,
                                  color_schemes: structuredClone(pr.schemes),
                                  active_scheme_index: 0,
                                }
                              : c,
                          );
                        }}
                        className="hit-target text-box-trim inline-flex items-center gap-1 rounded-inset-1 border border-border bg-subtle px-2 py-1 text-xs text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98]"
                      >
                        <span
                          className="h-3 w-3 rounded-full border border-border"
                          style={{ backgroundColor: pr.schemes[0]?.accent }}
                        />
                        <span>{pr.label}</span>
                      </button>
                    ))}
                  </div>
                </div>

                <div className="divide-y divide-border border-t border-border">
                  {appCfg.color_schemes.map((sc, idx) => {
                    const isDark = hexLum(sc.background) < 0.22;
                    const surf = blendHex(
                      sc.background,
                      isDark ? '#ffffff' : '#000000',
                      isDark ? 0.04 : 0.03,
                    );
                    const textCr = Math.min(
                      contrastRatio(sc.background, sc.text),
                      contrastRatio(surf, sc.text),
                    );
                    const accentCr = contrastRatio(sc.background, sc.accent);
                    const accentFg =
                      contrastRatio('#ffffff', sc.accent) >= contrastRatio('#111111', sc.accent)
                        ? '#ffffff'
                        : '#111111';
                    const active = previewScheme === sc;
                    const schemeKey = schemeKeys[idx] ?? `sc-fallback-${sc.name}`;
                    return (
                      <div key={schemeKey} className="space-y-3 py-4 first:pt-3 last:pb-0">
                        <div className="flex items-center justify-between gap-2">
                          <button
                            type="button"
                            onClick={() => {
                              setAppCfg((c) => (c ? { ...c, active_scheme_index: idx } : c));
                              setManualSchemeIdx(idx);
                              setPreviewThemeOverride(
                                hexLum(sc.background) < 0.22 ? 'dark' : 'light',
                              );
                            }}
                            className="hit-target text-box-trim flex min-w-0 items-center gap-2 rounded-inset-2 text-xs font-medium text-foreground transition-transform duration-150 ease-snappy active:scale-[0.98]"
                          >
                            <span
                              className="inline-block h-4 w-4 shrink-0 rounded-full border border-border"
                              style={{ backgroundColor: sc.background }}
                            />
                            <span className="truncate">
                              {t('studio.schemeIndexLabel', { index: idx + 1, name: sc.name })}
                            </span>
                            {active && (
                              <K.Badge variant="secondary" className="shrink-0 text-xs">
                                {t('studio.previewActiveSchemeBadge')}
                              </K.Badge>
                            )}
                          </button>
                          <div className="gap-bridge-row flex items-center gap-1">
                            <K.Button
                              size="icon-sm"
                              variant="ghost"
                              icon={I.ArrowUp}
                              label={t('studio.moveUp')}
                              disabled={idx === 0}
                              onClick={() => moveScheme(idx, idx - 1)}
                            />
                            <K.Button
                              size="icon-sm"
                              variant="ghost"
                              icon={I.ArrowDown}
                              label={t('studio.moveDown')}
                              disabled={idx === appCfg.color_schemes.length - 1}
                              onClick={() => moveScheme(idx, idx + 1)}
                            />
                            <K.Button
                              size="icon-sm"
                              variant="ghost"
                              icon={I.Trash2}
                              label={t('common.delete')}
                              disabled={appCfg.color_schemes.length <= 2}
                              onClick={() => {
                                setSchemeKeys((ks) => ks.filter((_, i) => i !== idx));
                                setAppCfg((c) =>
                                  c
                                    ? {
                                        ...c,
                                        color_schemes: c.color_schemes.filter((_, i) => i !== idx),
                                        active_scheme_index: 0,
                                      }
                                    : c,
                                );
                              }}
                            />
                          </div>
                        </div>

                        {/* Live Mini Swatch Card */}
                        <div
                          className="flex items-center justify-between gap-3 rounded-inset-3 border border-border px-3 py-2 text-xs [background-clip:padding-box]"
                          style={{ backgroundColor: sc.background, color: sc.text }}
                        >
                          <div className="min-w-0">
                            <p className="truncate font-semibold">{sc.name}</p>
                            <p className="truncate opacity-75">{t('studio.swatchBodySample')}</p>
                          </div>
                          <div className="flex shrink-0 items-center gap-2">
                            <span style={{ color: sc.accent }} className="underline">
                              {t('studio.swatchLinkSample')}
                            </span>
                            <span
                              className="rounded-md px-2 py-1 text-xs font-medium"
                              style={
                                appCfg.typography.button_style === 'outline'
                                  ? {
                                      border: `1px solid ${sc.accent}`,
                                      color: sc.accent,
                                      backgroundColor: 'transparent',
                                    }
                                  : { backgroundColor: sc.accent, color: accentFg }
                              }
                            >
                              {t('studio.swatchButtonSample')}
                            </span>
                          </div>
                        </div>

                        <K.TextField
                          label={t('studio.schemeName')}
                          value={sc.name}
                          onValue={(v) =>
                            setAppCfg((c) =>
                              c
                                ? {
                                    ...c,
                                    color_schemes: c.color_schemes.map((item, i) =>
                                      i === idx ? { ...item, name: v } : item,
                                    ),
                                  }
                                : c,
                            )
                          }
                        />

                        <div className="grid grid-cols-3 gap-2">
                          {(
                            [
                              ['background', t('studio.colorBg')],
                              ['text', t('studio.colorText')],
                              ['accent', t('studio.colorAccent')],
                            ] as const
                          ).map(([field, lbl]) => (
                            <div key={field} className="space-y-1 text-xs text-muted-foreground">
                              <span className="block">{lbl}</span>
                              <div className="flex items-center gap-1 rounded-md border border-border bg-background px-2 py-1">
                                <input
                                  type="color"
                                  aria-label={lbl}
                                  value={/^#[0-9a-f]{6}$/i.test(sc[field]) ? sc[field] : '#000000'}
                                  onChange={(e) => {
                                    const nextVal = e.target.value;
                                    setManualSchemeIdx(idx);
                                    setAppCfg((c) =>
                                      c
                                        ? {
                                            ...c,
                                            active_scheme_index: idx,
                                            color_schemes: c.color_schemes.map((item, i) =>
                                              i === idx ? { ...item, [field]: nextVal } : item,
                                            ),
                                          }
                                        : c,
                                    );
                                  }}
                                  className="h-5 w-5 shrink-0 cursor-pointer border-0 bg-transparent p-0"
                                />
                                <input
                                  type="text"
                                  value={sc[field]}
                                  onChange={(e) => {
                                    const nextVal = e.target.value;
                                    setManualSchemeIdx(idx);
                                    setAppCfg((c) =>
                                      c
                                        ? {
                                            ...c,
                                            active_scheme_index: idx,
                                            color_schemes: c.color_schemes.map((item, i) =>
                                              i === idx ? { ...item, [field]: nextVal } : item,
                                            ),
                                          }
                                        : c,
                                    );
                                  }}
                                  className="w-full min-w-0 bg-transparent font-mono text-xs text-foreground focus:outline-none"
                                />
                              </div>
                            </div>
                          ))}
                        </div>

                        {/* WCAG 2.1 Contrast Readout */}
                        <div className="flex flex-wrap gap-2 text-xs">
                          <K.Badge variant={textCr >= 4.5 ? 'success' : 'destructive'}>
                            {t('studio.wcagText')}: {textCr.toFixed(2)}:1
                          </K.Badge>
                          <K.Badge variant={accentCr >= 3.0 ? 'success' : 'destructive'}>
                            {t('studio.wcagAccent')}: {accentCr.toFixed(2)}:1
                          </K.Badge>
                        </div>
                      </div>
                    );
                  })}
                </div>

                {appCfg.color_schemes.length < 4 && (
                  <K.Button
                    size="sm"
                    variant="outline"
                    icon={I.Plus}
                    className="w-full"
                    onClick={() => {
                      setSchemeKeys((ks) => [...ks, nextUid('sc')]);
                      setAppCfg((c) =>
                        c
                          ? {
                              ...c,
                              color_schemes: [
                                ...c.color_schemes,
                                {
                                  name: t('studio.schemeDefaultName', {
                                    index: c.color_schemes.length + 1,
                                  }),
                                  background: '#f8fafc',
                                  text: '#0f172a',
                                  accent: '#2563eb',
                                },
                              ],
                            }
                          : c,
                      );
                    }}
                  >
                    {t('studio.addScheme')}
                  </K.Button>
                )}
              </div>

              {/* 2. Typography & Shape */}
              <div className="space-y-3 border-t border-border pt-4">
                <h3 className="text-xs font-semibold text-foreground">{t('studio.typoShape')}</h3>
                <div className="space-y-2">
                  <div className="flex items-end gap-2">
                    <div className="min-w-0 flex-1">
                      <K.TextField
                        label={t('studio.headingFont')}
                        placeholder="System default"
                        value={appCfg.typography.heading_font || ''}
                        onValue={(v) =>
                          setAppCfg((c) =>
                            c ? { ...c, typography: { ...c.typography, heading_font: v } } : c,
                          )
                        }
                      />
                    </div>
                    <K.Button
                      size="icon-sm"
                      variant="outline"
                      icon={I.ImagePlus}
                      label={t('studio.pickAsset')}
                      onClick={() => setAssetPicker({ kind: 'heading_font' })}
                    />
                  </div>
                  <div className="flex items-end gap-2">
                    <div className="min-w-0 flex-1">
                      <K.TextField
                        label={t('studio.bodyFont')}
                        placeholder="System default"
                        value={appCfg.typography.body_font || ''}
                        onValue={(v) =>
                          setAppCfg((c) =>
                            c ? { ...c, typography: { ...c.typography, body_font: v } } : c,
                          )
                        }
                      />
                    </div>
                    <K.Button
                      size="icon-sm"
                      variant="outline"
                      icon={I.ImagePlus}
                      label={t('studio.pickAsset')}
                      onClick={() => setAssetPicker({ kind: 'body_font' })}
                    />
                  </div>
                </div>
                <div className="grid grid-cols-2 gap-2">
                  <K.Field label={t('studio.radius')}>
                    <K.SelectField
                      value={appCfg.typography.radius}
                      onChange={(v) =>
                        setAppCfg((c) =>
                          c
                            ? {
                                ...c,
                                typography: {
                                  ...c.typography,
                                  radius: v as T.SiteAppearanceTypography['radius'],
                                },
                              }
                            : c,
                        )
                      }
                      options={[
                        ['small', t('studio.optSmall')],
                        ['standard', t('studio.optStandard')],
                        ['large', t('studio.optLarge')],
                      ]}
                    />
                  </K.Field>
                  <K.Field label={t('studio.buttonStyle')}>
                    <K.SelectField
                      value={appCfg.typography.button_style}
                      onChange={(v) =>
                        setAppCfg((c) =>
                          c
                            ? {
                                ...c,
                                typography: {
                                  ...c.typography,
                                  button_style: v as 'solid' | 'outline',
                                },
                              }
                            : c,
                        )
                      }
                      options={[
                        ['solid', t('studio.optSolid')],
                        ['outline', t('studio.optOutline')],
                      ]}
                    />
                  </K.Field>
                  <K.Field label={t('studio.shadow')}>
                    <K.SelectField
                      value={appCfg.typography.shadow}
                      onChange={(v) =>
                        setAppCfg((c) =>
                          c
                            ? {
                                ...c,
                                typography: {
                                  ...c.typography,
                                  shadow: v as T.SiteAppearanceTypography['shadow'],
                                },
                              }
                            : c,
                        )
                      }
                      options={[
                        ['none', t('studio.optNone')],
                        ['soft', t('studio.optSoft')],
                        ['standard', t('studio.optStandard')],
                        ['elevated', t('studio.optElevated')],
                      ]}
                    />
                  </K.Field>
                  <K.Field label={t('studio.borderScope')}>
                    <K.SelectField
                      value={appCfg.typography.border_scope || 'overlays'}
                      onChange={(v) =>
                        setAppCfg((c) =>
                          c
                            ? {
                                ...c,
                                typography: {
                                  ...c.typography,
                                  border_scope: v as T.SiteAppearanceTypography['border_scope'],
                                },
                              }
                            : c,
                        )
                      }
                      options={[
                        ['none', t('studio.optBorderNone')],
                        ['overlays', t('studio.optBorderOverlays')],
                        ['all', t('studio.optBorderAll')],
                      ]}
                    />
                  </K.Field>
                  <K.Field label={t('studio.density')}>
                    <K.SelectField
                      value={appCfg.typography.density}
                      onChange={(v) =>
                        setAppCfg((c) =>
                          c
                            ? {
                                ...c,
                                typography: {
                                  ...c.typography,
                                  density: v as T.SiteAppearanceTypography['density'],
                                },
                              }
                            : c,
                        )
                      }
                      options={[
                        ['compact', t('studio.optCompact')],
                        ['standard', t('studio.optStandard')],
                        ['comfortable', t('studio.optComfortable')],
                      ]}
                    />
                  </K.Field>
                </div>
              </div>

              {/* 3. Login & Register Page Appearance */}
              <div className="space-y-3 border-t border-border pt-4">
                <h3 className="text-xs font-semibold text-foreground">
                  {t('studio.authAppearance')}
                </h3>
                <K.Field label={t('studio.authLayout')}>
                  <K.SelectField
                    value={appCfg.auth_page.layout}
                    onChange={(v) => {
                      setPreviewSurface('auth');
                      setAppCfg((c) =>
                        c
                          ? {
                              ...c,
                              auth_page: {
                                ...c.auth_page,
                                layout: v as T.AuthPageAppearance['layout'],
                              },
                            }
                          : c,
                      );
                    }}
                    options={[
                      ['centered', t('studio.optCentered')],
                      ['split', t('studio.optSplit')],
                      ['fullscreen', t('studio.optFullscreen')],
                    ]}
                  />
                </K.Field>

                {/* Auth Background Images List + Asset Picker */}
                <div className="space-y-2">
                  <div className="flex items-center justify-between text-xs text-muted-foreground">
                    <span>{t('studio.authBgImages')}</span>
                    <K.Button
                      size="sm"
                      variant="ghost"
                      icon={I.ImagePlus}
                      onClick={() => setAssetPicker({ kind: 'auth_bg_image' })}
                    >
                      {t('studio.pickAsset')}
                    </K.Button>
                  </div>
                  {(appCfg.auth_page.background_images ?? []).length > 0 && (
                    <div className="divide-y divide-border border-y border-border">
                      {(appCfg.auth_page.background_images ?? []).map((imgUrl, bi) => (
                        <div key={imgUrl} className="flex items-center gap-2 py-2 text-xs">
                          <span className="min-w-0 flex-1 truncate font-mono">{imgUrl}</span>
                          <K.Button
                            size="icon-sm"
                            variant="ghost"
                            icon={I.Trash2}
                            label={t('common.delete')}
                            onClick={() =>
                              setAppCfg((c) =>
                                c
                                  ? {
                                      ...c,
                                      auth_page: {
                                        ...c.auth_page,
                                        background_images: (
                                          c.auth_page.background_images ?? []
                                        ).filter((_, i) => i !== bi),
                                      },
                                    }
                                  : c,
                              )
                            }
                          />
                        </div>
                      ))}
                    </div>
                  )}
                  <div className="flex items-center gap-2">
                    <K.Input
                      placeholder="https://... or /api/v1/site-assets/..."
                      value={newBgImg}
                      onChange={(e) => setNewBgImg(e.target.value)}
                      className="h-8 flex-1 text-xs"
                    />
                    <K.Button
                      size="sm"
                      variant="outline"
                      disabled={!newBgImg.trim()}
                      onClick={() => {
                        const u = newBgImg.trim();
                        if (!u) return;
                        setPreviewSurface('auth');
                        setAppCfg((c) => {
                          if (!c) return c;
                          const cur = c.auth_page.background_images ?? [];
                          if (cur.includes(u)) return c;
                          return {
                            ...c,
                            auth_page: {
                              ...c.auth_page,
                              background_images: [...cur, u],
                            },
                          };
                        });
                        setNewBgImg('');
                      }}
                    >
                      {t('studio.addBgImage')}
                    </K.Button>
                  </div>
                </div>

                <div className="flex items-end gap-2">
                  <div className="min-w-0 flex-1">
                    <K.TextField
                      label={t('studio.authBgVideo')}
                      value={appCfg.auth_page.background_video}
                      onValue={(v) => {
                        setPreviewSurface('auth');
                        setAppCfg((c) =>
                          c ? { ...c, auth_page: { ...c.auth_page, background_video: v } } : c,
                        );
                      }}
                    />
                  </div>
                  <K.Button
                    size="icon-sm"
                    variant="outline"
                    icon={I.ImagePlus}
                    label={t('studio.pickAsset')}
                    onClick={() => setAssetPicker({ kind: 'auth_bg_video' })}
                  />
                </div>
                <div className="flex items-center justify-between text-xs text-foreground">
                  <label htmlFor="studio-effect-layer">{t('studio.effectLayer')}</label>
                  <K.Switch
                    id="studio-effect-layer"
                    checked={appCfg.auth_page.effect_layer}
                    onCheckedChange={(v) => {
                      setPreviewSurface('auth');
                      setAppCfg((c) =>
                        c ? { ...c, auth_page: { ...c.auth_page, effect_layer: v } } : c,
                      );
                    }}
                  />
                </div>
              </div>

              {/* 4. Site Mode, Admin Density & Footer Text (SSOT absorbed from legacy Settings -> Appearance) */}
              <div className="space-y-3 border-t border-border pt-4">
                <h3 className="text-xs font-semibold text-foreground">
                  {t('studio.modeAndDensity')}
                </h3>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <K.Field label={t('admin.settingsAdmin.defaultColorMode')}>
                    <K.SelectField
                      value={defaultColorMode}
                      onChange={(v) => {
                        const nextMode = v as T.ThemeMode;
                        setDefaultColorMode(nextMode);
                        setManualSchemeIdx(null);
                        setPreviewThemeOverride(
                          resolveThemeModeIsDark(nextMode) ? 'dark' : 'light',
                        );
                      }}
                      options={[
                        ['dark', t('admin.settingsAdmin.colorDark')],
                        ['light', t('admin.settingsAdmin.colorLight')],
                        ['system', t('admin.settingsAdmin.colorSystem')],
                      ]}
                    />
                  </K.Field>
                  <K.Field label={t('admin.settingsAdmin.adminStyle')}>
                    <K.SelectField
                      value={adminStyle}
                      onChange={(v) => setAdminStyle(v === 'compact' ? 'compact' : 'comfortable')}
                      options={[
                        ['comfortable', t('admin.settingsAdmin.adminStyleComfortable')],
                        ['compact', t('admin.settingsAdmin.adminStyleCompact')],
                      ]}
                    />
                  </K.Field>
                </div>
                <K.TextField
                  id="studio-footer-text"
                  label={t('admin.settingsAdmin.customFooterText')}
                  value={footerText}
                  onValue={setFooterText}
                />
              </div>

              {/* 5. Integrated OMI Footer & QR Designer */}
              <div className="space-y-3 border-t border-border pt-4">
                <h3 className="text-xs font-semibold text-foreground">{t('studio.footerQr')}</h3>
                <FooterDesignerPanel
                  hideTitle
                  value={footerConfig}
                  siteUrl={configs?.site?.url}
                  onChange={setFooterConfig}
                />
              </div>

              <div className="space-y-2 border-t border-border pt-4">
                <div className="gap-bridge-row flex items-center gap-2">
                  <K.Button
                    size="sm"
                    variant="outline"
                    icon={I.Download}
                    className="flex-1"
                    onClick={handleExportJson}
                  >
                    {t('studio.exportJson')}
                  </K.Button>
                  <K.Button
                    size="sm"
                    variant="outline"
                    icon={I.Upload}
                    className="flex-1"
                    onClick={() => setImportOpen(true)}
                  >
                    {t('studio.importJson')}
                  </K.Button>
                </div>
                <div className="gap-bridge-row flex items-center gap-2">
                  <K.Button
                    size="sm"
                    className="flex-1"
                    icon={I.Save}
                    loading={mut.isPending}
                    onClick={saveAppearanceOnly}
                  >
                    {t('common.save')}
                  </K.Button>
                  <K.Button
                    size="sm"
                    variant="outline"
                    icon={I.RotateCcw}
                    onClick={() =>
                      mut.fire(
                        () => api.post<T.SiteAppearanceConfig>('/api/v1/admin/appearance/reset'),
                        t('studio.resetSuccess'),
                        (d) => {
                          setAppCfg(d);
                          setSchemeKeys(d.color_schemes.map(() => nextUid('sc')));
                          setManualSchemeIdx(null);
                          setPreviewThemeOverride('auto');
                        },
                      )
                    }
                  >
                    {t('studio.resetDefault')}
                  </K.Button>
                </div>
              </div>
            </div>
          )}

          {tab === 'assets' && (
            <div className="flex min-h-0 flex-1 flex-col p-4">
              <div className="mb-3 flex items-center justify-between gap-2">
                <K.SelectField
                  value={assetCat || '__all__'}
                  onChange={(v) => setAssetCat(v === '__all__' ? '' : v)}
                  options={[
                    ['__all__', t('common.all')],
                    ['logo', 'Logo'],
                    ['background', 'Background'],
                    ['video', 'Video'],
                    ['font', 'Font'],
                    ['icon', 'Icon'],
                    ['image', 'Image'],
                  ]}
                  className="h-8 text-xs"
                />
                <label className={K.btnClass('default', 'sm', 'cursor-pointer shrink-0')}>
                  <I.Upload className="h-4 w-4" />
                  <span>{t('portal.nav.upload')}</span>
                  <input
                    type="file"
                    className="hidden"
                    onChange={(e) => void handleAssetUpload(e)}
                  />
                </label>
              </div>
              <div className="min-h-0 flex-1 divide-y divide-border overflow-y-auto border-t border-border">
                {(assetsQ.data ?? []).map((a) => (
                  <div key={a.id} className="flex items-center justify-between gap-2 py-2 text-xs">
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-medium text-foreground">{a.name}</p>
                      <p className="text-muted-foreground tabular-nums">
                        {a.category} · {formatBytes(a.size_bytes)}
                      </p>
                    </div>
                    <div className="gap-bridge-row flex items-center gap-1">
                      <K.CopyButton
                        value={a.url}
                        size="icon-sm"
                        variant="ghost"
                        label={t('studio.copyUrl')}
                      />
                      <K.Button
                        size="icon-sm"
                        variant="ghost"
                        icon={I.Trash2}
                        label={t('common.delete')}
                        onClick={() =>
                          mut.fire(
                            () => api.delete(`/api/v1/admin/site-assets/${a.id}`),
                            t('common.deletedSuccess'),
                            () => void qc.invalidateQueries({ queryKey: ['admin', 'site-assets'] }),
                          )
                        }
                      />
                    </div>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>

        {/* Right Live Responsive Whole-Site Preview Canvas */}
        <section className="relative flex min-w-0 flex-1 flex-col overflow-hidden bg-subtle/60">
          {/* Compact Preview Chrome Bar: Page vs Auth + Route URL + Light/Dark Preview Toggle */}
          <div
            data-studio-preview-bar="true"
            className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border bg-card/85 px-4 py-2 text-xs"
          >
            <div className="inline-flex items-center divide-x divide-border overflow-hidden rounded-button border border-border [background-clip:padding-box]">
              {(
                [
                  ['page', t('studio.previewSurfacePage')],
                  ['auth', t('studio.previewSurfaceAuth')],
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => setPreviewSurface(mode)}
                  className={cn(
                    'hit-target text-box-trim h-8 px-3 text-xs font-medium transition-[background-color,color] duration-150 ease-snappy',
                    previewSurface === mode
                      ? 'bg-muted text-foreground'
                      : 'bg-transparent text-muted-foreground hover:bg-subtle hover:text-foreground',
                  )}
                >
                  {label}
                </button>
              ))}
            </div>

            <div className="hidden items-center gap-2 rounded-inset-1 border border-border bg-subtle px-3 py-1 text-xs text-muted-foreground tabular-nums sm:flex">
              <span className="font-mono">{previewSurface === 'auth' ? '/login' : publicHref}</span>
              <span>·</span>
              <span>
                {viewport === 'mobile' ? '390px' : viewport === 'tablet' ? '768px' : 'Desktop 100%'}
              </span>
              <span>·</span>
              <span>
                {previewScheme?.name ??
                  t(previewIsDark ? 'studio.presets.defaultDark' : 'studio.presets.defaultLight')}
              </span>
            </div>

            <button
              type="button"
              data-preview-theme-toggle="true"
              onClick={() => {
                setManualSchemeIdx(null);
                setPreviewThemeOverride(previewIsDark ? 'light' : 'dark');
              }}
              className="hit-target text-box-trim inline-flex items-center gap-2 rounded-inset-1 border border-border bg-subtle px-3 py-1 text-xs font-medium text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98]"
            >
              <K.MorphIcon swapped={previewIsDark} a={I.Sun} b={I.Moon} />
              <span>
                {t(previewIsDark ? 'studio.previewThemeDark' : 'studio.previewThemeLight')}
              </span>
            </button>
          </div>

          <div className="flex min-h-0 flex-1 flex-col items-center overflow-auto p-4 sm:p-6">
            {previewFontCss && <style>{previewFontCss}</style>}
            <div
              data-studio-preview-frame="true"
              data-preview-theme={previewIsDark ? 'dark' : 'light'}
              data-omi-radius={appCfg?.typography.radius}
              data-omi-shadow={appCfg?.typography.shadow}
              data-omi-density={appCfg?.typography.density}
              data-omi-btn={appCfg?.typography.button_style}
              data-omi-border={appCfg?.typography.border_scope}
              className="flex min-h-full w-full shrink-0 flex-col overflow-hidden rounded-card border border-border bg-background transition-colors duration-150"
              style={{
                maxWidth:
                  viewport === 'mobile' ? '390px' : viewport === 'tablet' ? '768px' : '100%',
                ...previewStyle,
              }}
            >
              {previewSurface === 'auth' ? (
                <StudioAuthPagePreview
                  siteName={previewSiteName}
                  subtitle={previewSiteSubtitle}
                  logoSrc={previewLogoSrc}
                  authPage={appCfg?.auth_page}
                  previewIsDark={previewIsDark}
                  viewport={viewport}
                />
              ) : (
                <>
                  <StudioSiteHeaderPreview
                    siteName={previewSiteName}
                    logoSrc={previewLogoSrc}
                    viewport={viewport}
                    navItems={previewNavItems}
                    primaryLabel={t('common.register')}
                    secondaryLabel={t('common.login')}
                  />
                  <div className="flex-1">
                    {blocks.length > 0 ? (
                      <BlockPageRenderer
                        blocks={blocks}
                        schemes={appCfg?.color_schemes}
                        selectedId={selectedBlockId}
                        onSelectBlock={setSelectedBlockId}
                        previewMode
                        previewViewport={viewport}
                      />
                    ) : slug === 'home' ? (
                      <StudioDefaultHomePreview
                        siteName={previewSiteName}
                        subtitle={previewSiteSubtitle}
                        previewIsDark={previewIsDark}
                        viewport={viewport}
                        onAddBlock={() => setAddBlockOpen(true)}
                        onOpenTemplates={() => setTplOpen(true)}
                      />
                    ) : slug === 'pricing' ? (
                      <StudioDefaultPricingPreview
                        viewport={viewport}
                        onAddBlock={() => setAddBlockOpen(true)}
                        onOpenTemplates={() => setTplOpen(true)}
                      />
                    ) : (
                      <div className="flex h-80 flex-col items-center justify-center gap-3 p-8 text-center">
                        <I.LayoutGrid className="h-10 w-10 text-muted-foreground" />
                        <p className="text-sm font-medium">{t('studio.emptyCanvas')}</p>
                        <div className="gap-bridge-row flex gap-2">
                          <K.Button size="sm" icon={I.Plus} onClick={() => setAddBlockOpen(true)}>
                            {t('studio.addBlock')}
                          </K.Button>
                          <K.Button
                            size="sm"
                            variant="outline"
                            icon={I.LayoutGrid}
                            onClick={() => setTplOpen(true)}
                          >
                            {t('studio.templates')}
                          </K.Button>
                        </div>
                      </div>
                    )}
                  </div>
                  <div
                    data-preview-footer="true"
                    className="pointer-events-none shrink-0 select-none"
                  >
                    <PortalFooter
                      configs={previewFooterConfigs}
                      siteName={previewSiteName}
                      logoSrc={previewLogoSrc}
                      allowExplore={configs?.auth?.allow_public_explore !== false}
                      compactOnly={slug !== 'home'}
                      stageMode={slug === 'home' || slug === 'pricing'}
                      footerPages={previewFooterPages}
                      onOpenFeedback={noopFeedback}
                    />
                  </div>
                </>
              )}
            </div>
          </div>
        </section>
      </div>

      {/* Create Custom Block Page Modal */}
      <K.Modal
        open={newPageOpen}
        onOpenChange={setNewPageOpen}
        title={t('studio.createCustomPageTitle')}
        className="w-[calc(100%-2rem)] max-w-md"
      >
        <form onSubmit={handleCreateCustomPage} className="space-y-4">
          <K.TextField
            label={t('studio.customSlug')}
            placeholder="about-us"
            required
            value={newPageSlug}
            onValue={(v) => setNewPageSlug(v.toLowerCase().replace(/[^a-z0-9_-]/g, ''))}
          />
          <K.TextField
            label={t('studio.customPageTitle')}
            placeholder="About Us"
            value={newPageTitle}
            onValue={setNewPageTitle}
          />
          <div className="gap-bridge-row flex justify-end gap-2">
            <K.Button type="button" variant="outline" onClick={() => setNewPageOpen(false)}>
              {t('common.cancel')}
            </K.Button>
            <K.Button type="submit" loading={mut.isPending} disabled={!newPageSlug.trim()}>
              {t('common.create')}
            </K.Button>
          </div>
        </form>
      </K.Modal>

      {/* Import Appearance JSON Modal */}
      <K.Modal
        open={importOpen}
        onOpenChange={setImportOpen}
        title={t('studio.importModalTitle')}
        className="w-[calc(100%-2rem)] max-w-xl"
      >
        <div className="space-y-4">
          <div className="flex items-center justify-between gap-2">
            <label className={K.btnClass('outline', 'sm', 'cursor-pointer')}>
              <I.Upload className="h-4 w-4" />
              <span>{t('studio.importFromFile')}</span>
              <input
                type="file"
                accept="application/json,.json"
                className="hidden"
                onChange={(e) => void handleImportFile(e)}
              />
            </label>
          </div>
          <K.TextField
            label="JSON"
            multiline
            rows={10}
            placeholder={t('studio.importJsonPlaceholder')}
            value={importRaw}
            onValue={setImportRaw}
          />
          <div className="flex justify-end gap-2">
            <K.Button variant="outline" onClick={() => setImportOpen(false)}>
              {t('common.cancel')}
            </K.Button>
            <K.Button disabled={!importRaw.trim()} onClick={handleApplyImport}>
              {t('studio.importApply')}
            </K.Button>
          </div>
        </div>
      </K.Modal>

      {/* Add Block Catalog Modal */}
      <K.Modal
        open={addBlockOpen}
        onOpenChange={setAddBlockOpen}
        title={t('studio.addBlock')}
        className="w-[calc(100%-2rem)] max-w-2xl"
      >
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
          {blockCatalog.map((item) => (
            <button
              key={item.type}
              type="button"
              onClick={() => addBlock(item.type, item.defaultProps)}
              className="stagger-item hit-target flex flex-col items-start gap-1 rounded-inset-1 border border-border bg-subtle/40 p-3 text-left transition-[background-color,border-color,transform] duration-150 ease-snappy hover:border-border-strong hover:bg-muted active:scale-[0.98]"
            >
              <span className="text-box-trim text-sm font-medium text-foreground">
                {t(`studio.blocks.${item.type}`, { defaultValue: item.type })}
              </span>
              <span className="font-mono text-xs text-muted-foreground">{item.type}</span>
            </button>
          ))}
        </div>
      </K.Modal>

      {/* Site Asset Picker Modal */}
      <K.Modal
        open={Boolean(assetPicker)}
        onOpenChange={(o) => !o && setAssetPicker(null)}
        title={t('studio.pickAsset')}
        className="w-[calc(100%-2rem)] max-w-lg"
        closeBtn
      >
        <div className="max-h-80 space-y-2 overflow-y-auto text-xs">
          {(assetsQ.data ?? []).length === 0 ? (
            <p className="py-8 text-center text-muted-foreground">{t('common.noData')}</p>
          ) : (
            (assetsQ.data ?? []).map((a) => (
              <button
                key={a.id}
                type="button"
                onClick={() => applyPickedAsset(a.url)}
                className="stagger-item hit-target flex w-full items-center justify-between gap-3 rounded-inset-1 border border-border bg-subtle/40 px-3 py-2 text-left transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98]"
              >
                <div className="min-w-0">
                  <p className="truncate font-medium text-foreground">{a.name}</p>
                  <p className="font-mono text-muted-foreground tabular-nums">
                    {a.category} · {formatBytes(a.size_bytes)}
                  </p>
                </div>
                <K.Badge variant="outline">{a.category}</K.Badge>
              </button>
            ))
          )}
        </div>
      </K.Modal>

      {/* 5 Page Templates Modal */}
      <K.Modal
        open={tplOpen}
        onOpenChange={setTplOpen}
        title={t('studio.templates')}
        className="w-[calc(100%-2rem)] max-w-2xl"
      >
        <div className="space-y-4">
          <div className="flex items-center gap-2 border-b border-border pb-3 text-xs text-foreground">
            <K.Switch
              id="studio-apply-global-style"
              checked={applyGlobalStyle}
              onCheckedChange={setApplyGlobalStyle}
            />
            <label htmlFor="studio-apply-global-style">{t('studio.applyGlobalStyle')}</label>
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            {(tplsQ.data ?? []).map((tpl) => (
              <div
                key={tpl.id}
                className="flex flex-col justify-between space-y-3 rounded-lg border border-border bg-card p-4"
              >
                <div className="space-y-1">
                  <h4 className="text-sm font-semibold text-foreground">{tpl.name}</h4>
                  <p className="text-xs text-muted-foreground">{tpl.description}</p>
                </div>
                <K.Button
                  size="sm"
                  variant="outline"
                  loading={mut.isPending}
                  onClick={() =>
                    mut.fire(
                      () =>
                        api.post<T.PageLayoutItem>(
                          `/api/v1/admin/layouts/${encodeURIComponent(slug)}/apply-template`,
                          {
                            template_id: tpl.id,
                            apply_global_style: applyGlobalStyle,
                          },
                        ),
                      t('studio.templateApplied'),
                      () => {
                        setTplOpen(false);
                        void qc.invalidateQueries({ queryKey: ['admin', 'layout', slug] });
                        if (applyGlobalStyle) {
                          void qc.invalidateQueries({ queryKey: ['admin', 'appearance'] });
                        }
                      },
                    )
                  }
                >
                  {t('studio.useTemplate')}
                </K.Button>
              </div>
            ))}
          </div>
        </div>
      </K.Modal>

      {/* External Navigation Links Modal (losslessly absorbed from legacy /admin/pages) */}
      <K.Modal
        open={extLinksOpen}
        onOpenChange={setExtLinksOpen}
        title={t('studio.navLinksTitle')}
        className="w-[calc(100%-2rem)] max-w-2xl"
        closeBtn
      >
        <div className="space-y-4">
          <div className="grid grid-cols-1 gap-3 border-b border-border pb-4 sm:grid-cols-2">
            <K.TextField
              id="ext-link-name"
              label={t('admin.pagesAdmin.name')}
              required
              placeholder="Docs"
              value={extLinkDraft.name}
              onValue={(v) => setExtLinkDraft((d) => ({ ...d, name: v }))}
            />
            <K.TextField
              id="ext-link-slug"
              label={t('admin.pagesAdmin.slug')}
              required
              placeholder="docs-link"
              className="font-mono"
              value={extLinkDraft.slug}
              onValue={(v) => setExtLinkDraft((d) => ({ ...d, slug: v }))}
            />
            <div className="sm:col-span-2">
              <K.TextField
                id="ext-link-url"
                label={t('admin.pagesAdmin.externalUrl')}
                required
                placeholder="https://docs.example.com"
                className="font-mono"
                value={extLinkDraft.url}
                onValue={(v) => setExtLinkDraft((d) => ({ ...d, url: v }))}
              />
            </div>
            <K.TextField
              id="ext-link-group"
              label={t('admin.pagesAdmin.footerGroup')}
              value={extLinkDraft.footer_group}
              onValue={(v) => setExtLinkDraft((d) => ({ ...d, footer_group: v }))}
            />
            <K.TextField
              id="ext-link-order"
              label={t('admin.pagesAdmin.sortOrder')}
              type="number"
              value={String(extLinkDraft.sort_order)}
              onValue={(v) => setExtLinkDraft((d) => ({ ...d, sort_order: Number(v) || 0 }))}
            />
            <K.SwitchRow
              id="ext-link-nav"
              label={t('admin.pagesAdmin.showInNav')}
              checked={extLinkDraft.show_in_nav}
              onChange={(v) => setExtLinkDraft((d) => ({ ...d, show_in_nav: v }))}
            />
            <K.SwitchRow
              id="ext-link-footer"
              label={t('admin.pagesAdmin.showInFooter')}
              checked={extLinkDraft.show_in_footer}
              onChange={(v) => setExtLinkDraft((d) => ({ ...d, show_in_footer: v }))}
            />
            <div className="flex items-center justify-end gap-2 sm:col-span-2">
              {extLinkDraft.id && (
                <K.Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    setExtLinkDraft({
                      id: '',
                      name: '',
                      slug: '',
                      url: '',
                      show_in_nav: true,
                      show_in_footer: true,
                      footer_group: '',
                      sort_order: 0,
                    })
                  }
                >
                  {t('common.cancel')}
                </K.Button>
              )}
              <K.Button
                size="sm"
                icon={<K.MorphIcon swapped={Boolean(extLinkDraft.id)} a={I.Plus} b={I.Save} />}
                loading={mut.isPending}
                disabled={
                  !extLinkDraft.name.trim() || !extLinkDraft.slug.trim() || !extLinkDraft.url.trim()
                }
                onClick={() => {
                  const body = {
                    type: 'external',
                    slug: extLinkDraft.slug.trim().toLowerCase(),
                    name: extLinkDraft.name.trim(),
                    title: extLinkDraft.name.trim(),
                    url: extLinkDraft.url.trim(),
                    content: '',
                    is_show: true,
                    show_in_nav: extLinkDraft.show_in_nav,
                    show_in_footer: extLinkDraft.show_in_footer,
                    footer_group: extLinkDraft.footer_group.trim(),
                    sort_order: extLinkDraft.sort_order,
                  };
                  const editId = extLinkDraft.id;
                  mut.fire(
                    () =>
                      editId
                        ? api.put(`/api/v1/admin/pages/${editId}`, body)
                        : api.post('/api/v1/admin/pages', body),
                    t('common.savedSuccess'),
                    () => {
                      setExtLinkDraft({
                        id: '',
                        name: '',
                        slug: '',
                        url: '',
                        show_in_nav: true,
                        show_in_footer: true,
                        footer_group: '',
                        sort_order: 0,
                      });
                      void qc.invalidateQueries({ queryKey: ['admin', 'pages', 'studio-nav'] });
                      void qc.invalidateQueries({ queryKey: ['public', 'pages'] });
                    },
                  );
                }}
              >
                {extLinkDraft.id ? t('common.save') : t('common.add')}
              </K.Button>
            </div>
          </div>

          <div className="divide-y divide-border text-xs">
            {(extLinksQ.data ?? []).length === 0 ? (
              <p className="py-6 text-center text-muted-foreground">{t('common.noData')}</p>
            ) : (
              (extLinksQ.data ?? []).map((pg) => (
                <div
                  key={pg.id}
                  className="flex flex-wrap items-center justify-between gap-2 px-4 py-3"
                >
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium text-foreground">{pg.name}</span>
                      <K.Badge variant="outline">{pg.type}</K.Badge>
                      {pg.show_in_nav && (
                        <K.Badge variant="secondary">{t('admin.pagesAdmin.placeNav')}</K.Badge>
                      )}
                      {pg.show_in_footer !== false && (
                        <K.Badge variant="secondary">{t('admin.pagesAdmin.placeFooter')}</K.Badge>
                      )}
                    </div>
                    <p className="truncate font-mono text-muted-foreground">
                      {pg.type === 'external' ? pg.url : `/p/${pg.slug}`}
                    </p>
                  </div>
                  <div className="flex items-center gap-1">
                    {pg.type === 'external' && (
                      <K.Button
                        size="icon-sm"
                        variant="ghost"
                        icon={I.Pencil}
                        label={t('common.edit')}
                        onClick={() =>
                          setExtLinkDraft({
                            id: pg.id,
                            name: pg.name,
                            slug: pg.slug,
                            url: pg.url ?? '',
                            show_in_nav: pg.show_in_nav === true,
                            show_in_footer: pg.show_in_footer !== false,
                            footer_group: pg.footer_group ?? '',
                            sort_order: pg.sort_order ?? 0,
                          })
                        }
                      />
                    )}
                    <K.Button
                      size="icon-sm"
                      variant="ghost"
                      icon={I.Trash2}
                      label={t('common.delete')}
                      className="text-destructive"
                      onClick={() =>
                        mut.confirm(
                          t('admin.pagesAdmin.deleteConfirm', { name: pg.name }),
                          () => api.delete(`/api/v1/admin/pages/${pg.id}`),
                          t('common.deletedSuccess'),
                          () => {
                            void qc.invalidateQueries({
                              queryKey: ['admin', 'pages', 'studio-nav'],
                            });
                            void qc.invalidateQueries({ queryKey: ['public', 'pages'] });
                          },
                        )
                      }
                    />
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      </K.Modal>

      {/* Publish Revision History & Rollback Modal */}
      <K.Modal
        open={revOpen}
        onOpenChange={setRevOpen}
        title={t('studio.revisions')}
        className="w-[calc(100%-2rem)] max-w-lg"
      >
        <div className="divide-y divide-border">
          {(revsQ.data ?? []).length === 0 ? (
            <p className="py-8 text-center text-xs text-muted-foreground">{t('common.noData')}</p>
          ) : (
            (revsQ.data ?? []).map((rev) => (
              <div
                key={rev.id}
                className="stagger-item flex items-center justify-between gap-3 py-3 text-xs first:pt-0 last:pb-0"
              >
                <div className="space-y-1">
                  <div className="flex items-center gap-2">
                    <K.Badge variant="outline" className="font-mono tabular-nums">
                      v{rev.version}
                    </K.Badge>
                    <span className="font-medium text-foreground">{rev.note || 'Published'}</span>
                  </div>
                  <p className="text-muted-foreground tabular-nums">
                    {formatDateTime(rev.created_at, i18n.language)}
                  </p>
                </div>
                <K.Button
                  size="sm"
                  variant="outline"
                  loading={mut.isPending}
                  onClick={() =>
                    mut.fire(
                      () =>
                        api.post(`/api/v1/admin/layouts/${encodeURIComponent(slug)}/rollback`, {
                          version: rev.version,
                        }),
                      t('studio.rollbackSuccess'),
                      () => {
                        setRevOpen(false);
                        void qc.invalidateQueries({ queryKey: ['admin', 'layout', slug] });
                      },
                    )
                  }
                >
                  {t('studio.rollback')}
                </K.Button>
              </div>
            ))
          )}
        </div>
      </K.Modal>
    </div>
  );
}
