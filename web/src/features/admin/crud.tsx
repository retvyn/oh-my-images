import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import type { ColumnDef, ResourceFilterDef } from '@/components/data-table/ResourceDataTable';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { ThumbHashImage } from '@/components/media';
import { SchemaForm } from '@/components/schema-form/SchemaForm';
import type { useApiMutation } from '@/components/shell/queries';
import { enumBadge, enumOpts, type StatusMap } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { fetchList, type ProviderSchema, type SchemaField } from '@/lib/api';
import { type DriverSchemaScope, localizeProviderSchemas } from '@/lib/driver-i18n';
import { formatDateTime } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

export { mono, sub } from '@/components/ui/kit';
export type TFn = ReturnType<typeof useTranslation>['t'];
export type Rec = Record<string, unknown>;
export type Col<D> = ColumnDef<D>;
type RN = React.ReactNode;

const ADMIN_GROUPS_ALL_KEY = ['admin', 'groups', 'all'] as const;
const ADMIN_STORAGES_ALL_KEY = ['admin', 'storages', 'all'] as const;

export const str = (v: unknown) => String(v ?? '').trim();

export function toIsoOrNull(v: unknown): string | null {
  const s = str(v);
  if (!s) return null;
  const d = new Date(s);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

export const act = (
  label: RN,
  icon: K.IconLike,
  onClick: () => void,
  x?: Omit<Partial<K.RowMenuActionItem>, 'label' | 'icon' | 'onClick'>,
): K.RowMenuItem => ({ label, icon, onClick, ...x });

export const DANGER = { destructive: true, sep: true } as const;
export const editAct = (t: TFn, onClick: () => void): K.RowMenuItem =>
  act(t('common.edit'), I.Pencil, onClick);
export const delAct = (t: TFn, onClick: () => void, sep = true): K.RowMenuItem =>
  act(t('common.delete'), I.Trash2, onClick, { destructive: true, sep });
export const when = <X,>(cond: unknown, ...xs: X[]): X[] => (cond ? xs : []);

export const fSel = (
  key: string,
  label: string,
  pairs: ReadonlyArray<readonly [string, string]>,
): ResourceFilterDef => ({
  key,
  label,
  type: 'select',
  options: pairs.map(([value, l]) => ({ value, label: l })),
});

export const fEn = (key: string, label: string, map: StatusMap, t: TFn): ResourceFilterDef => ({
  key,
  label,
  type: 'select',
  options: enumOpts(map, t),
});

const onOff = (t: TFn, ok: unknown) => (
  <K.Badge variant={ok ? 'success' : 'secondary'} className="text-box-trim rounded-inset-1">
    {t(ok ? 'common.enabled' : 'common.disabled')}
  </K.Badge>
);

export const pathLink = (to: string) => (
  <Link
    to={to}
    className="hit-target inline-flex items-center gap-1 rounded-inset-1 font-mono text-xs text-secondary-foreground transition-colors duration-150 hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
  >
    <span className="text-box-trim">{to}</span>
    <I.ExternalLink className="h-3 w-3 shrink-0 text-muted-foreground" />
  </Link>
);

function useAdminPicker<TItem, TSelected = TItem[]>(
  queryKey: readonly unknown[],
  endpoint: string,
  enabled: boolean,
  select?: (items: TItem[]) => TSelected,
) {
  return useQuery<TItem[], Error, TSelected>({
    queryKey,
    enabled,
    staleTime: 60_000,
    queryFn: ({ signal }) => fetchList<TItem>(endpoint, { per_page: 100 }, signal),
    select,
  });
}

export function useAdminGroupsPicker<TSelected = T.AdminGroup[]>(
  enabled: boolean,
  select?: (groups: T.AdminGroup[]) => TSelected,
) {
  return useAdminPicker(ADMIN_GROUPS_ALL_KEY, '/api/v1/admin/groups', enabled, select);
}

export function useAdminStoragesPicker<TSelected = T.AdminStorage[]>(
  enabled: boolean,
  select?: (storages: T.AdminStorage[]) => TSelected,
) {
  return useAdminPicker(ADMIN_STORAGES_ALL_KEY, '/api/v1/admin/storages', enabled, select);
}

export const Thumb = (p: {
  src: string;
  alt: string;
  th?: string | null;
  title: RN;
  sub: RN;
  monoTitle?: boolean;
  onClick: () => void;
}) => (
  <div className="flex items-center gap-3">
    <button
      type="button"
      aria-label={p.alt}
      onClick={p.onClick}
      className="hit-target flex h-11 w-11 shrink-0 items-center justify-center overflow-hidden rounded-inset-1 border border-border bg-muted text-muted-foreground transition-[border-color,transform] duration-150 ease-snappy hover:border-border-strong active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      {p.src ? (
        <ThumbHashImage src={p.src} alt={p.alt} thumbhash={p.th} className="h-full w-full" />
      ) : (
        <I.ShieldAlert className="h-4 w-4 shrink-0" />
      )}
    </button>
    <div className="min-w-0 max-w-52 space-y-1">
      <p
        className={cn(
          'truncate text-xs font-medium leading-snug text-foreground',
          p.monoTitle && 'font-mono tabular-nums',
        )}
      >
        {p.title}
      </p>
      <p
        className={cn(
          'truncate text-xs leading-snug text-muted-foreground',
          !p.monoTitle && 'font-mono tabular-nums',
        )}
      >
        {p.sub}
      </p>
    </div>
  </div>
);

