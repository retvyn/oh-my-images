import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { StatBar } from '@/components/media';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import { useApiMutation, useOptimisticMutation } from '@/components/shell/queries';
import { enumBadge, toOpts } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  idempOpt,
  okIcon,
  patchPagedItem,
  stat,
  useAdminT,
  useOptimisticPagedDelete,
} from '@/features/admin/admin-helpers';
import {
  act,
  DANGER,
  delAct,
  editAct,
  fEn,
  fSel,
  mkCols,
  mono,
  pathLink,
  str,
  sub,
  Thumb,
  useAdminStoragesPicker,
  when,
} from '@/features/admin/crud';
import { api, fetchList } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import type * as T from '@/lib/types';
import { resolveAbsoluteUrl } from '@/lib/utils';

const REPORT_STAT = stat(
  'admin.reportsAdmin.status',
  'pending:warning resolved:success dismissed:secondary',
);
const VIOL_STAT = stat(
  'admin.violationsAdmin.status',
  'pending:warning confirmed:destructive restored:success',
);
const EXP_STAT = stat(
  '',
  'pending:secondary running:info uploading:info completed:success failed:destructive',
);

type AlbumDraft = {
  name: string;
  intro: string;
  is_public: boolean;
  password: string;
  clear_password: boolean;
};

const albumToDraft = (a: T.AlbumItem | null): AlbumDraft => ({
  name: a?.name ?? '',
  intro: a?.intro ?? '',
  is_public: Boolean(a?.is_public),
  password: '',
  clear_password: false,
});

