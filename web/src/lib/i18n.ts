import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { safeStorage } from '@/lib/storage';

export type AppLanguage = 'zh-CN' | 'en-US';
export type LocaleSlice = 'admin' | 'drivers' | 'installer';
type SliceName = 'core' | LocaleSlice;
type LocaleModule = { default: Record<string, unknown> };

const ALL_SLICES: readonly LocaleSlice[] = ['admin', 'drivers', 'installer'];
const LANG_KEY = 'omi_lang';

// Each (language, slice) is its own JSON chunk: first paint only downloads active `core`.
const SLICE_LOADERS: Record<AppLanguage, Record<SliceName, () => Promise<LocaleModule>>> = {
  'zh-CN': {
    core: () => import('@/locales/zh-CN/core.json'),
    admin: () => import('@/locales/zh-CN/admin.json'),
    drivers: () => import('@/locales/zh-CN/drivers.json'),
    installer: () => import('@/locales/zh-CN/installer.json'),
  },
  'en-US': {
    core: () => import('@/locales/en-US/core.json'),
    admin: () => import('@/locales/en-US/admin.json'),
    drivers: () => import('@/locales/en-US/drivers.json'),
    installer: () => import('@/locales/en-US/installer.json'),
  },
};

const loaded: Record<AppLanguage, Set<SliceName>> = {
  'zh-CN': new Set(),
  'en-US': new Set(),
};
const inflight = new Map<string, Promise<void>>();
// Tracks optional slices requested in this session so setAppLanguage reloads them.
const activeSlices = new Set<LocaleSlice>();

const toAppLanguage = (lng: string | null | undefined): AppLanguage =>
  lng === 'en-US' ? 'en-US' : 'zh-CN';

const saved = safeStorage.get(LANG_KEY);
const initial: AppLanguage = toAppLanguage(saved);
let targetLang: AppLanguage = initial;

function loadOne(lang: AppLanguage, slice: SliceName): Promise<void> {
  if (loaded[lang].has(slice)) return Promise.resolve();
  const key = `${lang}:${slice}`;
  const existing = inflight.get(key);
  if (existing) return existing;
  const task = SLICE_LOADERS[lang]
    [slice]()
    .then((mod) => {
      i18n.addResourceBundle(lang, 'translation', mod.default, true, true);
      loaded[lang].add(slice);
    })
    .finally(() => {
      inflight.delete(key);
    });
  inflight.set(key, task);
  return task;
}

function resolveSlices(slices?: readonly LocaleSlice[] | 'all'): readonly LocaleSlice[] {
  if (slices === 'all') return ALL_SLICES;
  return slices ?? [...activeSlices];
}

export async function loadLanguage(
  lang: AppLanguage,
  slices?: readonly LocaleSlice[] | 'all',
): Promise<void> {
  const extra = resolveSlices(slices);
  for (const s of extra) activeSlices.add(s);
  const targets: SliceName[] = ['core', ...new Set(extra)];
  await Promise.all(targets.map((s) => loadOne(lang, s)));
}

export async function loadLocaleSlice(slice: LocaleSlice): Promise<void> {
  activeSlices.add(slice);
  await loadOne(targetLang, slice);
}

i18n.on('languageChanged', (lng) => {
  targetLang = toAppLanguage(lng);
  if (typeof document !== 'undefined') document.documentElement.lang = lng;
});

void i18n.use(initReactI18next).init({
  resources: {},
  lng: initial,
  fallbackLng: 'zh-CN',
  interpolation: { escapeValue: false },
  react: { bindI18nStore: 'added' },
});

/** Resolves once the initial core language slice is registered; render after this. */
export const i18nReady = loadLanguage(initial);

export async function setAppLanguage(lang: AppLanguage): Promise<void> {
  targetLang = lang;
  await loadLanguage(lang);
  await Promise.all([...activeSlices].map((s) => loadOne(lang, s)));
  if (targetLang !== lang) return;
  await i18n.changeLanguage(lang);
  safeStorage.set(LANG_KEY, lang);
}

export { i18n };
