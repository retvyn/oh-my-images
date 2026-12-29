import {
  keepPreviousData,
  type QueryClient,
  type QueryKey,
  queryOptions,
  useMutation,
  useQuery,
  useQueryClient,
} from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import * as K from '@/components/ui/kit';
import {
  type ApiRequestOptions,
  api,
  type CurrentUser,
  fetchList,
  fetchPage,
  type ResponseSchema,
  type SiteConfigs,
} from '@/lib/api';
import type * as T from '@/lib/types';
import { useDebouncedValue } from './hooks';

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && !Array.isArray(v);
const isNonEmpty = (v: unknown): v is string => typeof v === 'string' && v.length > 0;
const optStr = (v: unknown) => v === undefined || typeof v === 'string';
const optNullStr = (v: unknown) => v === undefined || v === null || typeof v === 'string';
const optNum = (v: unknown) => v === undefined || (typeof v === 'number' && Number.isFinite(v));
const optObj = (v: unknown) => v === undefined || isObj(v);

function failConfig(field: string): never {
  throw new TypeError(`Invalid /api/v1/configs payload: ${field}`);
}

/** Zero-dep runtime guard matching SiteConfigsSchema so zod/v4-mini stays off the `/` entry chunk. */
export function parseSiteConfigs(raw: unknown): SiteConfigs {
  if (!isObj(raw) || typeof raw.installed !== 'boolean') failConfig('installed');
  if (!optObj(raw.site)) failConfig('site');
  if (!optObj(raw.theme)) failConfig('theme');
  if (!optObj(raw.auth)) failConfig('auth');
  if (raw.appearance !== undefined) {
    if (!isObj(raw.appearance)) failConfig('appearance');
    const { admin_style, default_color_mode, footer_text } = raw.appearance;
    if (admin_style !== undefined && admin_style !== 'comfortable' && admin_style !== 'compact')
      failConfig('appearance.admin_style');
    if (
      default_color_mode !== undefined &&
      default_color_mode !== 'light' &&
      default_color_mode !== 'dark' &&
      default_color_mode !== 'system'
    )
      failConfig('appearance.default_color_mode');
    if (!optStr(footer_text)) failConfig('appearance.footer_text');
  }
  if (raw.oauth_providers !== undefined) {
    if (!Array.isArray(raw.oauth_providers)) failConfig('oauth_providers');
    for (const p of raw.oauth_providers) {
      if (
        !isObj(p) ||
        !isNonEmpty(p.id) ||
        !isNonEmpty(p.name) ||
        !isNonEmpty(p.provider) ||
        !optStr(p.icon_url)
      )
        failConfig('oauth_providers[]');
    }
  }
  if (raw.user !== undefined && raw.user !== null) {
    if (!isObj(raw.user)) failConfig('user');
    const u = raw.user;
    if (
      !isNonEmpty(u.id) ||
      !isNonEmpty(u.username) ||
      (u.role !== 'user' && u.role !== 'admin') ||
      !optNullStr(u.email) ||
      !optNullStr(u.phone) ||
      !optStr(u.nickname) ||
      !optStr(u.avatar_url) ||
      !optStr(u.avatar_key) ||
      !optNum(u.used_capacity) ||
      !optNum(u.total_capacity)
    )
      failConfig('user');
  }
  return raw as SiteConfigs;
}

const SITE_CONFIGS_SCHEMA = { parse: parseSiteConfigs };

export const CONFIGS_QUERY_KEY = ['configs'] as const;
export const PLANS_QUERY_KEY = ['plans'] as const;

export const configsQueryOptions = queryOptions({
  queryKey: CONFIGS_QUERY_KEY,
  queryFn: ({ signal }) =>
    api.get<SiteConfigs>('/api/v1/configs', undefined, { signal, schema: SITE_CONFIGS_SCHEMA }),
  staleTime: 60_000,
  retry: 1,
});

export const useConfigs = () => useQuery(configsQueryOptions);

export const useCurrentUser = (): CurrentUser | null =>
  useQuery({
    ...configsQueryOptions,
    select: (c) => c.user ?? null,
  }).data ?? null;