export function AlbumsPage() {
  const { t, tx, i18n } = useAdminT('admin.albumsAdmin');
  const m = useApiMutation(['admin', 'albums']);
  const clearPwdMut = useOptimisticMutation<unknown, string>({
    queryKey: ['admin', 'albums'],
    idempotencyKey: true,
    successMessage: tx('passwordCleared'),
    mutationFn: (id, { idempotencyKey }) =>
      api.put(
        `/api/v1/admin/albums/${id}`,
        { clear_password: true, password: '' },
        idempOpt(idempotencyKey),
      ),
    update: (prev, id) =>
      patchPagedItem<T.AlbumItem>(prev, (it) => it.id === id, { has_password: false }),
  });
  const delMut = useOptimisticPagedDelete<T.AlbumItem>(
    ['admin', 'albums'],
    '/api/v1/admin/albums',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.AlbumItem>(t, i18n.language);
  const mod = useEntityModal<T.AlbumItem, AlbumDraft>(albumToDraft);
  const f = mod.draft.v;

  const fields: FormFieldSpec[] = [
    { name: 'name', label: t('albums.name'), type: 'text', required: true },
    { name: 'intro', label: t('albums.intro'), type: 'textarea' },
    { name: 'is_public', label: t('albums.isPublic'), type: 'switch' },
    {
      name: 'password',
      label: t('albums.newPassword'),
      type: 'password',
      disabled: Boolean(f.clear_password),
    },
    ...when<FormFieldSpec>(mod.editing?.has_password, {
      name: 'clear_password',
      label: tx('clearPassword'),
      type: 'switch',
    }),
  ];

  const save = () => {
    const editing = mod.editing;
    if (!editing) return;
    const body = {
      name: str(f.name),
      intro: str(f.intro),
      is_public: Boolean(f.is_public),
      ...(f.clear_password
        ? { clear_password: true, password: '' }
        : str(f.password)
          ? { password: str(f.password) }
          : {}),
    };
    m.fire(
      ({ idempotencyKey }) =>
        api.put(`/api/v1/admin/albums/${editing.id}`, body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.AlbumItem>
        queryKey={['admin', 'albums']}
        endpoint="/api/v1/admin/albums"
        getRowId={(r) => r.id}
        exportResourceType="albums"
        filters={[
          fSel('has_password', tx('passwordFilter'), [
            ['true', tx('passwordLocked')],
            ['false', tx('passwordOpen')],
          ]),
          fSel('is_public', t('viewer.visibilityLabel'), [
            ['true', t('common.public')],
            ['false', t('common.private')],
          ]),
        ]}
        columns={[
          C.sub('name', t('albums.name'), 'intro'),
          C.col('username', tx('owner'), (a) => (
            <span className="text-xs">{a.username || a.owner?.username || '—'}</span>
          )),
          C.col('photo_count', t('admin.nav.photos'), (a) => (
            <span className="text-xs tabular-nums">{a.photo_count}</span>
          )),
          C.col('is_public', t('viewer.visibilityLabel'), (a) => (
            <K.Badge variant={a.is_public ? 'success' : 'secondary'} className="text-box-trim">
              {t(a.is_public ? 'common.public' : 'common.private')}
            </K.Badge>
          )),
          C.col('has_password', tx('passwordFilter'), (a) =>
            a.has_password ? (
              <K.Badge variant="warning" icon={I.Lock} className="text-box-trim">
                {tx('passwordLocked')}
              </K.Badge>
            ) : (
              <span className="text-xs text-muted-foreground">{tx('passwordOpen')}</span>
            ),
          ),
          C.dt('created_at'),
          C.acts((a) => [
            editAct(t, () => mod.openFor(a)),
            ...when(
              a.has_password,
              act(tx('clearPassword'), I.LockOpen, () => {
                if (window.confirm(tx('clearPasswordConfirm', { name: a.name }))) {
                  clearPwdMut.mutate(a.id);
                }
              }),
            ),
            delAct(t, () => delMut.confirmOne(a.id, tx('deleteConfirm', { name: a.name }))),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
        title={t('common.edit')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid cols={1} fields={fields} {...mod.draft.bind} />
      </K.Modal>
    </PageHeader>
  );
}

export function SharesPage() {
  const { t, tx, i18n } = useAdminT('admin.sharesAdmin');
  const delMut = useOptimisticPagedDelete<T.ShareItem>(
    ['admin', 'shares'],
    '/api/v1/admin/shares',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.ShareItem>(t, i18n.language);

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.ShareItem>
        queryKey={['admin', 'shares']}
        endpoint="/api/v1/admin/shares"
        getRowId={(r) => r.id}
        exportResourceType="shares"
        columns={[
          C.col('title', t('shares.shareTitle'), (s) => (
            <div className="flex items-center gap-2 font-medium">
              {s.title || s.slug}
              {s.has_password && (
                <K.Badge variant="warning" icon={I.Lock} className="text-box-trim">
                  {t('albums.lockedBadge')}
                </K.Badge>
              )}
            </div>
          )),
          C.col('slug', tx('slug'), (s) => pathLink(`/s/${s.slug}`)),
          C.col('username', tx('owner')),
          C.col('views', tx('views'), (s) => (
            <span className="inline-flex items-center gap-1 text-xs tabular-nums text-muted-foreground">
              <I.Eye className="h-3 w-3 shrink-0" />
              {s.views}
            </span>
          )),
          C.perm('expires_at', tx('expiresAt')),
          C.dt('created_at'),
          C.right((s) => (
            <div className="gap-bridge-row flex items-center gap-1">
              <K.CopyButton
                value={resolveAbsoluteUrl(`/s/${s.slug}`)}
                label={t('shares.copyLink')}
                className="hit-target"
              />
              <K.Button
                variant="ghost"
                size="icon-sm"
                icon={I.Trash2}
                label={t('common.delete')}
                className="hit-target text-destructive"
                onClick={() =>
                  delMut.confirmOne(s.id, tx('deleteConfirm', { title: s.title || s.slug }))
                }
              />
            </div>
          )),
        ]}
      />
    </PageHeader>
  );
}

export function ReportsPage() {
  const { t, tx, i18n } = useAdminT('admin.reportsAdmin');
  const statusMut = useOptimisticMutation<
    unknown,
    { id: string; status: T.AdminReportItem['status'] }
  >({
    queryKey: ['admin', 'reports'],
    idempotencyKey: true,
    successMessage: t('common.savedSuccess'),
    mutationFn: ({ id, status }, { idempotencyKey }) =>
      api.put(`/api/v1/admin/reports/${id}`, { status }, idempOpt(idempotencyKey)),
    update: (prev, { id, status }) =>
      patchPagedItem<T.AdminReportItem>(prev, (it) => it.id === id, { status }),
  });
  const delMut = useOptimisticPagedDelete<T.AdminReportItem>(
    ['admin', 'reports'],
    '/api/v1/admin/reports',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.AdminReportItem>(t, i18n.language);

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.AdminReportItem>
        queryKey={['admin', 'reports']}
        endpoint="/api/v1/admin/reports"
        getRowId={(r) => r.id}
        exportResourceType="reports"
        filters={[
          fEn('status', t('common.status'), REPORT_STAT, t),
          fSel(
            'target_type',
            tx('target'),
            ['Photo', 'Album', 'Share', 'User'].map((l) => [l.toLowerCase(), l]),
          ),
        ]}
        columns={[
          C.col('target_type', tx('target'), (r) =>
            sub(
              <span className="flex items-center gap-2 text-xs">
                <K.Badge variant="outline" className="font-mono uppercase text-box-trim">
                  {r.target_type}
                </K.Badge>
                <span className="max-w-44 truncate">
                  {r.target_summary || (
                    <span className="font-mono tabular-nums">{r.target_id.slice(0, 8)}</span>
                  )}
                </span>
              </span>,
              <span className="font-mono tabular-nums">{r.target_id}</span>,
            ),
          ),
          C.col('target_username', tx('targetUser'), (r) => {
            const c = r.target_user_report_count ?? 0;
            return (
              <div className="flex flex-wrap items-center gap-2 text-xs font-medium">
                {r.target_username || '—'}
                {c >= 2 ? (
                  <K.Badge
                    variant={c >= 5 ? 'destructive' : 'warning'}
                    className="tabular-nums text-box-trim"
                  >
                    {tx('cumulativeBadge', { count: c })}
                  </K.Badge>
                ) : (
                  <span className="font-normal tabular-nums text-muted-foreground">
                    {tx('cumulativeBadge', { count: c })}
                  </span>
                )}
              </div>
            );
          }),
          C.col('reason', tx('reason'), (r) => (
            <p className="max-w-64 line-clamp-2 text-xs">{r.reason}</p>
          )),
          C.col('reporter_username', tx('reporter'), (r) => (
            <span className="text-xs text-muted-foreground">
              {r.reporter_username || t('common.guest')}
            </span>
          )),
          C.en('status', REPORT_STAT, t('common.status'), 'pending'),
          C.dt('created_at'),
          C.acts((r) => [
            act(tx('markResolved'), okIcon('text-success'), () =>
              statusMut.mutate({ id: r.id, status: 'resolved' }),
            ),
            act(tx('markDismissed'), okIcon('text-muted-foreground', I.XCircle), () =>
              statusMut.mutate({ id: r.id, status: 'dismissed' }),
            ),
            delAct(t, () => delMut.confirmOne(r.id, tx('deleteConfirm'))),
          ]),
        ]}
      />
    </PageHeader>
  );
}

const confPct = (s: number) => (Number.isFinite(s) ? (s <= 1 ? s * 100 : s) : 0);
const confBadge = (s: number, prefix = '') => (
  <K.Badge
    variant={confPct(s) >= 80 ? 'destructive' : confPct(s) >= 50 ? 'warning' : 'secondary'}
    className="tabular-nums text-box-trim"
  >
    <span>
      {prefix}
      <span className="font-mono">{confPct(s).toFixed(1)}%</span>
    </span>
  </K.Badge>
);

export function ViolationsPage() {
  const { t, tx, i18n } = useAdminT('admin.violationsAdmin');
  const m = useApiMutation(['admin', 'violations'], ['admin', 'blocked-hashes']);
  const confirmMut = useOptimisticMutation<unknown, string>({
    queryKey: ['admin', 'violations'],
    idempotencyKey: true,
    successMessage: tx('confirmedSuccess'),
    mutationFn: (id, { idempotencyKey }) =>
      api.post(`/api/v1/admin/violations/${id}/confirm`, undefined, idempOpt(idempotencyKey)),
    update: (prev, id) =>
      patchPagedItem<T.AdminViolationItem>(prev, (it) => it.id === id, {
        review_status: 'confirmed',
      }),
  });
  const restoreMut = useOptimisticMutation<unknown, string>({
    queryKey: ['admin', 'violations'],
    idempotencyKey: true,
    successMessage: tx('restoredSuccess'),
    mutationFn: (id, { idempotencyKey }) =>
      api.post(`/api/v1/admin/violations/${id}/restore`, undefined, idempOpt(idempotencyKey)),
    update: (prev, id) =>
      patchPagedItem<T.AdminViolationItem>(prev, (it) => it.id === id, {
        review_status: 'restored',
      }),
    onSuccess: () => setTarget(null),
  });
  const delMut = useOptimisticPagedDelete<T.AdminViolationItem>(
    ['admin', 'violations'],
    '/api/v1/admin/violations',
    { successMessage: tx('restoredSuccess') },
  );
  const C = mkCols<T.AdminViolationItem>(t, i18n.language);
  const [preview, setPreview] = React.useState<T.AdminViolationItem | null>(null);
  const [target, setTarget] = React.useState<[T.AdminViolationItem, 'restore' | 'delete'] | null>(
    null,
  );
  const src = preview?.preview_url || preview?.photo_url || preview?.thumbnail_url;

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.AdminViolationItem>
        queryKey={['admin', 'violations']}
        endpoint="/api/v1/admin/violations"
        getRowId={(r) => r.id}
        exportResourceType="violations"
        filters={[fEn('review_status', tx('reviewStatus'), VIOL_STAT, t)]}
        columns={[
          C.custom('photo', tx('photo'), (v) => (
            <Thumb
              src={v.thumbnail_url || v.preview_url || v.photo_url || ''}
              alt={v.short_key || v.photo_id}
              th={v.thumbhash}
              title={v.short_key || v.photo_id.slice(0, 8)}
              sub={v.username || t('common.guest')}
              monoTitle
              onClick={() => setPreview(v)}
            />
          )),
          C.col('reason', tx('reason'), (v) =>
            sub(v.reason || '—', v.driver_name, 'max-w-64 text-xs'),
          ),
          C.col('confidence', tx('confidence'), (v) => confBadge(v.confidence)),
          C.en('review_status', VIOL_STAT, tx('reviewStatus'), 'pending'),
          C.dt('created_at'),
          C.acts((v) => [
            act(t('viewer.original'), I.Eye, () => setPreview(v)),
            ...when(
              v.review_status !== 'confirmed',
              act(tx('confirmViolation'), okIcon('text-destructive'), () =>
                confirmMut.mutate(v.id),
              ),
            ),
            ...when(
              v.review_status !== 'restored',
              act(tx('restorePhoto'), okIcon('text-success', I.RotateCcw), () =>
                setTarget([v, 'restore']),
              ),
            ),
            act(tx('banHash'), I.ShieldAlert, () =>
              m.fire(
                () =>
                  api.post('/api/v1/admin/blocked-hashes', {
                    photo_id: v.photo_id,
                    reason: v.reason || 'violation',
                  }),
                tx('banHashSuccess'),
              ),
            ),
            act(tx('deleteAndRestore'), I.Trash2, () => setTarget([v, 'delete']), DANGER),
          ]),
        ]}
      />
      <K.Modal
        {...K.bindOpen(preview, setPreview)}
        className="w-[calc(100%-1.5rem)] max-w-2xl sm:w-[calc(100%-2rem)]"
        icon={okIcon('text-destructive', I.ShieldAlert)}
        title={
          preview && (
            <span className="font-mono tabular-nums">{preview.short_key || preview.photo_id}</span>
          )
        }
        description={preview?.reason}
      >
        {preview && (
          <div className="space-y-3">
            <div className="dark flex max-h-96 items-center justify-center overflow-hidden rounded-card border border-border bg-background p-2">
              {src ? (
                <img
                  src={src}
                  alt={preview.short_key || 'Violation preview'}
                  className="max-h-92 max-w-full rounded-inset-2 object-contain"
                />
              ) : (
                <p className="py-12 text-xs text-muted-foreground">{t('common.noData')}</p>
              )}
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
              <span>
                {tx('owner')}: {preview.username || t('common.guest')}
              </span>
              {confBadge(preview.confidence, `${tx('confidence')}: `)}
            </div>
          </div>
        )}
      </K.Modal>
      <K.Modal
        {...K.bindOpen(target, setTarget)}
        className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
        title={tx('restoreConfirmTitle')}
        footer={
          <>
            <K.Button variant="outline" onClick={() => setTarget(null)}>
              {t('common.cancel')}
            </K.Button>
            <K.Button
              variant={target?.[1] === 'delete' ? 'destructive' : 'default'}
              loading={restoreMut.isPending || delMut.isPending}
              onClick={() => {
                if (!target) return;
                const [item, action] = target;
                if (action === 'delete')
                  delMut.confirmOne(item.id, undefined, () => setTarget(null));
                else restoreMut.mutate(item.id);
              }}
            >
              {t('common.confirm')}
            </K.Button>
          </>
        }
      />
    </PageHeader>
  );
}

export function PhotoExportsPage() {
  const { t, tx, i18n } = useAdminT('admin.photoExportsAdmin');
  const m = useApiMutation(['admin', 'photo-exports']);
  const delMut = useOptimisticPagedDelete<T.PhotoExportItem>(
    ['admin', 'photo-exports'],
    '/api/v1/admin/photo-exports',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.PhotoExportItem>(t, i18n.language);
  const LOCAL = '__local__';
  const mod = useEntityModal<T.PhotoExportItem, { target_user_id: string; storage_id: string }>(
    () => ({ target_user_id: '', storage_id: LOCAL }),
  );
  const usersQ = useQuery({
    queryKey: ['admin', 'users', 'all'],
    enabled: mod.open,
    staleTime: 60_000,
    queryFn: ({ signal }) =>
      fetchList<T.AdminUser>('/api/v1/admin/users', { per_page: 100 }, signal),
    select: (us) => toOpts(us, (u) => `${u.username} (${u.email || u.id.slice(0, 8)})`),
  });
  const storagesQ = useAdminStoragesPicker(mod.open, (ss) =>
    toOpts(ss, (s) => `${s.name} (${s.provider})`, [LOCAL, tx('localServer')]),
  );

  const fields: FormFieldSpec[] = [
    {
      name: 'target_user_id',
      label: tx('targetUser'),
      type: 'select',
      placeholder: tx('targetUser'),
      options: usersQ.data ?? [],
    },
    {
      name: 'storage_id',
      label: tx('targetStorage'),
      type: 'select',
      options: storagesQ.data ?? [[LOCAL, tx('localServer')]],
    },
  ];

  const save = () => {
    const f = mod.draft.v;
    if (!f.target_user_id) return;
    m.fire(
      ({ idempotencyKey }) =>
        api.post(
          '/api/v1/admin/photo-exports',
          {
            target_user_id: f.target_user_id,
            storage_id: f.storage_id === LOCAL ? undefined : f.storage_id,
          },
          idempOpt(idempotencyKey),
        ),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.PhotoExportItem>
        queryKey={['admin', 'photo-exports']}
        endpoint="/api/v1/admin/photo-exports"
        getRowId={(r) => r.id}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createExport')}
          </K.Button>
        }
        columns={[
          C.col('target_username', tx('targetUser'), (r) =>
            sub(
              r.target_username || mono(r.target_user_id.slice(0, 8), 'text-muted-foreground'),
              r.storage_name || tx('localServer'),
              'text-xs',
            ),
          ),
          C.col('status', t('common.status'), (r) => (
            <div className="space-y-1">
              {enumBadge(EXP_STAT, r.status, t)}
              {r.error_msg && (
                <p className="max-w-44 truncate text-xs text-destructive">{r.error_msg}</p>
              )}
            </div>
          )),
          C.custom('progress', tx('progress'), (r) => {
            const [tot, dn] = [Math.max(0, r.total_photos), Math.max(0, r.processed_photos)];
            return (
              <StatBar
                className="w-40"
                left={`${dn} / ${tot}`}
                right={
                  r.failed_photos > 0 && (
                    <span className="tabular-nums text-destructive">
                      {tx('failedCount', { count: r.failed_photos })}
                    </span>
                  )
                }
                pct={tot > 0 ? Math.round((dn / tot) * 100) : r.status === 'completed' ? 100 : 0}
              />
            );
          }),
          C.col('archive_size_bytes', tx('archiveSize'), (r) => (
            <span className="font-mono text-xs tabular-nums">
              {r.archive_size_bytes > 0 ? formatBytes(r.archive_size_bytes) : '—'}
            </span>
          )),
          C.dt('created_at'),
          C.right((r) => (
            <div className="gap-bridge-row flex items-center gap-1">
              {r.status === 'completed' && (
                <a
                  href={`/api/v1/admin/photo-exports/${r.id}/download`}
                  target="_blank"
                  rel="noopener noreferrer"
                  className={K.btnClass('outline', 'sm', 'hit-target px-2 text-xs text-box-trim')}
                >
                  <I.Download className="h-4 w-4" />
                  {tx('downloadArchive')}
                </a>
              )}
              <K.RowMenu
                items={[
                  ...when(
                    r.status !== 'completed',
                    act(tx('retryExport'), I.RotateCcw, () =>
                      m.fire(
                        ({ idempotencyKey }) =>
                          api.post(
                            `/api/v1/admin/photo-exports/${r.id}/retry`,
                            undefined,
                            idempOpt(idempotencyKey),
                          ),
                        tx('retryExport'),
                        undefined,
                        { idempotencyKey: true },
                      ),
                    ),
                  ),
                  delAct(
                    t,
                    () => delMut.confirmOne(r.id, tx('deleteConfirm')),
                    r.status !== 'completed',
                  ),
                ]}
              />
            </div>
          )),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
        title={tx('createExport')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid cols={1} fields={fields} {...mod.draft.bind} />
      </K.Modal>
    </PageHeader>
  );
}
