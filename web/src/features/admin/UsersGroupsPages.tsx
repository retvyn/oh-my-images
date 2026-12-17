import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { Link } from 'react-router';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { StatBar } from '@/components/media';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import { useApiMutation } from '@/components/shell/queries';
import { type StatusMap, toOpts } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  arr,
  idempOpt,
  numOr,
  type Opt,
  useAdminT,
  useOptimisticPagedDelete,
} from '@/features/admin/admin-helpers';
import {
  act,
  delAct,
  editAct,
  fEn,
  mkCols,
  str,
  sub,
  useAdminGroupsPicker,
  useAdminStoragesPicker,
  when,
} from '@/features/admin/crud';
import { api, type DriverCategory, fetchList } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import type * as T from '@/lib/types';
import { toggleArrayItem } from '@/lib/utils';

const NONE = '__none__';

const drvOpts = (ds: T.AdminDriver[]) => ds.map((d): Opt => [d.id, `${d.name} (${d.provider})`]);

const useDrivers = (cat: DriverCategory, enabled: boolean) =>
  useQuery({
    queryKey: ['admin', 'drivers', 'sel', cat],
    enabled,
    staleTime: 60_000,
    queryFn: ({ signal }) =>
      fetchList<T.AdminDriver>(`/api/v2/admin/drivers?category=${cat}`, { per_page: 100 }, signal),
    select: (ds) => ds.filter((d) => d.is_enabled),
  }).data ?? [];

const noDrivers = (msg: string, to: string) => (
  <div className="flex flex-wrap items-center justify-between gap-2 rounded-card border border-dashed border-border bg-subtle px-3 py-2 text-xs text-muted-foreground">
    <span>{msg}</span>
    <Link
      to={to}
      className="hit-target inline-flex items-center font-mono font-medium text-foreground underline underline-offset-4"
    >
      {to}
    </Link>
  </div>
);

const USER_ROLE: StatusMap = {
  user: ['secondary', 'admin.users.roleUser'],
  admin: ['default', 'admin.users.roleAdmin'],
};
const USER_STAT: StatusMap = {
  '1': ['success', 'common.active'],
  '0': ['destructive', 'common.frozen'],
};

type UserDraft = {
  username: string;
  nickname: string;
  email: string;
  phone: string;
  password: string;
  role: string;
  status: string;
  group_id: string;
  base_capacity: number;
};

const userToDraft = (u: T.AdminUser | null): UserDraft => ({
  username: u?.username ?? '',
  nickname: u?.nickname ?? '',
  email: u?.email ?? '',
  phone: u?.phone ?? '',
  password: '',
  role: u?.role ?? 'user',
  status: String(u?.status ?? 1),
  group_id: u ? u.group_id || NONE : '',
  base_capacity: u?.base_capacity ?? 5368709120,
});