type StrKey<D> = Extract<keyof D, string>;

export function mkCols<D extends object>(t: TFn, lang: string) {
  const col = <K extends StrKey<D>>(k: K, header: string, render?: (r: D) => RN): Col<D> => ({
    accessorKey: k,
    header,
    cell: (r) =>
      render ? render(r) : <span className="text-xs text-foreground">{str(r[k]) || '—'}</span>,
  });
  const custom = (id: string, header: string, cell: (r: D) => RN): Col<D> => ({
    id,
    header,
    enableSorting: false,
    cell,
  });
  const time = (v: unknown) => (v ? formatDateTime(String(v), lang) : null);
  const dt = <K extends StrKey<D>>(
    k: K,
    header = t('common.createdAt'),
    pick?: (r: D) => unknown,
  ) =>
    col(k, header, (r) => (
      <span className="text-xs text-muted-foreground tabular-nums">
        {time(pick ? pick(r) : r[k]) ?? '—'}
      </span>
    ));
  const perm = <K extends StrKey<D>>(k: K, header: string) =>
    col(k, header, (r) => (
      <span className="text-xs text-muted-foreground tabular-nums">
        {time(r[k]) ?? t('common.permanent')}
      </span>
    ));
  const mono = <K extends StrKey<D>>(k: K, header: string, cls?: string) =>
    col(k, header, (r) => K.mono(str(r[k]) || '—', cls));
  const sub = <K extends StrKey<D>, SK extends StrKey<D>>(k: K, header: string, subK: SK) =>
    col(k, header, (r) => K.sub(str(r[k]) || '—', str(r[subK]) || undefined));
  const en = <K extends StrKey<D>>(
    k: K,
    map: StatusMap,
    header = t('common.status'),
    fb?: string,
  ) => col(k, header, (r) => enumBadge(map, String(r[k] ?? ''), t, fb));
  const on = (..._guard: 'is_enabled' extends keyof D ? [] : [never]): Col<D> => ({
    accessorKey: 'is_enabled',
    header: t('common.status'),
    cell: (r) => onOff(t, 'is_enabled' in r ? r.is_enabled : undefined),
  });
  const end = (render: (r: D) => RN, cls: string): Col<D> => ({
    id: 'actions',
    enableSorting: false,
    header: () => <span className="sr-only">{t('common.actions')}</span>,
    cell: (r) => <div className={cls}>{render(r)}</div>,
  });
  return {
    col,
    custom,
    dt,
    perm,
    mono,
    sub,
    en,
    on,
    acts: (items: (r: D) => K.RowMenuItem[]) =>
      end((r) => <K.RowMenu items={items(r)} label={t('common.actions')} />, 'flex justify-end'),
    right: (render: (r: D) => RN) =>
      end(render, 'gap-bridge-row flex items-center justify-end gap-1'),
  };
}

