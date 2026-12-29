import { create } from 'zustand';
import { safeStorage } from '@/lib/storage';
import type { SiteAppearanceConfig, ThemeMode } from '@/lib/types';

const THEME_KEY = 'omi_theme_mode';
const SAFE_VARS = new Set([
  '--omi-primary',
  '--omi-primary-foreground',
  '--omi-primary-light',
  '--omi-primary-foreground-light',
  '--omi-primary-dark',
  '--omi-primary-foreground-dark',
  '--omi-bg-light',
  '--omi-bg-dark',
  '--omi-surface-light',
  '--omi-surface-dark',
  '--omi-muted-light',
  '--omi-muted-dark',
  '--omi-fg-light',
  '--omi-fg-dark',
  '--omi-muted-fg-light',
  '--omi-muted-fg-dark',
  '--omi-border-light',
  '--omi-border-dark',
  '--omi-accent',
  '--omi-accent-foreground',
  '--omi-ring',
  '--omi-radius',
  '--omi-surface',
  '--omi-card',
  '--omi-muted',
  '--omi-border',
  '--omi-foreground',
]);
const MODULAR_ATTRS = [
  'data-omi-radius',
  'data-omi-shadow',
  'data-omi-density',
  'data-omi-btn',
  'data-omi-border',
] as const;
const SAFE_VAL =
  /^(#[0-9a-fA-F]{3,8}|(rgb|rgba|hsl|hsla|oklch)\([^;{}<>]+\)|[0-9]+(\.[0-9]+)?(rem|px|em))$/;

const getSystemTheme = (): 'light' | 'dark' =>
  typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: dark)').matches
    ? 'dark'
    : 'light';

const readTheme = (): ThemeMode => {
  const s = safeStorage.get(THEME_KEY);
  return s === 'light' || s === 'dark' || s === 'system' ? s : 'dark';
};

const applyDarkClass = (resolved: 'light' | 'dark') => {
  if (typeof document !== 'undefined') {
    document.documentElement.classList.toggle('dark', resolved === 'dark');
  }
};

function isSafeFontUrl(url: string): boolean {
  const s = url.trim();
  return (
    (s.startsWith('/api/v1/site-assets/') || s.startsWith('https://') || s.startsWith('http://')) &&
    !/[<>'"\\()\s]/.test(s)
  );
}

function syncCustomFonts(headingFont?: string, bodyFont?: string): void {
  if (typeof document === 'undefined') return;
  const styleId = 'omi-modular-fonts';
  let el = document.getElementById(styleId) as HTMLStyleElement | null;
  const rules: string[] = [];
  const root = document.documentElement;
  if (headingFont && isSafeFontUrl(headingFont)) {
    rules.push(
      `@font-face{font-family:"OMI Custom Heading";src:url("${headingFont.trim()}");font-display:swap;}`,
    );
    root.style.setProperty('--omi-font-heading', '"OMI Custom Heading"');
  } else {
    root.style.removeProperty('--omi-font-heading');
  }
  if (bodyFont && isSafeFontUrl(bodyFont)) {
    rules.push(
      `@font-face{font-family:"OMI Custom Body";src:url("${bodyFont.trim()}");font-display:swap;}`,
    );
    root.style.setProperty('--omi-font-body', '"OMI Custom Body"');
  } else {
    root.style.removeProperty('--omi-font-body');
  }
  if (rules.length === 0) {
    el?.remove();
    return;
  }
  if (!el) {
    el = document.createElement('style');
    el.id = styleId;
    document.head.appendChild(el);
  }
  el.textContent = rules.join('\n');
}

/**
 * Single Source of Truth (SSOT) applier for Modular Appearance Studio tokens.
 * Clears all prior `--omi-*` custom properties and applies only allowlisted,
 * injection-sanitized tokens from the active derived color scheme & typography config.
 */
export function applyModularAppearance(
  cfg?: SiteAppearanceConfig,
  resolvedTheme?: 'light' | 'dark',
): void {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  for (const k of SAFE_VARS) root.style.removeProperty(k);
  if (!cfg) {
    for (const attr of MODULAR_ATTRS) root.removeAttribute(attr);
    syncCustomFonts(undefined, undefined);
    return;
  }
  const typo = cfg.typography;
  if (typo?.radius) root.setAttribute('data-omi-radius', typo.radius);
  else root.removeAttribute('data-omi-radius');
  if (typo?.shadow) root.setAttribute('data-omi-shadow', typo.shadow);
  else root.removeAttribute('data-omi-shadow');
  if (typo?.density) root.setAttribute('data-omi-density', typo.density);
  else root.removeAttribute('data-omi-density');
  if (typo?.button_style) root.setAttribute('data-omi-btn', typo.button_style);
  else root.removeAttribute('data-omi-btn');
  if (typo?.border_scope) root.setAttribute('data-omi-border', typo.border_scope);
  else root.removeAttribute('data-omi-border');
  syncCustomFonts(typo?.heading_font, typo?.body_font);

  const schemes = cfg.derived_schemes ?? [];
  if (schemes.length > 0) {
    const isDark = resolvedTheme === 'dark';
    const picked =
      schemes.find((s) => s.is_dark === isDark) ?? schemes[cfg.active_scheme_index] ?? schemes[0];
    if (picked?.css_vars) {
      for (const [k, raw] of Object.entries(picked.css_vars)) {
        const key = k.trim();
        const val = String(raw ?? '').trim();
        if (SAFE_VARS.has(key) && SAFE_VAL.test(val)) {
          root.style.setProperty(key, val);
        }
      }
    }
  }
}

interface UiState {
  themeMode: ThemeMode;
  resolvedTheme: 'light' | 'dark';
  setThemeMode: (mode: ThemeMode) => void;
  toggleTheme: () => void;
  applyServerDefaultTheme: (defaultMode?: string) => void;
  syncSystemTheme: () => void;
}

const initialMode = readTheme();
const initialResolved = initialMode === 'system' ? getSystemTheme() : initialMode;
applyDarkClass(initialResolved);

export const useUiStore = create<UiState>((set, get) => ({
  themeMode: initialMode,
  resolvedTheme: initialResolved,
  setThemeMode: (mode) => {
    const resolved = mode === 'system' ? getSystemTheme() : mode;
    safeStorage.set(THEME_KEY, mode);
    applyDarkClass(resolved);
    set({ themeMode: mode, resolvedTheme: resolved });
  },
  toggleTheme: () => get().setThemeMode(get().resolvedTheme === 'dark' ? 'light' : 'dark'),
  applyServerDefaultTheme: (defaultMode) => {
    if (safeStorage.get(THEME_KEY) !== null) return;
    if (defaultMode === 'light' || defaultMode === 'dark' || defaultMode === 'system') {
      const resolved = defaultMode === 'system' ? getSystemTheme() : defaultMode;
      applyDarkClass(resolved);
      set({ themeMode: defaultMode, resolvedTheme: resolved });
    }
  },
  syncSystemTheme: () => {
    if (get().themeMode !== 'system') return;
    const resolved = getSystemTheme();
    applyDarkClass(resolved);
    set({ resolvedTheme: resolved });
  },
}));
