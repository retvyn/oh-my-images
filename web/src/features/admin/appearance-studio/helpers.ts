import type * as React from 'react';
import type * as K from '@/components/ui/kit';
import type * as T from '@/lib/types';
import { isSafeUrl } from '@/lib/utils';

export type StudioTab = 'blocks' | 'appearance' | 'assets';
export type ViewportKind = 'desktop' | 'tablet' | 'mobile';
export type PreviewSurface = 'page' | 'auth';
export type TranslateFn = (key: string) => string;
export type AssetPickerTarget =
  | { kind: 'heading_font' }
  | { kind: 'body_font' }
  | { kind: 'auth_bg_video' }
  | { kind: 'auth_bg_image' }
  | { kind: 'block_prop'; blockId: string; propKey: string }
  | { kind: 'block_style_image'; blockId: string };

export interface AppearanceExportBundle {
  version: 1;
  exported_at: string;
  appearance: T.SiteAppearanceConfig;
  footer_config?: T.FooterConfig;
  layout?: {
    slug: string;
    page_kind?: string;
    title?: string;
    seo_title?: string;
    seo_description?: string;
    seo_keywords?: string;
    og_image?: string;
    blocks: T.PageBlockItem[];
  };
}

export function buildSchemePresets(
  t: TranslateFn,
): Array<{ id: string; label: string; schemes: T.ColorSchemeInput[] }> {
  return [
    {
      id: 'dala-void',
      label: t('studio.presets.dalaVoid'),
      schemes: [
        {
          name: t('studio.presets.defaultLight'),
          background: '#fafafa',
          text: '#171717',
          accent: '#8052ff',
        },
        {
          name: t('studio.presets.dalaVoidDark'),
          background: '#000000',
          text: '#ffffff',
          accent: '#8052ff',
        },
      ],
    },
    {
      id: 'default',
      label: t('studio.presets.default'),
      schemes: [
        {
          name: t('studio.presets.defaultLight'),
          background: '#ffffff',
          text: '#1e1d1b',
          accent: '#0a6c90',
        },
        {
          name: t('studio.presets.defaultDark'),
          background: '#1b1c1b',
          text: '#ecebe7',
          accent: '#5fb4d9',
        },
      ],
    },
    {
      id: 'paper',
      label: t('studio.presets.paper'),
      schemes: [
        {
          name: t('studio.presets.paperLight'),
          background: '#f8f5ef',
          text: '#24201c',
          accent: '#9a5b13',
        },
        {
          name: t('studio.presets.paperDark'),
          background: '#161412',
          text: '#efeae2',
          accent: '#e0a458',
        },
      ],
    },
    {
      id: 'forest',
      label: t('studio.presets.forest'),
      schemes: [
        {
          name: t('studio.presets.forestLight'),
          background: '#f4f8f5',
          text: '#14261c',
          accent: '#1e6f43',
        },
        {
          name: t('studio.presets.forestDark'),
          background: '#0c1611',
          text: '#e5f2ea',
          accent: '#48b878',
        },
      ],
    },
    {
      id: 'night',
      label: t('studio.presets.night'),
      schemes: [
        {
          name: t('studio.presets.nightDark'),
          background: '#0d1117',
          text: '#e6edf3',
          accent: '#58a6ff',
        },
        {
          name: t('studio.presets.nightLight'),
          background: '#ffffff',
          text: '#1f2328',
          accent: '#0969da',
        },
      ],
    },
  ];
}

