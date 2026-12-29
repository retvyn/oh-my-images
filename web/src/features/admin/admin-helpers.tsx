import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { type PagedCache, useOptimisticMutation } from '@/components/shell/queries';
import type { StatusMap } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import type * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { cn } from '@/lib/utils';

export type Opt = [string, string];

const BADGE_VARIANTS: Readonly<Record<string, NonNullable<K.BadgeProps['variant']>>> = {
  default: 'default',
  secondary: 'secondary',
  outline: 'outline',
  success: 'success',
  warning: 'warning',
  destructive: 'destructive',
  info: 'info',
};

export const idempOpt = (idempotencyKey?: string) =>
  idempotencyKey ? { idempotencyKey } : undefined;

export const arr = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];

export const numOr = (v: unknown, fallback: number, opts?: { min?: number; int?: boolean }) => {
  const empty = v === '' || v == null;
  let n = Number(empty ? fallback : v);
  if (!Number.isFinite(n)) n = fallback;
  if (opts?.int) n = Math.round(n);
  if (opts?.min !== undefined) n = Math.max(opts.min, n);
  return n;
};

export const stat = (pfx: string, pairs: string): StatusMap => {
  const out: StatusMap = {};
  for (const s of pairs.split(' ')) {
    const [k = '', v] = s.split(':');
    out[k] = [
      v ? BADGE_VARIANTS[v] : undefined,
      pfx ? `${pfx}${k[0]?.toUpperCase()}${k.slice(1)}` : k,
    ];
  }
  return out;
};

export const okIcon = (cls: string, Icon = I.CheckCircle2) => (
  <Icon className={cn('h-4 w-4 shrink-0', cls)} />
);

/** Single i18next subscription returning root `t` plus a scoped `tx` helper. */
export function useAdminT(prefix: string) {
  const { t, i18n } = useTranslation();
  const tx = React.useCallback(
    (key: string, opts?: Record<string, unknown>) =>
      opts ? String(t(`${prefix}.${key}`, opts)) : String(t(`${prefix}.${key}`)),
    [t, prefix],
  );
  return { t, tx, i18n };
}

function isPaged<T>(v: unknown): v is PagedCache<T> {
  return (
    typeof v === 'object' &&
    v !== null &&
    !Array.isArray(v) &&
    'items' in v &&
    Array.isArray(v.items)
  );
}

/** Safely maps matching item(s) inside cached `PagedCache` entries without touching array pickers. */
export function patchPagedItem<TItem>(
  prev: unknown,
  match: (item: TItem) => boolean,
  patch: Partial<TItem>,
): unknown {
  if (!isPaged<TItem>(prev)) return prev;
  return { ...prev, items: prev.items.map((it) => (match(it) ? { ...it, ...patch } : it)) };
}

/** Safely removes matching IDs from cached `PagedCache` entries and decrements `meta.total`. */
function removePagedByIds<TItem extends { id: string }>(
  prev: unknown,
  ids: readonly string[],
): unknown {
  if (!isPaged<TItem>(prev) || !ids.length) return prev;
  const set = new Set(ids);
  const items = prev.items.filter((it) => !set.has(it.id));
  const removed = prev.items.length - items.length;
  return {
    ...prev,
    items,
    meta: { ...prev.meta, total: Math.max(0, prev.meta.total - removed) },
  };
}

export function useOptimisticPagedDelete<TItem extends { id: string }>(
  queryKey: readonly unknown[],
  baseUrl: string,
  opts: {
    successMessage: string | false;
    invalidateKeys?: ReadonlyArray<readonly unknown[]>;
  },
) {
  const mut = useOptimisticMutation<
    unknown,
    { ids: string[]; url: string; body?: unknown; onSuccess?: () => void }
  >({
    queryKey,
    invalidateKeys: opts.invalidateKeys,
    idempotencyKey: true,
    successMessage: opts.successMessage,
    mutationFn: ({ url, body }, { idempotencyKey }) =>
      api.delete(url, body, idempOpt(idempotencyKey)),
    update: (prev, { ids }) => removePagedByIds<TItem>(prev, ids),
    onSuccess: (_data, vars) => vars.onSuccess?.(),
  });
  const confirmOne = (id: string, confirmMsg?: string, onSuccess?: () => void) => {
    if (confirmMsg && !window.confirm(confirmMsg)) return;
    mut.mutate({ ids: [id], url: `${baseUrl}/${id}`, onSuccess });
  };
  const confirmMany = (
    ids: string[],
    confirmMsg?: string,
    onSuccess?: () => void,
  ): Promise<void> | undefined => {
    if (!ids.length) return undefined;
    if (confirmMsg && !window.confirm(confirmMsg)) return undefined;
    return mut.mutateAsync({ ids, url: baseUrl, body: { ids }, onSuccess }).then(
      () => {},
      () => {},
    );
  };
  return { ...mut, confirmOne, confirmMany };
}