export function useProviderSchemaModal<
  TItem extends { id: string; provider: string; options?: Rec },
  D extends Rec & { provider: string },
>(opts: {
  rawSchemas: ProviderSchema[] | undefined;
  scope: DriverSchemaScope;
  t: TFn;
  language: string;
  defaultProvider?: string;
  initForm: (row: TItem | null, firstProvider?: string) => D;
}) {
  const { rawSchemas, scope, t, language, defaultProvider = '', initForm } = opts;
  const [open, setOpen] = React.useState(false);
  const [editing, setEditing] = React.useState<TItem | null>(null);
  const [form, setForm] = React.useState<D>(() => initForm(null));
  const [draftOpts, setDraftOpts] = React.useState<Rec | undefined>();
  const [draftVer, setDraftVer] = React.useState(0);

  const schemas = React.useMemo(
    () => localizeProviderSchemas(rawSchemas ?? [], t, scope, language),
    [rawSchemas, t, scope, language],
  );
  const selected = schemas.find((s) => s.provider === form.provider) ?? schemas[0];
  const effectiveProvider = form.provider || selected?.provider || defaultProvider;
  const providerOptions = React.useMemo(
    () => schemas.map((sc): [string, string] => [sc.provider, sc.label]),
    [schemas],
  );

  const openModal = (row: TItem | null) => {
    setEditing(row);
    setForm(initForm(row, schemas[0]?.provider));
    setDraftOpts(row?.options ? { ...row.options } : undefined);
    setDraftVer((v) => v + 1);
    setOpen(true);
  };

  const replaceDraftOpts = (next: Rec) => {
    setDraftOpts(next);
    setDraftVer((v) => v + 1);
  };

  const save = async (
    mutation: ReturnType<typeof useApiMutation>,
    baseUrl: string,
    body: Rec | null,
  ) => {
    if (!body) return;
    try {
      if (editing) {
        await mutation.put(`${baseUrl}/${editing.id}`, body);
      } else {
        await mutation.post(baseUrl, body);
      }
      setOpen(false);
    } catch {
      /* error toast already shown; keep modal open with user draft */
    }
  };

  const modalProps = {
    open,
    onOpenChange: setOpen,
    editingId: editing?.id ?? null,
    selected,
    draftOpts,
    draftVer,
    values: { ...form, provider: effectiveProvider },
    onChange: (k: string, v: unknown) => {
      setForm((prev) => ({ ...prev, [k]: v }));
      if (k === 'provider') setDraftOpts(undefined);
    },
  };

  return {
    editing,
    form,
    schemas,
    selected,
    effectiveProvider,
    providerOptions,
    openModal,
    replaceDraftOpts,
    save,
    modalProps,
  };
}

export interface ProviderSchemaModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: RN;
  editingId?: string | null;
  selected?: T.LocalizedProviderSchema;
  draftOpts?: Rec;
  draftVer: number;
  fields: ReadonlyArray<FormFieldSpec>;
  values: Rec;
  onChange: (key: string, val: unknown) => void;
  idPrefix?: string;
  top?: RN;
  schemaHeading?: string;
  filterField?: (field: SchemaField, values: Rec) => boolean;
  isSubmitting?: boolean;
  onSubmit: (options: Rec) => Promise<void> | void;
  extraActions?: (getValues: () => Rec) => RN;
}

export function ProviderSchemaModal(p: ProviderSchemaModalProps) {
  return (
    <K.Modal
      open={p.open}
      onOpenChange={p.onOpenChange}
      title={p.title}
      className="vercel-elevated w-[calc(100%-1.5rem)] max-w-2xl sm:w-[calc(100%-2rem)]"
    >
      <div className="space-y-6">
        {p.top}
        <FormGrid
          idPrefix={p.idPrefix}
          cols={2}
          values={p.values}
          fields={p.fields}
          onChange={p.onChange}
        />
        {p.selected && (
          <div className="space-y-4 border-t border-border pt-6">
            <p className="type-vercel-mono text-box-trim text-muted-foreground">
              {p.schemaHeading ?? p.selected.label}
            </p>
            <SchemaForm
              key={`${p.editingId ?? 'new'}-${p.selected.provider}-${p.draftVer}`}
              fields={p.selected.fields}
              initialValues={p.draftOpts}
              columns={2}
              filterField={p.filterField}
              isSubmitting={p.isSubmitting}
              onCancel={() => p.onOpenChange(false)}
              onSubmit={p.onSubmit}
              extraActions={p.extraActions}
            />
          </div>
        )}
      </div>
    </K.Modal>
  );
}

