import * as React from 'react';
import { useTranslation } from 'react-i18next';
import * as I from '@/components/ui/icons';
import { SelectField } from '@/components/ui/kit-nav';
import {
  type BO,
  Button,
  Card,
  type DlRow,
  EmptyState,
  ErrAlert,
  type IconLike,
  type OptInput,
  type PagedLike,
  type RN,
  type RO,
  Skeleton,
  type SO,
  Table,
} from '@/components/ui/kit-primitives';
import { useMediaQuery } from '@/lib/media-query';
import { cn } from '@/lib/utils';

const C = {
  pager:
    'flex flex-col items-center justify-between gap-3 text-xs text-muted-foreground tabular-nums sm:flex-row',
  dl: 'divide-y divide-border border-y border-border',
};

export function AsyncBlock(
  p: RO<'skeleton' | 'emptyNode' | 'emptyTitle' | 'emptyAction'> &
    SO<'skeletonGrid' | 'skeletonClass'> &
    BO<'loading' | 'empty'> & {
      q?: { isLoading: boolean; isError: boolean; error: Error | null };
      error?: Error | null;
      skeletonCount?: number;
      sk?: readonly [number?, string?, string?];
      emptyIcon?: IconLike;
      children: RN;
    },
) {
  const { t } = useTranslation();
  const uid = React.useId();
  const err = p.error ?? (p.q?.isError ? p.q.error : null);
  const [cnt, cls, grid] = [
    p.sk?.[0] ?? p.skeletonCount ?? 3,
    p.sk?.[1] ?? p.skeletonClass ?? 'h-48 rounded-card',
    p.sk?.[2] ?? p.skeletonGrid ?? 'grid grid-cols-1 gap-4 md:grid-cols-3',
  ];
  const skeletonKeys = Array.from({ length: cnt }, (_, n) => `${uid}-sk-${n}`);
  return (
    <>
      {err && <ErrAlert title={t('common.loadError')} msg={err.message} />}
      {(p.loading ?? Boolean(p.q?.isLoading))
        ? (p.skeleton ?? (
            <div className={grid}>
              {skeletonKeys.map((k) => (
                <Skeleton key={k} className={cls} />
              ))}
            </div>
          ))
        : p.empty
          ? (p.emptyNode ?? (
              <EmptyState
                icon={p.emptyIcon}
                title={p.emptyTitle ?? t('common.noData')}
                action={p.emptyAction}
              />
            ))
          : p.children}
    </>
  );
}

const PAGE_OPTS: OptInput[] = ['10', '20', '50', '100'].map((n) => [n, n]);
export function Pager(p: {
  list?: PagedLike;
  page?: number;
  total?: number;
  totalPages?: number;
  onPage?: (n: number) => void;
  perPage?: number;
  onPerPage?: (n: number) => void;
  className?: string;
}) {
  const { t } = useTranslation();
  const [page, total, totalPages, onPage] = [
    p.page ?? p.list?.page ?? 1,
    p.total ?? p.list?.meta.total ?? 0,
    p.totalPages ?? p.list?.totalPages ?? 1,
    p.onPage ?? p.list?.setPage ?? (() => {}),
  ];
  return (
    <div className={cn(C.pager, !p.onPerPage && 'border-t border-border pt-4', p.className)}>
      <div className="flex items-center gap-3">
        <span className="text-box-trim tabular-nums">{t('common.totalRows', { total })}</span>
        {p.perPage !== undefined && p.onPerPage && (
          <SelectField
            value={String(p.perPage)}
            onChange={(v) => p.onPerPage?.(Number(v))}
            options={PAGE_OPTS}
            aria-label={t('common.perPage')}
            className="h-8 w-18 text-xs tabular-nums"
          />
        )}
      </div>
      <div className="flex items-center gap-2">
        <span className="text-box-trim tabular-nums">
          {t('common.pageInfo', { page, totalPages })}
        </span>
        <div className="gap-bridge-row flex items-center gap-1">
          <Button
            variant="outline"
            size="icon-sm"
            icon={I.ChevronLeft}
            label={t('common.prevPage')}
            disabled={page <= 1}
            onClick={() => onPage(Math.max(1, page - 1))}
          />
          <Button
            variant="outline"
            size="icon-sm"
            icon={I.ChevronRight}
            label={t('common.nextPage')}
            disabled={page >= totalPages}
            onClick={() => onPage(Math.min(totalPages, page + 1))}
          />
        </div>
      </div>
    </div>
  );
}

export const DlList = (p: { rows: ReadonlyArray<DlRow>; grid?: boolean; className?: string }) => (
  <dl className={cn(C.dl, p.grid ? 'text-sm' : 'text-xs', p.className)}>
    {p.rows.map(([k, v, cls]) => (
      <div
        key={k}
        className={p.grid ? 'grid grid-cols-3 gap-2 py-3' : 'flex justify-between gap-4 py-2'}
      >
        <dt className="text-box-trim text-muted-foreground">{k}</dt>
        <dd className={cn('tabular-nums', p.grid && 'col-span-2', cls)}>{v}</dd>
      </div>
    ))}
  </dl>
);