export function buildBlockCatalog(
  t: TranslateFn,
): Array<{ type: string; defaultProps: Record<string, unknown> }> {
  return [
    {
      type: 'hero',
      defaultProps: {
        layout: 'split',
        title: t('studio.defaults.heroTitle'),
        subtitle: t('studio.defaults.heroSubtitle'),
        showUploadCard: true,
        backgroundUrl: '',
      },
    },
    { type: 'stats_bar', defaultProps: { items: ['photos', 'users', 'storage', 'today'] } },
    {
      type: 'features',
      defaultProps: {
        title: t('studio.defaults.featuresTitle'),
        columns: 3,
        items: [
          {
            icon: 'upload',
            title: t('studio.defaults.featUploadTitle'),
            desc: t('studio.defaults.featUploadDesc'),
          },
          {
            icon: 'link',
            title: t('studio.defaults.featLinkTitle'),
            desc: t('studio.defaults.featLinkDesc'),
          },
          {
            icon: 'shield',
            title: t('studio.defaults.featShieldTitle'),
            desc: t('studio.defaults.featShieldDesc'),
          },
        ],
      },
    },
    {
      type: 'featured_photos',
      defaultProps: { title: t('studio.defaults.featuredPhotosTitle'), limit: 8 },
    },
    {
      type: 'carousel',
      defaultProps: { title: t('studio.defaults.carouselTitle'), autoplay: true, limit: 8 },
    },
    {
      type: 'gallery_showcase',
      defaultProps: { title: t('studio.defaults.galleryShowcaseTitle'), limit: 12 },
    },
    { type: 'popular_tags', defaultProps: { title: t('studio.defaults.popularTagsTitle') } },
    {
      type: 'active_authors',
      defaultProps: { title: t('studio.defaults.activeAuthorsTitle'), limit: 8 },
    },
    { type: 'plans', defaultProps: { title: t('studio.defaults.plansTitle') } },
    {
      type: 'faq',
      defaultProps: {
        title: t('studio.defaults.faqTitle'),
        items: [{ q: t('studio.defaults.faqSampleQ'), a: t('studio.defaults.faqSampleA') }],
      },
    },
    {
      type: 'media_text',
      defaultProps: {
        title: t('studio.defaults.mediaTextTitle'),
        body: t('studio.defaults.mediaTextBody'),
        imageUrl: '',
      },
    },
    { type: 'notice_banner', defaultProps: { text: t('studio.defaults.noticeBannerText') } },
    {
      type: 'cta_banner',
      defaultProps: {
        title: t('studio.defaults.ctaTitle'),
        subtitle: t('studio.defaults.ctaSubtitle'),
        buttonLabel: t('studio.defaults.ctaButton'),
        buttonHref: '/register',
      },
    },
    {
      type: 'custom_markdown',
      defaultProps: { markdown: t('studio.defaults.markdownSample') },
    },
    { type: 'spacer', defaultProps: { size: 'md' } },
  ];
}

export const GRADIENT_PRESETS: ReadonlyArray<{ id: string; labelKey: string; value: string }> = [
  {
    id: 'ocean',
    labelKey: 'studio.gradOcean',
    value: 'linear-gradient(135deg, #e0f2fe 0%, #f0f9ff 50%, #ecfeff 100%)',
  },
  {
    id: 'sunset',
    labelKey: 'studio.gradSunset',
    value: 'linear-gradient(135deg, #fff7ed 0%, #fef2f2 50%, #fdf4ff 100%)',
  },
  {
    id: 'forest',
    labelKey: 'studio.gradForest',
    value: 'linear-gradient(135deg, #ecfdf5 0%, #f0fdf4 50%, #f7fee7 100%)',
  },
  {
    id: 'aurora',
    labelKey: 'studio.gradAurora',
    value: 'linear-gradient(135deg, #0f172a 0%, #1e293b 50%, #0f2942 100%)',
  },
  {
    id: 'slate',
    labelKey: 'studio.gradSlate',
    value: 'linear-gradient(180deg, #f8fafc 0%, #f1f5f9 100%)',
  },
];

export const FEATURE_ICONS: K.OptInput[] = [
  ['upload', 'Upload'],
  ['link', 'Link'],
  ['images', 'Images'],
  ['hard-drive', 'Storage'],
  ['shield', 'Shield'],
  ['sparkles', 'AI / Sparkles'],
  ['zap', 'Fast / Zap'],
  ['globe', 'CDN / Globe'],
  ['layers', 'Layers'],
  ['folder', 'Albums'],
];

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

function rgbToHex([r, g, b]: [number, number, number]): string {
  return `#${[r, g, b]
    .map((c) =>
      Math.max(0, Math.min(255, Math.round(c)))
        .toString(16)
        .padStart(2, '0'),
    )
    .join('')}`;
}

export function blendHex(a: string, b: string, t: number): string {
  const [ar, ag, ab] = parseHexRgb(a);
  const [br, bg, bb] = parseHexRgb(b);
  return rgbToHex([ar * (1 - t) + br * t, ag * (1 - t) + bg * t, ab * (1 - t) + bb * t]);
}

