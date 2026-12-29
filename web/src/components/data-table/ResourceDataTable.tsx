import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { BatchBar } from '@/components/media';
import { useDebouncedValue, useSelection } from '@/components/shell/hooks';
import { usePagedList } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { type AdminExportResponse, api, type ResponseSchema } from '@/lib/api';
import { useMediaQuery } from '@/lib/media-query';
import { cn } from '@/lib/utils';

export interface ColumnDef<TData> {
  id?: string;
  accessorKey?: string;
  header: string | (() => React.ReactNode);
  cell: (row: TData) => React.ReactNode;
  enableSorting?: boolean;
}
export type ResourceFilterDef =
  | {
      key: string;
      label: string;
      type: 'select';
      options: Array<{ value: string; label: string }>;
      placeholder?: string;
    }
  | {
      key: string;
      label: string;
      type: 'text';
      placeholder?: string;
    };
export interface ResourceBatchAction<TData> {
  id: string;
  label: string;
  icon?: K.IconLike;
  variant?: 'default' | 'destructive' | 'outline' | 'secondary';
  onExecute: (
    rows: TData[],
    h: { clearSelection: () => void; refetch: () => void },
  ) => Promise<void> | void;
}
export interface ResourceBodyCtx<T> {
  rows: T[];
  selIds: Set<string>;
  onToggle: (id: string) => void;
  onToggleAll: () => void;
  allSelected: boolean;
  isLoading: boolean;
  isPlaceholderData: boolean;
  isError: boolean;
  error: Error | null;
  refetch: () => void;
}
export interface ResourceDataTableProps<TData> {
  queryKey: readonly unknown[];
  endpoint: string;
  columns: ColumnDef<TData>[];
  getRowId: (row: TData) => string;
  searchable?: boolean;
  searchPlaceholder?: string;
  filters?: ResourceFilterDef[];
  initialFilters?: Record<string, string>;
  onFilterChange?: (filters: Record<string, string>) => void;
  enableRowSelection?: boolean;
  batchActions?: ResourceBatchAction<TData>[];
  toolbarActions?: React.ReactNode;
  exportResourceType?: string;
  defaultPageSize?: number;
  emptyTitle?: string;
  className?: string;
  schema?: ResponseSchema<TData[]>;
  renderBody?: (ctx: ResourceBodyCtx<TData>) => React.ReactNode;
  onRowsChange?: (rows: TData[]) => void;
}

const colId = <D,>(c: ColumnDef<D>, i: number) => c.id ?? c.accessorKey ?? `col_${i}`;
const EMPTY_ROWS: never[] = [];
const SKELETON_ROWS = ['sk-0', 'sk-1', 'sk-2', 'sk-3', 'sk-4', 'sk-5'] as const;
const SORT_ICONS = {
  none: <I.ArrowUpDown className="h-4 w-4 shrink-0 opacity-45" />,
  asc: <I.ArrowUp className="h-4 w-4 shrink-0 text-foreground" />,
  desc: <I.ArrowDown className="h-4 w-4 shrink-0 text-foreground" />,
} as const;

type TableRowProps<TData> = {
  id: string;
  row: TData;
  isSel: boolean;
  selOn: boolean;
  columns: ColumnDef<TData>[];
  selectLabel: string;
  onToggle: (id: string) => void;
};

const MemoTableRow = React.memo(function TableRow<TData>({
  id,
  row,
  isSel,
  selOn,
  columns,
  selectLabel,
  onToggle,
}: TableRowProps<TData>) {
  return (
    <tr data-state={isSel ? 'selected' : undefined}>
      {selOn && (
        <td>
          <K.Checkbox
            checked={isSel}
            onCheckedChange={() => onToggle(id)}
            aria-label={selectLabel}
          />
        </td>
      )}
      {columns.map((c, j) => (
        <td key={colId(c, j)}>{c.cell(row)}</td>
      ))}
    </tr>
  );
}) as <TData>(p: TableRowProps<TData>) => React.ReactElement;

function updateFilterRecord(prev: Record<string, string>, k: string, clean: string) {
  const next = { ...prev };
  if (clean) next[k] = clean;
  else delete next[k];
  return next;
}