type CellSpec = RN | readonly [RN, string];
type PairSpec = RN | readonly [RN, string?];
const isPair = (x: PairSpec): x is readonly [RN, string?] => Array.isArray(x);
const pair = (x: PairSpec): readonly [RN, string?] => (isPair(x) ? x : [x]);
const SKELETON_ROWS = ['r0', 'r1', 'r2', 'r3'] as const;
export function DataCardTable<T>(
  p: RO<'emptyAction'> & {
    headers: ReadonlyArray<string | readonly [RN, string?]>;
    list?: PagedLike<T>;
    rows?: readonly T[];
    loading?: boolean;
    q?: { isLoading: boolean; isError: boolean; error: Error | null };
    empty: RN;
    emptyIcon?: IconLike;
    pager?: { page: number; total: number; totalPages: number; onPage: (n: number) => void };
    rowKey: (row: T, i: number) => React.Key;
    cells: (row: T, i: number) => ReadonlyArray<CellSpec>;
  },
) {
  const { t } = useTranslation();
  const tid = React.useId();
  const isDesktop = useMediaQuery('(min-width: 768px)');
  const q = p.q ?? p.list?.query;
  const rows = p.rows ?? p.list?.items ?? [];
  const loading = p.loading ?? Boolean(q?.isLoading);
  const totalPages = p.pager?.totalPages ?? p.list?.totalPages ?? 0;
  const headerPairs = p.headers.map(pair);
  const colKeys = Array.from({ length: p.headers.length }, (_, n) => `${tid}-c-${n}`);
  return (
    <>
      {q?.isError && q.error && <ErrAlert title={t('common.loadError')} msg={q.error.message} />}
      {!loading && !rows.length && (p.emptyIcon || p.emptyAction) ? (
        <EmptyState icon={p.emptyIcon} title={p.empty} action={p.emptyAction} />
      ) : isDesktop ? (
        <Card className="overflow-hidden">
          <Table>
            <thead>
              <tr>
                {headerPairs.map(([l, c], i) => (
                  <th key={colKeys[i]} className={cn('text-box-trim', c)}>
                    {l}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {loading ? (
                SKELETON_ROWS.map((rk) => (
                  <tr key={`${tid}-${rk}`}>
                    {colKeys.map((ck) => (
                      <td key={ck}>
                        <Skeleton className="h-4 w-24" />
                      </td>
                    ))}
                  </tr>
                ))
              ) : !rows.length ? (
                <tr>
                  <td
                    colSpan={p.headers.length}
                    className="h-32 text-center text-sm text-muted-foreground"
                  >
                    {p.empty}
                  </td>
                </tr>
              ) : (
                rows.map((r, i) => {
                  const rk = p.rowKey(r, i);
                  return (
                    <tr key={rk}>
                      {p.cells(r, i).map((c, j) => {
                        const [v, cls] = pair(c);
                        return (
                          <td key={colKeys[j] ?? `${tid}-x-${j}`} className={cls}>
                            {v}
                          </td>
                        );
                      })}
                    </tr>
                  );
                })
              )}
            </tbody>
          </Table>
        </Card>
      ) : loading ? (
        <div className="space-y-3">
          {SKELETON_ROWS.map((rk) => (
            <Card key={`${tid}-sk-card-${rk}`} className="space-y-3 p-4">
              <Skeleton className="h-4 w-2/3" />
              <Skeleton className="h-4 w-1/2" />
              <Skeleton className="h-4 w-3/4" />
            </Card>
          ))}
        </div>
      ) : !rows.length ? (
        <Card className="p-8 text-center text-sm text-muted-foreground">{p.empty}</Card>
      ) : (
        <div className="space-y-3">
          {rows.map((r, i) => {
            const rk = p.rowKey(r, i);
            return (
              <Card key={rk} className="divide-y divide-border overflow-hidden">
                {p.cells(r, i).map((c, j) => {
                  const [v, cls] = pair(c);
                  const [hLabel] = headerPairs[j] ?? [''];
                  return (
                    <div
                      key={colKeys[j] ?? `${tid}-m-${j}`}
                      className="flex items-start justify-between gap-3 px-4 py-3 text-sm"
                    >
                      {hLabel ? (
                        <span className="type-vercel-mono shrink-0 pt-1 text-muted-foreground">
                          {hLabel}
                        </span>
                      ) : null}
                      <div
                        className={cn(
                          'min-w-0 flex-1 break-words',
                          hLabel ? 'text-right' : 'text-left',
                          cls,
                        )}
                      >
                        {v}
                      </div>
                    </div>
                  );
                })}
              </Card>
            );
          })}
        </div>
      )}
      {totalPages > 1 && <Pager list={p.list} {...p.pager} />}
    </>
  );
}
