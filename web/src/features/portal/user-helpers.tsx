import type { TFunction } from 'i18next';
import { PhotoCardGrid } from '@/components/media';
import { formatDateTime } from '@/lib/format';
import type * as T from '@/lib/types';
import { isSafeUrl } from '@/lib/utils';

export type ScopedT = (key: string, opts?: Record<string, string | number>) => string;

export const scopeT =
  (t: TFunction, prefix: string): ScopedT =>
  (key, opts) =>
    opts ? t(`${prefix}.${key}`, opts) : t(`${prefix}.${key}`);

export const PhotoPickGrid = <TItem extends T.PhotoItem = T.PhotoItem>(p: {
  photos: readonly TItem[];
  picked: Set<string>;
  onToggle: (id: string) => void;
  cols?: string;
}) => (
  <PhotoCardGrid
    photos={p.photos}
    selected={p.picked}
    onToggle={p.onToggle}
    gridCls={`grid gap-2 ${p.cols ?? 'grid-cols-3 sm:grid-cols-4'}`}
    cardCls="rounded-md"
  />
);

export const dtCell = (v: string | null | undefined, lang: string, fallback = '—') =>
  [v ? formatDateTime(v, lang) : fallback, 'text-xs text-muted-foreground tabular-nums'] as const;

export type SortKey = 'newest' | 'oldest' | 'largest';

export const SORT_MAP: Record<SortKey, { sort_by: string; sort_dir: string }> = {
  newest: { sort_by: 'created_at', sort_dir: 'desc' },
  oldest: { sort_by: 'created_at', sort_dir: 'asc' },
  largest: { sort_by: 'size_bytes', sort_dir: 'desc' },
};

export function submitGatewayFormHtml(html: string) {
  const doc = new DOMParser().parseFromString(html, 'text/html');
  const src = doc.querySelector('form');
  const action = src?.getAttribute('action') || '';
  if (!src || !isSafeUrl(action)) return false;
  const f = document.createElement('form');
  Object.assign(f, {
    method: (src.getAttribute('method') || 'POST').toUpperCase(),
    action,
    target: '_blank',
  });
  f.style.display = 'none';
  src.querySelectorAll('input[name]').forEach((el) => {
    const h = document.createElement('input');
    Object.assign(h, {
      type: 'hidden',
      name: el.getAttribute('name') || '',
      value: el.getAttribute('value') || '',
    });
    f.appendChild(h);
  });
  document.body.appendChild(f);
  f.submit();
  f.remove();
  return true;
}