export function ResourceDataTable<TData>(p: ResourceDataTableProps<TData>) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const isDesktop = useMediaQuery('(min-width: 768px)');
  const { getRowId } = p;
  const [perPage, setPerPage] = React.useState(p.defaultPageSize ?? 20);
  const [sort, setSort] = React.useState<{ id: string; desc: boolean } | null>(null);
  const [selectVals, setSelectVals] = React.useState<Record<string, string>>(
    () => p.initialFilters ?? {},
  );
  const [textVals, setTextVals] = React.useState<Record<string, string>>({});
  const debouncedTextVals = useDebouncedValue(textVals, 300);
  const {
    selected: selIds,
    setSelected: setSelIds,
    toggle: toggleSel,
    clear: clearSel,
  } = useSelection();
  const [exporting, setExporting] = React.useState(false);
  const [batchBusy, setBatchBusy] = React.useState<string | null>(null);

  const fvals = React.useMemo(() => ({ ...selectVals, ...textVals }), [selectVals, textVals]);
  const appliedFvals = React.useMemo(
    () => ({ ...selectVals, ...debouncedTextVals }),
    [selectVals, debouncedTextVals],
  );

  const extraParams = React.useMemo(() => {
    const out: Record<string, string | number> = {};
    if (sort) Object.assign(out, { sort_by: sort.id, sort_dir: sort.desc ? 'desc' : 'asc' });
    for (const [k, v] of Object.entries(appliedFvals)) if (v && v !== '__all__') out[k] = v;
    return out;
  }, [sort, appliedFvals]);

  const list = usePagedList<TData>(
    [...p.queryKey, p.endpoint],
    p.endpoint,
    perPage,
    extraParams,
    true,
    p.schema,
  );
  const { query, setPage } = list;

  // Clear selection on page/filter/search/sort changes so prior-page IDs cannot resurrect.
  React.useEffect(() => {
    void list.page;
    void list.q;
    void perPage;
    void sort;
    void appliedFvals;
    clearSel();
  }, [clearSel, list.page, list.q, perPage, sort, appliedFvals]);

  const setFilter = (k: string, v: string, isText: boolean) => {
    const clean = v === '__all__' ? '' : v;
    const nextSel = isText ? selectVals : updateFilterRecord(selectVals, k, clean);
    const nextTxt = isText ? updateFilterRecord(textVals, k, clean) : textVals;
    if (isText) setTextVals(nextTxt);
    else setSelectVals(nextSel);
    p.onFilterChange?.({ ...nextSel, ...nextTxt });
    setPage(1);
  };

  const rows: TData[] = query.data?.items ?? EMPTY_ROWS;
  const notifyRowsChange = React.useEffectEvent((next: TData[]) => p.onRowsChange?.(next));
  React.useEffect(() => {
    notifyRowsChange(rows);
  }, [rows]);

  const batchActions = p.batchActions ?? [];
  const selOn = p.enableRowSelection ?? batchActions.length > 0;
  const selected = React.useMemo(
    () => rows.filter((r) => selIds.has(getRowId(r))),
    [rows, selIds, getRowId],
  );
  const allSel = rows.length > 0 && selected.length === rows.length;
  const onToggleAll = React.useCallback(
    () => setSelIds(allSel ? new Set() : new Set(rows.map(getRowId))),
    [allSel, rows, getRowId, setSelIds],
  );
  const refetch = React.useCallback(() => {
    void query.refetch();
  }, [query]);
  const activeCount =
    Object.values(fvals).filter((v) => v && v !== '__all__').length + (list.q ? 1 : 0);

  const doExport = async (format: 'csv' | 'xlsx') => {
    if (!p.exportResourceType) return;
    setExporting(true);
    try {
      await api.post<AdminExportResponse>('/api/v1/admin/exports', {
        resource_type: p.exportResourceType,
        format,
        q: list.q || undefined,
        filters: Object.keys(appliedFvals).length ? appliedFvals : undefined,
      });
      void qc.invalidateQueries({ queryKey: ['admin', 'exports'] });
      K.toast({
        variant: 'success',
        title: t('common.export'),
        description: t('common.exportQueued'),
      });
    } catch (err) {
      K.showErrorToast(t('common.exportFailed'), err);
    } finally {
      setExporting(false);
    }
  };
  const clearFilters = () => {
    list.setSearch('');
    setSelectVals({});
    setTextVals({});
    p.onFilterChange?.({});
    setPage(1);
  };
  const toggleSort = (id: string) => {
    setSort((prev) =>
      !prev || prev.id !== id ? { id, desc: false } : !prev.desc ? { id, desc: true } : null,
    );
    setPage(1);
  };
  const runBatch = async (a: ResourceBatchAction<TData>) => {
    setBatchBusy(a.id);
    try {
      await a.onExecute(selected, { clearSelection: clearSel, refetch });
    } finally {
      setBatchBusy(null);
    }
  };
  const selectLabel = t('common.actions');

  return (
    <div className={cn('space-y-stack', p.className)}>
      <div className="flex flex-col gap-inline-loose lg:flex-row lg:items-center lg:justify-between">
        <div className="gap-bridge-row flex flex-1 flex-wrap items-center gap-inline">
          {(p.searchable ?? true) && (
            <K.SearchBox
              value={list.search}
              onChange={list.setSearch}
              placeholder={p.searchPlaceholder ?? t('common.search')}
            />
          )}
          {(p.filters ?? []).map((f) =>
            f.type === 'select' ? (
              <K.SelectField
                key={f.key}
                value={fvals[f.key] || '__all__'}
                onChange={(v) => setFilter(f.key, v, false)}
                options={[
                  { value: '__all__', label: `${f.label}: ${t('common.all')}` },
                  ...f.options,
                ]}
                placeholder={f.label}
                aria-label={f.label}
                className="w-full sm:w-40"
              />
            ) : (
              <K.Input
                key={f.key}
                value={fvals[f.key] ?? ''}
                onChange={(e) => setFilter(f.key, e.target.value, true)}
                placeholder={f.placeholder ?? f.label}
                className="w-full sm:w-36"
              />
            ),
          )}
          {activeCount > 0 && (
            <K.Button
              variant="ghost"
              size="sm"
              icon={I.X}
              onClick={clearFilters}
              className="h-9 px-2 text-xs"
            >
              {t('common.clearFilters')}
            </K.Button>
          )}
        </div>
        <div className="gap-bridge-row flex flex-wrap items-center gap-2">
          <K.RefreshBtn loading={query.isFetching} onClick={refetch} />
          {p.exportResourceType && (
            <K.Menu
              trigger={(tp) => (
                <K.Button
                  {...tp}
                  variant="outline"
                  icon={I.Download}
                  loading={exporting}
                  aria-label={t('common.export')}
                >
                  <span className="hidden sm:inline">{t('common.export')}</span>
                </K.Button>
              )}
              items={[
                { label: t('common.exportCsv'), onClick: () => void doExport('csv') },
                { label: t('common.exportXlsx'), onClick: () => void doExport('xlsx') },
              ]}
            />
          )}
          {p.toolbarActions}
        </div>
      </div>

      {selOn && (
        <BatchBar count={selected.length} onClear={clearSel} className="bg-card">
          {batchActions.map((a) => (
            <K.Button
              key={a.id}
              size="sm"
              variant={a.variant ?? 'outline'}
              icon={a.icon}
              loading={batchBusy === a.id}
              disabled={batchBusy !== null}
              onClick={() => void runBatch(a)}
            >
              {a.label}
            </K.Button>
          ))}
        </BatchBar>
      )}
      {query.isError && (
        <K.ErrAlert title={t('common.loadError')} msg={query.error.message} onRetry={refetch} />
      )}

      {p.renderBody ? (
        p.renderBody({
          rows,
          selIds,
          onToggle: toggleSel,
          onToggleAll,
          allSelected: allSel,
          isLoading: query.isLoading,
          isPlaceholderData: query.isPlaceholderData,
          isError: query.isError,
          error: query.error,
          refetch,
        })
      ) : isDesktop ? (
        <K.Card className="overflow-hidden">
          <K.Table>
            <thead>
              <tr>
                {selOn && (
                  <th className="w-10">
                    <K.Checkbox
                      checked={allSel ? true : selected.length > 0 ? 'indeterminate' : false}
                      onCheckedChange={(v) =>
                        setSelIds(v ? new Set(rows.map(getRowId)) : new Set())
                      }
                      aria-label={t('common.all')}
                    />
                  </th>
                )}
                {p.columns.map((c, i) => {
                  const id = colId(c, i);
                  const sd = sort?.id === id ? (sort.desc ? 'desc' : 'asc') : 'none';
                  const hdr = typeof c.header === 'function' ? c.header() : c.header;
                  return (
                    <th
                      key={id}
                      aria-sort={
                        sd === 'asc' ? 'ascending' : sd === 'desc' ? 'descending' : undefined
                      }
                      className="text-box-trim"
                    >
                      {(c.enableSorting ?? Boolean(c.accessorKey)) ? (
                        <button
                          type="button"
                          onClick={() => toggleSort(id)}
                          className={cn(
                            'hit-target type-vercel-mono text-box-trim inline-flex items-center gap-2 rounded-inset-1 text-secondary-foreground transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                            sd !== 'none' && 'text-foreground',
                          )}
                        >
                          {hdr}
                          <K.MorphIcon
                            states={SORT_ICONS}
                            active={sd}
                            className="h-4 w-4 shrink-0"
                          />
                        </button>
                      ) : (
                        hdr
                      )}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody className={cn(query.isPlaceholderData && 'opacity-60 transition-opacity')}>
              {query.isLoading ? (
                SKELETON_ROWS.slice(0, Math.min(perPage, 6)).map((skKey) => (
                  <tr key={skKey}>
                    {selOn && (
                      <td>
                        <K.Skeleton className="h-4 w-4" />
                      </td>
                    )}
                    {p.columns.map((c, j) => (
                      <td key={colId(c, j)}>
                        <K.Skeleton className="h-4 w-full max-w-44" />
                      </td>
                    ))}
                  </tr>
                ))
              ) : !rows.length ? (
                <tr>
                  <td
                    colSpan={Math.max(1, p.columns.length + (selOn ? 1 : 0))}
                    className="h-36 text-center text-sm font-medium text-muted-foreground"
                  >
                    {p.emptyTitle ?? t('common.noData')}
                  </td>
                </tr>
              ) : (
                rows.map((row) => {
                  const id = getRowId(row);
                  return (
                    <MemoTableRow
                      key={id}
                      id={id}
                      row={row}
                      isSel={selIds.has(id)}
                      selOn={selOn}
                      columns={p.columns}
                      selectLabel={selectLabel}
                      onToggle={toggleSel}
                    />
                  );
                })
              )}
            </tbody>
          </K.Table>
        </K.Card>
      ) : query.isLoading ? (
        <div className="space-y-3">
          {SKELETON_ROWS.slice(0, Math.min(perPage, 4)).map((skKey) => (
            <K.Card key={skKey} className="space-y-3 p-4">
              <K.Skeleton className="h-4 w-2/3" />
              <K.Skeleton className="h-4 w-1/2" />
              <K.Skeleton className="h-4 w-3/4" />
            </K.Card>
          ))}
        </div>
      ) : !rows.length ? (
        <K.Card className="p-8 text-center text-sm font-medium text-muted-foreground">
          {p.emptyTitle ?? t('common.noData')}
        </K.Card>
      ) : (
        <div className="space-y-3">
          {selOn && (
            <div className="flex min-h-11 items-center justify-between rounded-card border border-border bg-card px-4 py-2">
              <div className="flex items-center gap-3">
                <K.Checkbox
                  checked={allSel ? true : selected.length > 0 ? 'indeterminate' : false}
                  onCheckedChange={(v) => setSelIds(v ? new Set(rows.map(getRowId)) : new Set())}
                  aria-label={t('common.all')}
                />
                <span className="text-xs font-medium text-secondary-foreground">
                  {t('common.all')}
                </span>
              </div>
              {selected.length > 0 && (
                <span className="text-xs font-medium text-foreground tabular-nums">
                  {t('common.selectedCount', { count: selected.length })}
                </span>
              )}
            </div>
          )}
          {rows.map((row) => {
            const id = getRowId(row);
            const isSel = selIds.has(id);
            return (
              <K.Card
                key={id}
                data-state={isSel ? 'selected' : undefined}
                className={cn(
                  'divide-y divide-border overflow-hidden',
                  isSel && 'ring-2 ring-control-active',
                  query.isPlaceholderData && 'opacity-60 transition-opacity',
                )}
              >
                {selOn && (
                  <div className="flex min-h-11 items-center justify-between gap-3 bg-subtle px-4 py-2">
                    <div className="flex items-center gap-3">
                      <K.Checkbox
                        checked={isSel}
                        onCheckedChange={() => toggleSel(id)}
                        aria-label={selectLabel}
                      />
                      <span className="type-vercel-mono text-xs text-muted-foreground">
                        {selectLabel}
                      </span>
                    </div>
                  </div>
                )}
                {p.columns.map((c, j) => {
                  const hdr = typeof c.header === 'function' ? c.header() : c.header;
                  return (
                    <div
                      key={colId(c, j)}
                      className="flex items-start justify-between gap-3 px-4 py-3 text-sm"
                    >
                      {hdr ? (
                        <span className="type-vercel-mono shrink-0 pt-1 text-muted-foreground">
                          {hdr}
                        </span>
                      ) : null}
                      <div
                        className={cn(
                          'min-w-0 flex-1 break-words [&_a]:min-h-10 [&_button]:min-h-10',
                          hdr ? 'text-right' : 'text-left',
                        )}
                      >
                        {c.cell(row)}
                      </div>
                    </div>
                  );
                })}
              </K.Card>
            );
          })}
        </div>
      )}

      <K.Pager
        page={list.page}
        total={list.meta.total}
        totalPages={list.totalPages}
        onPage={setPage}
        perPage={perPage}
        onPerPage={(n) => {
          setPerPage(n);
          setPage(1);
        }}
        className="px-0"
      />
    </div>
  );
}