export async function resetAuthQueryCache(queryClient: QueryClient): Promise<void> {
  await queryClient.cancelQueries();
  queryClient.removeQueries({
    predicate: (q) => q.queryKey[0] !== 'configs',
  });
}

export const useApiQuery = <R, TSelected = R>(
  queryKey: readonly unknown[],
  path: string,
  opts?: {
    query?: ApiRequestOptions['query'];
    schema?: ResponseSchema<R>;
    enabled?: boolean;
    staleTime?: number;
    retry?: boolean | number;
    select?: (data: R) => TSelected;
    refetchInterval?: number | false | ((q: { state: { data?: R } }) => number | false);
  },
) => {
  const { query, schema, ...rest } = opts ?? {};
  return useQuery<R, Error, TSelected>({
    queryKey,
    queryFn: ({ signal }) => api.get<R>(path, query, schema ? { signal, schema } : { signal }),
    ...rest,
  });
};

export function createIdempotencyKey(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    bytes[6] = ((bytes[6] ?? 0) & 0x0f) | 0x40;
    bytes[8] = ((bytes[8] ?? 0) & 0x3f) | 0x80;
    const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
  }
  return `ik-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function resolveIdempotencyKey(opt?: string | true): string | undefined {
  if (!opt) return undefined;
  return opt === true ? createIdempotencyKey() : opt;
}

export interface ApiMutationContext {
  idempotencyKey?: string;
}

export interface ApiMutationCallOptions {
  invalidateKeys?: ReadonlyArray<readonly unknown[]>;
  silentError?: boolean;
  idempotencyKey?: string | true;
}

export interface ApiMutationRequest<TResult = unknown> {
  fn: (ctx: ApiMutationContext) => Promise<TResult>;
  successMessage?: string | false;
  invalidateKeys?: ReadonlyArray<readonly unknown[]>;
  silentError?: boolean;
  idempotencyKey?: string;
}

export function useApiMutation(...defaultInvalidateKeys: Array<readonly unknown[]>) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const keysRef = React.useRef(defaultInvalidateKeys);
  React.useEffect(() => {
    keysRef.current = defaultInvalidateKeys;
  });

  const inv = React.useCallback(
    (extraKeys?: ReadonlyArray<readonly unknown[]>) => {
      const all = extraKeys ? [...keysRef.current, ...extraKeys] : keysRef.current;
      return Promise.all(all.map((queryKey) => qc.invalidateQueries({ queryKey }))).then(() => {});
    },
    [qc],
  );

  const mutation = useMutation<unknown, unknown, ApiMutationRequest<unknown>>({
    mutationFn: (req) => req.fn({ idempotencyKey: req.idempotencyKey }),
    onSuccess: (_data, req) => {
      void inv(req.invalidateKeys);
      if (req.successMessage) K.toast({ variant: 'success', title: req.successMessage });
    },
    onError: (err, req) => {
      if (!req.silentError) K.showErrorToast(t('common.operationFailed'), err);
    },
  });

  const { mutate, mutateAsync } = mutation;

  const run = React.useCallback(
    <R>(
      fn: (ctx: ApiMutationContext) => Promise<R>,
      successMessage?: string | false,
      opts?: ApiMutationCallOptions,
    ): Promise<R> =>
      mutateAsync({
        fn,
        successMessage,
        invalidateKeys: opts?.invalidateKeys,
        silentError: opts?.silentError,
        idempotencyKey: resolveIdempotencyKey(opts?.idempotencyKey),
      }) as Promise<R>,
    [mutateAsync],
  );

  const fire = React.useCallback(
    <R>(
      fn: (ctx: ApiMutationContext) => Promise<R>,
      successMessage?: string | false,
      onSuccess?: (res: R) => void,
      opts?: ApiMutationCallOptions,
    ): void => {
      mutate(
        {
          fn,
          successMessage,
          invalidateKeys: opts?.invalidateKeys,
          silentError: opts?.silentError,
          idempotencyKey: resolveIdempotencyKey(opts?.idempotencyKey),
        },
        { onSuccess: (res) => onSuccess?.(res as R) },
      );
    },
    [mutate],
  );

  const post = React.useCallback(
    <R = unknown>(
      url: string,
      body?: unknown,
      ok: string | false = t('common.savedSuccess'),
      opts?: ApiMutationCallOptions,
    ) =>
      run(
        ({ idempotencyKey }) =>
          api.post<R>(url, body, idempotencyKey ? { idempotencyKey } : undefined),
        ok,
        opts,
      ),
    [run, t],
  );
  const put = React.useCallback(
    <R = unknown>(
      url: string,
      body?: unknown,
      ok: string | false = t('common.savedSuccess'),
      opts?: ApiMutationCallOptions,
    ) =>
      run(
        ({ idempotencyKey }) =>
          api.put<R>(url, body, idempotencyKey ? { idempotencyKey } : undefined),
        ok,
        opts,
      ),
    [run, t],
  );
  const patch = React.useCallback(
    <R = unknown>(
      url: string,
      body?: unknown,
      ok: string | false = t('common.savedSuccess'),
      opts?: ApiMutationCallOptions,
    ) =>
      run(
        ({ idempotencyKey }) =>
          api.patch<R>(url, body, idempotencyKey ? { idempotencyKey } : undefined),
        ok,
        opts,
      ),
    [run, t],
  );
  const del = React.useCallback(
    (
      url: string,
      confirmMsg?: string,
      body?: unknown,
      ok: string | false = t('common.deletedSuccess'),
      onSuccess?: () => void,
      opts?: ApiMutationCallOptions,
    ): void => {
      if (confirmMsg && !window.confirm(confirmMsg)) return;
      fire(
        ({ idempotencyKey }) =>
          api.delete(url, body, idempotencyKey ? { idempotencyKey } : undefined),
        ok,
        onSuccess,
        opts,
      );
    },
    [fire, t],
  );
  const confirm = React.useCallback(
    <R = unknown>(
      msg: string,
      fn: (ctx: ApiMutationContext) => Promise<R>,
      ok?: string | false,
      onSuccess?: (res: R) => void,
      opts?: ApiMutationCallOptions,
    ): void => {
      if (!window.confirm(msg)) return;
      fire(fn, ok, onSuccess, opts);
    },
    [fire],
  );

  return {
    qc,
    inv,
    mutation,
    isPending: mutation.isPending,
    run,
    fire,
    post,
    put,
    patch,
    del,
    confirm,
  };
}

export const useSelectList = <TItem>(
  key: readonly unknown[],
  endpoint: string,
  enabled = true,
  perPage = 100,
  schema?: ResponseSchema<TItem[]>,
) =>
  useQuery({
    queryKey: key,
    enabled,
    staleTime: 60_000,
    queryFn: ({ signal }) => fetchList<TItem>(endpoint, { per_page: perPage }, signal, schema),
  });

export function usePagedList<TItem>(
  key: readonly unknown[],
  endpoint: string,
  perPage = 20,
  extra?: ApiRequestOptions['query'],
  enabled = true,
  schema?: ResponseSchema<TItem[]>,
) {
  const [search, setSearch] = React.useState('');
  const q = useDebouncedValue(search.trim(), 300);
  const [pageState, setPageState] = React.useState({ forQ: q, page: 1 });
  const page = pageState.forQ === q ? pageState.page : 1;
  const setPage = React.useCallback(
    (next: number | ((p: number) => number)) =>
      setPageState((prev) => {
        const cur = prev.forQ === q ? prev.page : 1;
        return { forQ: q, page: typeof next === 'function' ? next(cur) : next };
      }),
    [q],
  );
  const query = useQuery({
    queryKey: [...key, { page, q, ...extra }],
    enabled,
    placeholderData: keepPreviousData,
    queryFn: ({ signal }) =>
      fetchPage<TItem>(endpoint, page, perPage, { q: q || undefined, ...extra }, signal, schema),
  });
  const items = query.data?.items ?? [];
  const meta = query.data?.meta ?? { page, per_page: perPage, total: 0 };
  const totalPages = Math.max(1, Math.ceil((meta.total || 0) / perPage));
  return { page, setPage, search, setSearch, q, items, meta, totalPages, query };
}

export type PagedCache<TItem> = {
  items: TItem[];
  meta: T.PaginationMeta;
};

export async function runOptimisticPaged<TItem, R>(
  qc: QueryClient,
  queryKey: readonly unknown[],
  patchPage: (prev: PagedCache<TItem>) => PagedCache<TItem>,
  mutate: () => Promise<R>,
): Promise<R> {
  if (qc.isFetching({ queryKey }) > 0) {
    await qc.cancelQueries({ queryKey });
  }
  const snaps = qc.getQueriesData<PagedCache<TItem>>({ queryKey });
  qc.setQueriesData<PagedCache<TItem>>({ queryKey }, (old) => (old ? patchPage(old) : old));
  try {
    return await mutate();
  } catch (err) {
    for (const [k, data] of snaps) qc.setQueryData(k, data);
    throw err;
  } finally {
    void qc.invalidateQueries({ queryKey });
  }
}

export interface OptimisticMutationOptions<TData, TVars, TResult = unknown> {
  queryKey: readonly unknown[];
  mutationFn: (vars: TVars, ctx: ApiMutationContext) => Promise<TResult>;
  update: (prev: TData, vars: TVars) => TData;
  invalidateKeys?: ReadonlyArray<readonly unknown[]>;
  idempotencyKey?: string | true | ((vars: TVars) => string | true | undefined);
  successMessage?: string | false | ((data: TResult, vars: TVars) => string | false);
  silentError?: boolean;
  onSuccess?: (data: TResult, vars: TVars) => void;
  onError?: (err: unknown, vars: TVars) => void;
}

export function useOptimisticMutation<TData, TVars, TResult = unknown>(
  options: OptimisticMutationOptions<TData, TVars, TResult>,
) {
  const { t } = useTranslation();
  const optsRef = React.useRef(options);
  React.useEffect(() => {
    optsRef.current = options;
  });

  return useMutation<TResult, unknown, TVars, { snaps: Array<[QueryKey, TData | undefined]> }>({
    mutationFn: (vars) => {
      const rawKey = optsRef.current.idempotencyKey;
      const keyOpt = typeof rawKey === 'function' ? rawKey(vars) : rawKey;
      return optsRef.current.mutationFn(vars, { idempotencyKey: resolveIdempotencyKey(keyOpt) });
    },
    onMutate: async (vars, context) => {
      const { queryKey, update } = optsRef.current;
      if (context.client.isFetching({ queryKey }) > 0) {
        await context.client.cancelQueries({ queryKey });
      }
      const snaps = context.client.getQueriesData<TData>({ queryKey });
      context.client.setQueriesData<TData>({ queryKey }, (old) =>
        old !== undefined ? update(old, vars) : old,
      );
      return { snaps };
    },
    onError: (err, vars, ctx, context) => {
      if (ctx?.snaps) {
        for (const [k, data] of ctx.snaps) context.client.setQueryData(k, data);
      }
      if (!optsRef.current.silentError) K.showErrorToast(t('common.operationFailed'), err);
      optsRef.current.onError?.(err, vars);
    },
    onSuccess: (data, vars) => {
      const rawMsg = optsRef.current.successMessage;
      const msg = typeof rawMsg === 'function' ? rawMsg(data, vars) : rawMsg;
      if (msg) K.toast({ variant: 'success', title: msg });
      optsRef.current.onSuccess?.(data, vars);
    },
    onSettled: (_data, _err, _vars, _ctx, context) => {
      const { queryKey, invalidateKeys } = optsRef.current;
      void context.client.invalidateQueries({ queryKey });
      if (invalidateKeys) {
        for (const key of invalidateKeys) void context.client.invalidateQueries({ queryKey: key });
      }
    },
  });
}

export const deleteOptimisticPhotos = (
  qc: QueryClient,
  ids: readonly string[],
  mutate: () => Promise<unknown>,
) => {
  const set = new Set(ids);
  return runOptimisticPaged<T.PhotoItem, unknown>(
    qc,
    ['user', 'photos'],
    (prev) => {
      const items = prev.items.filter((it) => !set.has(it.id));
      return {
        ...prev,
        items,
        meta: {
          ...prev.meta,
          total: Math.max(0, prev.meta.total - (prev.items.length - items.length)),
        },
      };
    },
    mutate,
  );
};