export function Repeater<Item>(p: {
  label?: RN;
  add: string;
  items: readonly Item[];
  set: (items: Item[]) => void;
  blank: Item;
  min?: number;
  max?: number;
  head?: RN;
  foot?: RN;
  className?: string;
  listCls?: string;
  rowCls?: string;
  addVariant?: K.ButtonVariant;
  addCls?: string;
  addPosition?: 'header' | 'footer';
  hideAddAtMax?: boolean;
  delIcon?: K.IconLike;
  delCls?: string;
  customDelete?: boolean;
  row: (item: Item, patch: (u: Partial<Item>) => void, delBtn: RN) => RN;
}) {
  const { t } = useTranslation();
  const uid = React.useId();
  const { items, set } = p;
  const [rowKeys, setRowKeys] = React.useState<{ seq: number; keys: string[] }>(() => ({
    seq: items.length,
    keys: items.map((_, n) => `${uid}-${n}`),
  }));
  let keys = rowKeys.keys;
  if (keys.length !== items.length) {
    let seq = rowKeys.seq;
    keys =
      items.length > keys.length
        ? [...keys, ...Array.from({ length: items.length - keys.length }, () => `${uid}-${seq++}`)]
        : keys.slice(0, items.length);
    setRowKeys({ seq, keys });
  }
  const atMax = p.max !== undefined && items.length >= p.max;
  const showAdd = !(p.hideAddAtMax && atMax);
  const addBtn = showAdd ? (
    <K.Button
      variant={p.addVariant ?? 'outline'}
      size="sm"
      icon={I.Plus}
      disabled={atMax}
      className={cn('hit-target text-box-trim font-normal', p.addCls)}
      onClick={() => {
        if (atMax) return;
        setRowKeys((prev) => ({ seq: prev.seq + 1, keys: [...prev.keys, `${uid}-${prev.seq}`] }));
        set([...items, p.blank]);
      }}
    >
      {p.add}
    </K.Button>
  ) : null;
  const entries = items.map((item, idx) => ({
    item,
    idx,
    key: keys[idx] ?? `${uid}-e-${idx}`,
  }));
  const rows = entries.map(({ item: it, idx: i, key }) => {
    const delBtn = (
      <K.Button
        variant="ghost"
        size="icon-sm"
        icon={p.delIcon ?? <I.Trash2 className="h-4 w-4 text-destructive" />}
        label={t('common.delete')}
        disabled={items.length <= (p.min ?? 0)}
        className={cn('hit-target', p.delCls)}
        onClick={() => {
          setRowKeys((prev) => ({ ...prev, keys: prev.keys.filter((_, j) => j !== i) }));
          set(items.filter((_, j) => j !== i));
        }}
      />
    );
    return (
      <div key={key} className={p.rowCls}>
        {p.row(it, (u) => set(items.map((x, j) => (j === i ? { ...x, ...u } : x))), delBtn)}
        {!p.customDelete && delBtn}
      </div>
    );
  });
  return (
    <div className={cn('space-y-3', p.className)}>
      {p.addPosition !== 'footer' && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          {p.label !== undefined && (
            <K.Label className="type-vercel-mono text-box-trim text-muted-foreground">
              {p.label}
            </K.Label>
          )}
          {addBtn}
        </div>
      )}
      {p.head}
      {p.listCls ? <div className={p.listCls}>{rows}</div> : rows}
      {p.addPosition === 'footer' && addBtn}
      {p.foot}
    </div>
  );
}
