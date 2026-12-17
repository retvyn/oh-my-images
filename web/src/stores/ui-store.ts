import { create } from 'zustand';
import { safeStorage } from '@/lib/storage';
import type { ThemeMode } from '@/lib/types';

const THEME_KEY = 'omi_theme_mode';
const SAFE_VARS = new Set([
  '--omi-primary',
  '--omi-primary-foreground',
  '--omi-primary-dark',
  '--omi-primary-foreground-dark',
  '--omi-accent',
  '--omi-accent-foreground',
  '--omi-ring',
  '--omi-radius',
]);
const SAFE_VAL =
  /^(#[0-9a-fA-F]{3,8}|(rgb|rgba|hsl|hsla|oklch)\([^;{}<>]+\)|[0-9]+(\.[0-9]+)?(rem|px|em))$/;

const getSystemTheme = (): 'light' | 'dark' =>
  typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: dark)').matches
    ? 'dark'
    : 'light';

const readTheme = (): ThemeMode => {
  const s = safeStorage.get(THEME_KEY);
  return s === 'light' || s === 'dark' || s === 'system' ? s : 'light';
};

const applyDarkClass = (resolved: 'light' | 'dark') => {
  if (typeof document !== 'undefined') {
    document.documentElement.classList.toggle('dark', resolved === 'dark');
  }
};

export function applyThemeTokens(cssVars?: Record<string, string>): void {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  for (const k of SAFE_VARS) root.style.removeProperty(k);
  if (!cssVars) return;
  for (const [k, raw] of Object.entries(cssVars)) {
    const key = k.trim().startsWith('--omi-') ? k.trim() : `--omi-${k.trim()}`;
    const val = String(raw ?? '').trim();
    if (SAFE_VARS.has(key) && SAFE_VAL.test(val)) root.style.setProperty(key, val);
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