export function hexLum(hex: string): number {
  const [r, g, b] = parseHexRgb(hex);
  const ch = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b);
}

export function contrastRatio(a: string, b: string): number {
  const la = hexLum(a);
  const lb = hexLum(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

function isValidHexColor(v: unknown): v is string {
  return typeof v === 'string' && /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.test(v.trim());
}

export function readBlockStyle(props: Record<string, unknown>): T.BlockStyleConfig {
  const raw = props.style;
  return raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as T.BlockStyleConfig) : {};
}

export function resolveThemeModeIsDark(mode: T.ThemeMode): boolean {
  if (mode === 'light') return false;
  if (mode === 'dark') return true;
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(prefers-color-scheme: dark)').matches
  );
}

export function isSafePreviewFontUrl(url?: string): boolean {
  const s = typeof url === 'string' ? url.trim() : '';
  return (
    (s.startsWith('/api/v1/site-assets/') || s.startsWith('https://') || s.startsWith('http://')) &&
    !/[<>'"\\()\s]/.test(s)
  );
}

export function derivePreviewCssVars(
  sc: T.ColorSchemeInput | undefined,
  fallbackDark: boolean,
  typo?: T.SiteAppearanceTypography,
): React.CSSProperties {
  const effective: T.ColorSchemeInput = sc ?? {
    name: fallbackDark ? 'Dark' : 'Light',
    background: fallbackDark ? '#000000' : '#f8f8fb',
    text: fallbackDark ? '#ffffff' : '#0c0c12',
    accent: '#8052ff',
  };
  const isDark = hexLum(effective.background) < 0.22;
  const surface = blendHex(
    effective.background,
    isDark ? '#ffffff' : '#000000',
    isDark ? 0.05 : 0.025,
  );
  const elevated = blendHex(
    effective.background,
    isDark ? '#ffffff' : '#000000',
    isDark ? 0.09 : 0.045,
  );
  const secondarySurface = blendHex(
    effective.background,
    isDark ? '#ffffff' : '#000000',
    isDark ? 0.13 : 0.07,
  );
  const mutedFg = blendHex(effective.text, effective.background, 0.34);
  const subtleFg = blendHex(effective.text, effective.background, 0.48);
  const border = blendHex(
    effective.background,
    isDark ? '#ffffff' : '#000000',
    isDark ? 0.14 : 0.11,
  );
  const borderStrong = blendHex(
    effective.background,
    isDark ? '#ffffff' : '#000000',
    isDark ? 0.24 : 0.2,
  );
  const accentFg =
    contrastRatio('#ffffff', effective.accent) >= contrastRatio('#111111', effective.accent)
      ? '#ffffff'
      : '#111111';
  const accentLink =
    contrastRatio(effective.background, effective.accent) >= 3.0
      ? effective.accent
      : isDark
        ? '#ffb829'
        : '#6d3cf0';
  const hasHeadingFont = isSafePreviewFontUrl(typo?.heading_font);
  const hasBodyFont = isSafePreviewFontUrl(typo?.body_font);
  return {
    colorScheme: isDark ? 'dark' : 'light',
    backgroundColor: effective.background,
    color: effective.text,
    fontFamily: hasBodyFont
      ? '"OMI Studio Body", var(--font-ppneuemontreal)'
      : 'var(--font-ppneuemontreal)',
    '--background': effective.background,
    '--card': surface,
    '--popover': surface,
    '--subtle': elevated,
    '--muted': elevated,
    '--secondary-surface': secondarySurface,
    '--badge-surface': secondarySurface,
    '--foreground': effective.text,
    '--secondary-foreground': mutedFg,
    '--muted-foreground': subtleFg,
    '--border': border,
    '--border-strong': borderStrong,
    '--input': border,
    '--input-bg': surface,
    '--input-border': border,
    '--primary': effective.accent,
    '--primary-foreground': accentFg,
    '--ring': effective.accent,
    '--footer-bg': effective.background,
    '--footer-fg': subtleFg,
    '--success': isDark ? '#1ea88c' : '#15846e',
    '--info': isDark ? '#38bdf8' : '#15846e',
    '--warning': isDark ? '#ffb829' : '#b37400',
    '--destructive': isDark ? '#f05d5e' : '#c93434',
    '--terminal-green': isDark ? '#1ea88c' : '#15846e',
    '--color-terminal-green': isDark ? '#1ea88c' : '#15846e',
    '--vercel-card-shadow': isDark
      ? '0 0 0 1px rgb(255 255 255 / 0.1), inset 0 1px 0 rgb(255 255 255 / 0.04)'
      : '0 0 0 1px rgb(0 0 0 / 0.08), 0 1px 2px rgb(0 0 0 / 0.03)',
    '--shadow-overlay': isDark
      ? '0 0 0 1px rgb(255 255 255 / 0.12), 0 16px 40px rgb(0 0 0 / 0.7)'
      : '0 0 0 1px rgb(0 0 0 / 0.08), 0 10px 24px -4px rgb(0 0 0 / 0.08)',
    '--stage-bg': effective.background,
    '--stage-surface': surface,
    '--stage-elevated': elevated,
    '--stage-fg': effective.text,
    '--stage-fg-muted': mutedFg,
    '--stage-fg-subtle': subtleFg,
    '--stage-hairline': border,
    '--stage-hairline-strong': borderStrong,
    '--stage-accent-link': accentLink,
    ...(hasHeadingFont ? { '--omi-font-heading': '"OMI Studio Heading"' } : {}),
    ...(hasBodyFont ? { '--omi-font-body': '"OMI Studio Body"' } : {}),
  } as React.CSSProperties;
}

export function validateImportedAppearance(
  raw: unknown,
  fallback: T.SiteAppearanceConfig | null,
): {
  appearance?: T.SiteAppearanceConfig;
  footer_config?: T.FooterConfig;
  layout?: AppearanceExportBundle['layout'];
} | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  const appSource =
    obj.appearance && typeof obj.appearance === 'object' && !Array.isArray(obj.appearance)
      ? (obj.appearance as Record<string, unknown>)
      : Array.isArray(obj.color_schemes)
        ? obj
        : null;

  let appearance: T.SiteAppearanceConfig | undefined;
  if (appSource) {
    const rawSchemes = appSource.color_schemes;
    if (!Array.isArray(rawSchemes) || rawSchemes.length < 2 || rawSchemes.length > 4) return null;
    const schemes: T.ColorSchemeInput[] = [];
    for (const item of rawSchemes) {
      if (!item || typeof item !== 'object') return null;
      const sc = item as Record<string, unknown>;
      if (
        !isValidHexColor(sc.background) ||
        !isValidHexColor(sc.text) ||
        !isValidHexColor(sc.accent)
      ) {
        return null;
      }
      const bg = sc.background.trim();
      const fg = sc.text.trim();
      const ac = sc.accent.trim();
      const isDark = hexLum(bg) < 0.22;
      const surf = blendHex(bg, isDark ? '#ffffff' : '#000000', isDark ? 0.04 : 0.03);
      if (
        contrastRatio(bg, fg) < 4.5 ||
        contrastRatio(surf, fg) < 4.5 ||
        contrastRatio(bg, ac) < 3.0
      ) {
        return null;
      }
      schemes.push({
        name:
          typeof sc.name === 'string' && sc.name.trim()
            ? sc.name.trim()
            : `Scheme ${schemes.length + 1}`,
        background: bg,
        text: fg,
        accent: ac,
      });
    }
    const baseTypo: T.SiteAppearanceTypography = fallback?.typography ?? {
      heading_font: '',
      body_font: '',
      radius: 'standard',
      button_style: 'solid',
      shadow: 'soft',
      border_scope: 'overlays',
      density: 'standard',
    };
    const inTypo =
      appSource.typography && typeof appSource.typography === 'object'
        ? (appSource.typography as Partial<T.SiteAppearanceTypography>)
        : {};
    const validRadius = (v: unknown): T.SiteAppearanceTypography['radius'] =>
      v === 'small' || v === 'standard' || v === 'large' ? v : baseTypo.radius;
    const validBtn = (v: unknown): T.SiteAppearanceTypography['button_style'] =>
      v === 'solid' || v === 'outline' ? v : baseTypo.button_style;
    const validShadow = (v: unknown): T.SiteAppearanceTypography['shadow'] =>
      v === 'none' || v === 'soft' || v === 'standard' || v === 'elevated' ? v : baseTypo.shadow;
    const validBorder = (v: unknown): T.SiteAppearanceTypography['border_scope'] =>
      v === 'none' || v === 'overlays' || v === 'all' ? v : baseTypo.border_scope;
    const validDensity = (v: unknown): T.SiteAppearanceTypography['density'] =>
      v === 'compact' || v === 'standard' || v === 'comfortable' ? v : baseTypo.density;
    const baseAuth: T.AuthPageAppearance = fallback?.auth_page ?? {
      layout: 'centered',
      background_images: [],
      background_video: '',
      effect_layer: false,
    };
    const inAuth =
      appSource.auth_page && typeof appSource.auth_page === 'object'
        ? (appSource.auth_page as Partial<T.AuthPageAppearance>)
        : {};
    const validAuthLayout: T.AuthPageAppearance['layout'] =
      inAuth.layout === 'centered' || inAuth.layout === 'split' || inAuth.layout === 'fullscreen'
        ? inAuth.layout
        : baseAuth.layout;
    const activeIdx =
      typeof appSource.active_scheme_index === 'number' &&
      appSource.active_scheme_index >= 0 &&
      appSource.active_scheme_index < schemes.length
        ? Math.floor(appSource.active_scheme_index)
        : 0;
    appearance = {
      color_schemes: schemes,
      derived_schemes: fallback?.derived_schemes ?? [],
      typography: {
        heading_font:
          typeof inTypo.heading_font === 'string' &&
          (!inTypo.heading_font.trim() || isSafeUrl(inTypo.heading_font))
            ? inTypo.heading_font.trim()
            : baseTypo.heading_font,
        body_font:
          typeof inTypo.body_font === 'string' &&
          (!inTypo.body_font.trim() || isSafeUrl(inTypo.body_font))
            ? inTypo.body_font.trim()
            : baseTypo.body_font,
        radius: validRadius(inTypo.radius),
        button_style: validBtn(inTypo.button_style),
        shadow: validShadow(inTypo.shadow),
        border_scope: validBorder(inTypo.border_scope),
        density: validDensity(inTypo.density),
      },
      auth_page: {
        layout: validAuthLayout,
        background_images: Array.isArray(inAuth.background_images)
          ? inAuth.background_images
              .filter((u): u is string => typeof u === 'string' && isSafeUrl(u))
              .slice(0, 10)
          : baseAuth.background_images,
        background_video:
          typeof inAuth.background_video === 'string' && isSafeUrl(inAuth.background_video)
            ? inAuth.background_video.trim()
            : '',
        effect_layer:
          typeof inAuth.effect_layer === 'boolean' ? inAuth.effect_layer : baseAuth.effect_layer,
      },
      active_scheme_index: activeIdx,
    };
  }

  let layout: AppearanceExportBundle['layout'];
  if (obj.layout && typeof obj.layout === 'object' && !Array.isArray(obj.layout)) {
    const lo = obj.layout as Record<string, unknown>;
    if (Array.isArray(lo.blocks)) {
      const validBlocks: T.PageBlockItem[] = [];
      for (const blk of lo.blocks) {
        if (!blk || typeof blk !== 'object') return null;
        const b = blk as Record<string, unknown>;
        if (typeof b.id !== 'string' || typeof b.type !== 'string') return null;
        validBlocks.push({
          id: b.id,
          type: b.type,
          visible: b.visible !== false,
          props:
            b.props && typeof b.props === 'object' && !Array.isArray(b.props)
              ? (b.props as Record<string, unknown>)
              : {},
        });
      }
      layout = {
        slug: typeof lo.slug === 'string' ? lo.slug : 'home',
        title: typeof lo.title === 'string' ? lo.title : undefined,
        seo_title: typeof lo.seo_title === 'string' ? lo.seo_title : undefined,
        seo_description: typeof lo.seo_description === 'string' ? lo.seo_description : undefined,
        seo_keywords: typeof lo.seo_keywords === 'string' ? lo.seo_keywords : undefined,
        og_image: typeof lo.og_image === 'string' ? lo.og_image : undefined,
        blocks: validBlocks,
      };
    }
  }

  const footer_config =
    obj.footer_config && typeof obj.footer_config === 'object' && !Array.isArray(obj.footer_config)
      ? (obj.footer_config as T.FooterConfig)
      : undefined;

  if (!appearance && !layout && !footer_config) return null;
  return { appearance, footer_config, layout };
}
