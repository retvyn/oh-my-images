import { type ClassValue, clsx } from 'clsx';
import { extendTailwindMerge } from 'tailwind-merge';
import { copyText as copyTextViaBridge } from '@/lib/android-bridge';

const SPACING_TOKENS = [
  'inline-tight',
  'inline',
  'inline-loose',
  'control-y',
  'control-x',
  'control-x-lg',
  'track',
  'popover',
  'stack-tight',
  'stack-sm',
  'stack',
  'stack-group',
  'stack-loose',
  'cell',
  'card-sm',
  'card',
  'card-lg',
  'gutter-sm',
  'gutter',
  'gutter-lg',
  'page-x',
  'page-x-md',
  'page-x-lg',
  'page-y',
  'header',
  'dialog-edge',
  'band-sm',
  'band',
  'rail',
  'section',
  'section-lg',
] as const;

const twMerge = extendTailwindMerge<'text-box'>({
  extend: {
    theme: {
      spacing: [...SPACING_TOKENS],
      radius: ['2xs', 'card', 'button', 'inset-1', 'inset-2'],
      'font-weight': ['w450'],
      animate: [
        'omi-fade-in',
        'omi-zoom-in',
        'omi-slide-right',
        'omi-slide-left',
        'omi-enter',
        'omi-reveal',
        'omi-scroll-line',
        'vercel-scan',
        'vercel-pulse-x',
      ],
    },
    classGroups: {
      'font-size': [
        {
          text: [
            'eyebrow',
            'caption',
            'body-sm',
            'body',
            'body-lg',
            'subheading',
            'heading-sm',
            'heading',
            'heading-lg',
            'display',
            'display-xl',
            'monolith',
          ],
        },
      ],
      'text-box': ['text-box-trim'],
      shadow: [{ shadow: ['key', 'cta', 'overlay', 'subtle', 'subtle-2', 'gallery', 'focus'] }],
    },
  },
  override: {
    conflictingClassGroups: {
      // @theme inline resets --text-*: initial without implicit line-heights, so text-* must not strip leading-*.
      'font-size': [],
    },
  },
});

export const cn = (...inputs: ClassValue[]) => twMerge(clsx(inputs));

export function safeDecodeURIComponent(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

export function getCookie(name: string): string | null {
  if (typeof document === 'undefined' || !document.cookie) return null;
  const prefix = `${encodeURIComponent(name)}=`;
  for (const part of document.cookie.split(';')) {
    const t = part.trim();
    if (t.startsWith(prefix)) return safeDecodeURIComponent(t.slice(prefix.length));
  }
  return null;
}

export async function copyToClipboard(text: string): Promise<boolean> {
  if (copyTextViaBridge(text)) {
    return true;
  }
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      /* fallback */
    }
  }
  if (typeof document === 'undefined') return false;
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.cssText = 'position:fixed;opacity:0';
  document.body.appendChild(ta);
  ta.select();
  try {
    return document.execCommand('copy');
  } catch {
    return false;
  } finally {
    document.body.removeChild(ta);
  }
}

export function safeJsonParse<T = unknown>(
  raw: string,
): { ok: true; value: T } | { ok: false; error: string } {
  try {
    return { ok: true, value: JSON.parse(raw) as T };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : 'Invalid JSON' };
  }
}

export function getInitials(name: string): string {
  const [a, b] = name.trim().split(/\s+/).filter(Boolean);
  return a ? (b ? `${a[0] ?? ''}${b[0] ?? ''}` : a.slice(0, 2)).toUpperCase() : 'OM';
}

const hasCtrl = (s: string) => {
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c <= 0x1f || c === 0x7f) return true;
  }
  return false;
};
export const isSafeHttpUrl = (raw?: string | null): boolean => {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s || hasCtrl(s)) return false;
  try {
    const u = new URL(s);
    return u.protocol === 'http:' || u.protocol === 'https:';
  } catch {
    return false;
  }
};
export const isSafeInternalPath = (raw?: string | null): boolean => {
  const s = typeof raw === 'string' ? raw.trim() : '';
  return Boolean(
    s && !hasCtrl(s) && s.startsWith('/') && !s.startsWith('//') && !s.startsWith('/\\'),
  );
};
export const isSafeUrl = (raw?: string | null): boolean =>
  isSafeHttpUrl(raw) || isSafeInternalPath(raw);
export const safeRedirectPath = (raw?: unknown, fallback = '/'): string =>
  typeof raw === 'string' && isSafeInternalPath(raw) ? raw.trim() : fallback;
export const safeCssUrl = (raw?: string | null): string | undefined => {
  const s = typeof raw === 'string' ? raw.trim() : '';
  return isSafeUrl(s) && !/["'()\\\r\n]/.test(s) ? `url("${encodeURI(s)}")` : undefined;
};
export const toLocalDateTimeInput = (iso?: string | null): string => {
  if (!iso) return '';
  const d = new Date(iso);
  return Number.isNaN(d.getTime())
    ? ''
    : new Date(d.getTime() - d.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
};
export const toggleArrayItem = <T>(arr: readonly T[], item: T): T[] =>
  arr.includes(item) ? arr.filter((x) => x !== item) : [...arr, item];

export const toggleSet = (set: Set<string>, id: string): Set<string> => {
  const next = new Set(set);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return next;
};

export const resolveAbsoluteUrl = (url?: string | null): string => {
  if (typeof url !== 'string') return '';
  const s = url.trim();
  if (!s) return '';
  if (isSafeHttpUrl(s)) return s;
  if (!isSafeInternalPath(s)) return '';
  return typeof window === 'undefined' ? s : new URL(s, window.location.origin).toString();
};

export function buildPhotoCopySnippets(photo: {
  url: string;
  original_name?: string;
  title?: string;
}) {
  const abs = resolveAbsoluteUrl(photo.url);
  const alt = (photo.title || photo.original_name || 'image').replace(/[[\]"<>]/g, '');
  return {
    url: abs,
    markdown: `![${alt}](${abs})`,
    html: `<img src="${abs}" alt="${alt}" />`,
    bbcode: `[img]${abs}[/img]`,
  };
}