export function UsersPage() {
  const { t, tx, i18n } = useAdminT('admin.users');
  const m = useApiMutation(['admin', 'users'], ['admin', 'photo-exports']);
  const delMut = useOptimisticPagedDelete<T.AdminUser>(['admin', 'users'], '/api/v2/admin/users', {
    successMessage: t('common.deletedSuccess'),
    invalidateKeys: [['admin', 'photo-exports']],
  });
  const C = mkCols<T.AdminUser>(t, i18n.language);
  const mod = useEntityModal<T.AdminUser, UserDraft>(userToDraft);
  const [clear, setClear] = React.useState<T.AdminUser | null>(null);
  const groupsQ = useAdminGroupsPicker(mod.open, (gs) => ({
    defaultId: gs.find((g) => g.is_default)?.id,
    options: toOpts(gs, (g) => g.name, [NONE, '—']),
  }));

  const effectiveGroupId =
    mod.draft.v.group_id || (mod.editing ? NONE : (groupsQ.data?.defaultId ?? NONE));
  const formValues = { ...mod.draft.v, group_id: effectiveGroupId };

  const fields: FormFieldSpec[] = [
    {
      name: 'username',
      label: t('auth.username'),
      type: 'text',
      required: true,
      disabled: Boolean(mod.editing),
    },
    { name: 'nickname', label: t('profile.nickname'), type: 'text' },
    { name: 'email', label: t('auth.email'), type: 'text' },
    { name: 'phone', label: t('auth.phone'), type: 'text' },
    {
      name: 'password',
      label: t('auth.password'),
      type: 'password',
      required: !mod.editing,
      span: true,
    },
    { name: 'role', label: tx('role'), type: 'select', map: USER_ROLE },
    { name: 'status', label: t('common.status'), type: 'select', map: USER_STAT },
    {
      name: 'group_id',
      label: tx('group'),
      type: 'select',
      span: true,
      options: groupsQ.data?.options ?? [[NONE, '—']],
    },
    { name: 'base_capacity', label: tx('baseCapacity'), type: 'capacity', span: true },
  ];

  const save = () => {
    const f = mod.draft.v;
    const body = {
      username: str(f.username),
      nickname: str(f.nickname),
      email: str(f.email) || undefined,
      phone: str(f.phone) || undefined,
      role: str(f.role) || 'user',
      status: numOr(f.status, 1),
      base_capacity: numOr(f.base_capacity, 5368709120),
      group_id: effectiveGroupId === NONE ? undefined : effectiveGroupId,
      ...(str(f.password) ? { password: f.password } : {}),
    };
    const editing = mod.editing;
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(`/api/v2/admin/users/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v2/admin/users', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.AdminUser>
        queryKey={['admin', 'users']}
        endpoint="/api/v2/admin/users"
        getRowId={(r) => r.id}
        exportResourceType="users"
        filters={[
          fEn('role', tx('role'), USER_ROLE, t),
          fEn('status', t('common.status'), USER_STAT, t),
        ]}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createUser')}
          </K.Button>
        }
        columns={[
          C.col('username', t('auth.username'), (u) => (
            <div className="min-w-36">
              {sub(
                <>
                  {u.username}{' '}
                  <span className="text-xs text-muted-foreground">
                    {u.nickname && `(${u.nickname})`}
                  </span>
                </>,
                u.email || (u.phone ? <span className="tabular-nums">{u.phone}</span> : '—'),
              )}
            </div>
          )),
          C.en('role', USER_ROLE, tx('role')),
          C.en('status', USER_STAT),
          C.col('group_name', tx('group')),
          C.col('used_capacity', tx('capacity'), (u) => {
            const tot = Math.max(1, u.total_capacity || u.base_capacity || 1);
            return (
              <StatBar
                left={formatBytes(u.used_capacity || 0)}
                right={<span className="text-muted-foreground">{formatBytes(tot)}</span>}
                pct={Math.round(((u.used_capacity || 0) / tot) * 100)}
              />
            );
          }),
          C.dt('last_login_at', tx('lastLogin')),
          C.dt('created_at'),
          C.acts((u) => [
            editAct(t, () => mod.openFor(u)),
            act(tx('exportPhotosZip'), I.Archive, () =>
              m.fire(
                ({ idempotencyKey }) =>
                  api.post(
                    '/api/v2/admin/photo-exports',
                    { target_user_id: u.id },
                    idempOpt(idempotencyKey),
                  ),
                tx('exportZipQueued'),
                undefined,
                { idempotencyKey: true },
              ),
            ),
            act(tx('deleteAllPhotos'), I.ImageOff, () => setClear(u)),
            delAct(t, () =>
              delMut.confirmOne(u.id, tx('deleteUserConfirm', { username: u.username })),
            ),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="max-w-lg"
        title={tx(mod.editing ? 'editUser' : 'createUser')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid
          idPrefix="adm-user-"
          cols={2}
          fields={fields}
          values={formValues}
          onChange={mod.draft.bind.onChange}
        />
      </K.Modal>
      <K.Modal
        {...K.bindOpen(clear, setClear)}
        className="max-w-md"
        title={tx('deleteAllPhotosTitle')}
        description={tx('deleteAllPhotosDesc', { username: clear?.username ?? '' })}
        footer={
          <>
            <K.Button variant="outline" onClick={() => setClear(null)}>
              {t('common.cancel')}
            </K.Button>
            <K.Button
              variant="destructive"
              loading={m.isPending}
              onClick={() =>
                clear &&
                m.fire(
                  ({ idempotencyKey }) =>
                    api.delete(
                      `/api/v2/admin/users/${clear.id}/photos`,
                      undefined,
                      idempOpt(idempotencyKey),
                    ),
                  tx('photosCleared'),
                  () => setClear(null),
                  { idempotencyKey: true },
                )
              }
            >
              {t('common.confirm')}
            </K.Button>
          </>
        }
      />
    </PageHeader>
  );
}

const GRP_BOOLS = [
  'allow_rehandle',
  'allow_album_password',
  'skip_image_handle',
  'delete_photos_on_expiry',
] as const;
const RATES = ['per_minute', 'per_hour', 'per_day'] as const;
const DEF_RATES: T.GroupRateLimits = { per_minute: 20, per_hour: 200, per_day: 1000 };
const DEF_EXT = ['jpg', 'jpeg', 'png', 'gif', 'webp', 'avif'];
const DEF_DRV = '__default__';

function DriverChain(p: { ids: string[]; pool: T.AdminDriver[]; set: (ids: string[]) => void }) {
  const { t, tx } = useAdminT('admin.groupsPage');
  const byId = new Map(p.pool.map((d) => [d.id, d]));
  const move = (i: number, d: number) => {
    const n = [...p.ids];
    n.splice(i + d, 0, ...n.splice(i, 1));
    p.set(n);
  };
  const rest = p.pool.filter((d) => !p.ids.includes(d.id));
  return (
    <div className="space-y-2">
      {p.ids.length > 0 && (
        <div className="space-y-1 rounded-card border border-border bg-subtle p-1">
          {p.ids.map((id, i) => {
            const d = byId.get(id);
            const itemName = d?.name ?? id;
            return (
              <div
                key={id}
                className="stagger-item flex items-center gap-2 rounded-inset-1 px-2 py-1 text-xs transition-colors hover:bg-muted"
              >
                <span className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-border bg-badge-surface font-mono text-eyebrow font-medium tabular-nums text-box-trim">
                  {i + 1}
                </span>
                <span className="min-w-0 flex-1 truncate font-medium">{itemName}</span>
                {d && (
                  <K.Badge
                    variant="outline"
                    className="font-mono text-eyebrow tabular-nums text-box-trim"
                  >
                    {d.provider}
                  </K.Badge>
                )}
                <div className="gap-bridge-row flex items-center gap-1">
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={I.ChevronUp}
                    label={tx('moveUp')}
                    disabled={i === 0}
                    className="hit-target"
                    onClick={() => move(i, -1)}
                  />
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={I.ChevronDown}
                    label={tx('moveDown')}
                    disabled={i === p.ids.length - 1}
                    className="hit-target"
                    onClick={() => move(i, 1)}
                  />
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={I.X}
                    label={t('common.removeItem', { item: itemName })}
                    className="hit-target"
                    onClick={() => p.set(p.ids.filter((x) => x !== id))}
                  />
                </div>
              </div>
            );
          })}
        </div>
      )}
      {rest.length > 0 && (
        <K.SelectField
          value="__add__"
          onChange={(v) => v !== '__add__' && p.set([...p.ids, v])}
          options={[['__add__', tx('addScanDriver')], ...drvOpts(rest)]}
          aria-label={tx('addScanDriver')}
        />
      )}
    </div>
  );
}

type GroupDraft = {
  name: string;
  intro: string;
  is_default: boolean;
  is_guest: boolean;
  max_file_size_bytes: number;
  concurrent_upload_limit: number;
  allowed_extensions: string[];
  per_minute: number;
  per_hour: number;
  per_day: number;
  allow_rehandle: boolean;
  allow_album_password: boolean;
  skip_image_handle: boolean;
  delete_photos_on_expiry: boolean;
  expiry_retention_secs: number | null;
  handle_driver_id: string;
  rehandle_driver_ids: string[];
  scan_driver_ids: string[];
  storage_ids: string[];
};

const groupToDraft = (g: T.AdminGroup | null): GroupDraft => {
  const o: Partial<T.GroupOptions> = g?.options ?? {};
  const hrs = o.expiry_retention_hours ?? 168;
  return {
    name: g?.name ?? '',
    intro: g?.intro ?? '',
    is_default: Boolean(g?.is_default),
    is_guest: Boolean(g?.is_guest),
    max_file_size_bytes: o.max_file_size_bytes ?? 20 * 1024 * 1024,
    concurrent_upload_limit: o.concurrent_upload_limit ?? 5,
    allowed_extensions: Array.isArray(o.allowed_extensions) ? o.allowed_extensions : [...DEF_EXT],
    per_minute: o.rate_limits?.per_minute ?? DEF_RATES.per_minute,
    per_hour: o.rate_limits?.per_hour ?? DEF_RATES.per_hour,
    per_day: o.rate_limits?.per_day ?? DEF_RATES.per_day,
    allow_rehandle: Boolean(o.allow_rehandle),
    allow_album_password: Boolean(o.allow_album_password),
    skip_image_handle: Boolean(o.skip_image_handle),
    delete_photos_on_expiry: Boolean(o.delete_photos_on_expiry),
    expiry_retention_secs: hrs > 0 ? hrs * 3600 : null,
    handle_driver_id: o.handle_driver_id || DEF_DRV,
    rehandle_driver_ids: arr(o.rehandle_driver_ids),
    scan_driver_ids: arr(o.scan_driver_ids),
    storage_ids: arr(g?.storage_ids),
  };
};

export function GroupsPage() {
  const { t, tx, i18n } = useAdminT('admin.groupsPage');
  const m = useApiMutation(['admin', 'groups']);
  const delMut = useOptimisticPagedDelete<T.AdminGroup>(
    ['admin', 'groups'],
    '/api/v2/admin/groups',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.AdminGroup>(t, i18n.language);
  const mod = useEntityModal<T.AdminGroup, GroupDraft>(groupToDraft);
  const storagesQ = useAdminStoragesPicker(mod.open, (ss) =>
    ss.map((s) => ({ id: s.id, label: s.name, badge: s.provider })),
  );
  const handleDrv = useDrivers('handle', mod.open);
  const scanDrv = useDrivers('scan', mod.open);
  const f = mod.draft.v;

  const fields: FormFieldSpec[] = [
    { name: 'name', label: tx('name'), type: 'text', required: true },
    { name: 'intro', label: tx('intro'), type: 'text' },
    { name: 'is_default', label: tx('isDefault'), type: 'switch' },
    { name: 'is_guest', label: tx('isGuest'), type: 'switch' },
    { name: 'max_file_size_bytes', label: tx('maxFileSize'), type: 'capacity' },
    {
      name: 'concurrent_upload_limit',
      label: tx('concurrency'),
      type: 'number',
      min: 1,
      max: 32,
    },
    { name: 'allowed_extensions', label: tx('allowedExt'), type: 'tags', span: true },
    { name: 'per_minute', label: tx('perMinute'), type: 'number', min: 0 },
    { name: 'per_hour', label: tx('perHour'), type: 'number', min: 0 },
    { name: 'per_day', label: tx('perDay'), type: 'number', min: 0 },
    { name: 'skip_image_handle', label: tx('skipImageHandle'), type: 'switch' },
    ...when<FormFieldSpec>(!f.skip_image_handle, {
      name: 'handle_driver_id',
      label: tx('handleDriver'),
      type: 'select',
      span: true,
      options: [[DEF_DRV, tx('handleDriverDefault')], ...drvOpts(handleDrv)],
    }),
    { name: 'allow_rehandle', label: tx('allowRehandle'), type: 'switch' },
    { name: 'allow_album_password', label: tx('allowAlbumPassword'), type: 'switch' },
    { name: 'delete_photos_on_expiry', label: tx('deleteOnExpiry'), type: 'switch' },
    ...when<FormFieldSpec>(f.delete_photos_on_expiry, {
      name: 'expiry_retention_secs',
      label: tx('expiryRetention'),
      type: 'duration',
      span: true,
    }),
  ];

  const save = () => {
    const secs = f.expiry_retention_secs == null ? 0 : Number(f.expiry_retention_secs);
    const hId = str(f.handle_driver_id);
    const body = {
      name: str(f.name),
      intro: str(f.intro),
      is_default: Boolean(f.is_default),
      is_guest: Boolean(f.is_guest),
      storage_ids: arr(f.storage_ids),
      options: {
        max_file_size_bytes: numOr(f.max_file_size_bytes, 0, { min: 0 }),
        concurrent_upload_limit: numOr(f.concurrent_upload_limit, 1, { min: 1 }),
        allowed_extensions: arr(f.allowed_extensions).map((s) =>
          s.toLowerCase().replace(/^\./, ''),
        ),
        rate_limits: Object.fromEntries(RATES.map((k) => [k, numOr(f[k], 0, { min: 0 })])),
        ...Object.fromEntries(GRP_BOOLS.map((k) => [k, Boolean(f[k])])),
        expiry_retention_hours: secs > 0 ? Math.max(1, Math.round(secs / 3600)) : 0,
        handle_driver_id: f.skip_image_handle || hId === DEF_DRV ? '' : hId,
        rehandle_driver_ids: f.allow_rehandle ? arr(f.rehandle_driver_ids) : [],
        scan_driver_ids: arr(f.scan_driver_ids),
      },
    };
    const editing = mod.editing;
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(`/api/v2/admin/groups/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v2/admin/groups', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  const storageItems = storagesQ.data ?? [];
  const rehandle = arr(f.rehandle_driver_ids);

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.AdminGroup>
        queryKey={['admin', 'groups']}
        endpoint="/api/v2/admin/groups"
        getRowId={(r) => r.id}
        exportResourceType="groups"
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createGroup')}
          </K.Button>
        }
        columns={[
          C.col('name', tx('name'), (g) => {
            const scans = g.options?.scan_driver_ids?.length ?? 0;
            return sub(
              <span className="flex flex-wrap items-center gap-2">
                {g.name}
                {g.is_default && (
                  <K.Badge variant="success" className="text-box-trim">
                    {t('common.default')}
                  </K.Badge>
                )}
                {g.is_guest && (
                  <K.Badge variant="info" className="text-box-trim">
                    {t('common.guest')}
                  </K.Badge>
                )}
                {scans > 0 && (
                  <K.Badge variant="outline" className="tabular-nums text-box-trim">
                    {tx('scanChainBadge', { count: scans })}
                  </K.Badge>
                )}
              </span>,
              g.intro,
            );
          }),
          C.custom('max_file_size', tx('maxFileSize'), (g) => (
            <span className="font-mono text-xs tabular-nums">
              {formatBytes(g.options?.max_file_size_bytes ?? 0)}
            </span>
          )),
          C.custom('concurrency', tx('concurrency'), (g) => (
            <span className="font-mono text-xs tabular-nums">
              {g.options?.concurrent_upload_limit ?? 0}
            </span>
          )),
          C.custom('rl', tx('rateLimits'), (g) => {
            const r = g.options?.rate_limits;
            return (
              <span className="font-mono text-xs tabular-nums text-muted-foreground">
                {r ? `${r.per_minute}/m · ${r.per_hour}/h · ${r.per_day}/d` : '—'}
              </span>
            );
          }),
          C.dt('created_at'),
          C.acts((g) => [
            editAct(t, () => mod.openFor(g)),
            delAct(t, () => delMut.confirmOne(g.id, tx('deleteConfirm', { name: g.name }))),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="max-w-2xl"
        title={tx(mod.editing ? 'editGroup' : 'createGroup')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid idPrefix="grp-" cols={2} fields={fields} {...mod.draft.bind} />
        {storageItems.length > 0 && (
          <K.Field label={tx('boundStorages')}>
            <K.CheckGrid
              prefix="gs"
              selected={arr(f.storage_ids)}
              items={storageItems}
              onToggle={(id) =>
                mod.draft.set('storage_ids', toggleArrayItem(arr(f.storage_ids), id))
              }
            />
          </K.Field>
        )}
        <div className="space-y-6">
          {Boolean(f.allow_rehandle) && (
            <K.Field label={tx('rehandleDrivers')}>
              {handleDrv.length > 0 ? (
                <K.CheckGrid
                  prefix="grh"
                  selected={rehandle}
                  onToggle={(id) =>
                    mod.draft.set('rehandle_driver_ids', toggleArrayItem(rehandle, id))
                  }
                  items={handleDrv.map((d) => ({ id: d.id, label: d.name, badge: d.provider }))}
                />
              ) : (
                noDrivers(tx('noHandleDrivers'), '/admin/drivers/handle')
              )}
            </K.Field>
          )}
          <K.Field label={tx('scanDrivers')}>
            {scanDrv.length > 0 ? (
              <DriverChain
                ids={arr(f.scan_driver_ids)}
                pool={scanDrv}
                set={(v) => mod.draft.set('scan_driver_ids', v)}
              />
            ) : (
              noDrivers(tx('noScanDrivers'), '/admin/drivers/scan')
            )}
          </K.Field>
        </div>
      </K.Modal>
    </PageHeader>
  );
}
