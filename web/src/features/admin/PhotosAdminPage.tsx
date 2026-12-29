import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import {
  type ColumnDef,
  type ResourceBodyCtx,
  ResourceDataTable,
} from '@/components/data-table/ResourceDataTable';
import { FormDialog, type FormFieldSpec } from '@/components/forms';
import { PhotoCardGrid, useRehandle } from '@/components/media';
import { NavViewer, PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import { useOptimisticMutation } from '@/components/shell/queries';
import { VIS_MAP } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  idempOpt,
  type Opt,
  patchPagedItem,
  stat,
  useAdminT,
  useOptimisticPagedDelete,
} from '@/features/admin/admin-helpers';
import {
  act,
  delAct,
  editAct,
  fEn,
  fSel,
  mkCols,
  sub,
  Thumb,
  useAdminStoragesPicker,
} from '@/features/admin/crud';
import { api } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import { AdminPhotoListSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';

const SCAN_MAP = stat(
  'admin.photosAdmin.scan',
  'pending:secondary passed:success suspect:warning blocked:destructive',
);

const GRID_SKELETON_KEYS = Array.from({ length: 12 }, (_, i) => `sk-${i}`);

type PhotoEditDraft = {
  visibility: T.PhotoItem['visibility'];
  scan_status: NonNullable<T.PhotoItem['scan_status']>;
};

const photoToDraft = (p: T.AdminPhotoItem | null): PhotoEditDraft => ({
  visibility: p?.visibility ?? 'public',
  scan_status: p?.scan_status || 'passed',
});

export function PhotosPage() {
  const { t, tx, i18n } = useAdminT('admin.photosAdmin');
  const qc = useQueryClient();
  const delMut = useOptimisticPagedDelete<T.AdminPhotoItem>(
    ['admin', 'photos'],
    '/api/v1/admin/photos',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.AdminPhotoItem>(t, i18n.language);
  const [view, setView] = React.useState<'table' | 'grid'>('table');
  const [rows, setRows] = React.useState<T.AdminPhotoItem[]>([]);
  const [viewerIdx, setViewerIdx] = React.useState<number | null>(null);
  const editMod = useEntityModal<T.AdminPhotoItem, PhotoEditDraft>(photoToDraft);
  const editMut = useOptimisticMutation<unknown, { id: string; body: PhotoEditDraft }>({
    queryKey: ['admin', 'photos'],
    idempotencyKey: true,
    successMessage: t('common.savedSuccess'),
    mutationFn: ({ id, body }, { idempotencyKey }) =>
      api.put(`/api/v1/admin/photos/${id}`, body, idempOpt(idempotencyKey)),
    update: (prev, { id, body }) =>
      patchPagedItem<T.AdminPhotoItem>(prev, (it) => it.id === id, body),
    onSuccess: editMod.close,
  });

  const storagesQ = useAdminStoragesPicker(true, (ss) => ss.map((s): Opt => [s.id, s.name]));
  const rh = useRehandle(
    '/api/v1/admin/photos/rehandle',
    () => void qc.invalidateQueries({ queryKey: ['admin', 'photos'] }),
  );

  const onRowsChange = React.useCallback((next: T.AdminPhotoItem[]) => {
    setRows((prev) => (prev === next || (prev.length === 0 && next.length === 0) ? prev : next));
  }, []);

  const openPhoto = (p: T.AdminPhotoItem) => {
    const idx = rows.findIndex((it) => it.id === p.id);
    setViewerIdx(Math.max(idx, 0));
  };

  const columns: ColumnDef<T.AdminPhotoItem>[] = [
    C.custom('preview', t('admin.nav.photos'), (p) => (
      <Thumb
        src={p.thumbnail_url || p.url}
        alt={p.original_name}
        th={p.thumbhash}
        title={p.title || p.original_name}
        sub={p.short_key}
        onClick={() => openPhoto(p)}
      />
    )),
    C.col('username', tx('owner'), (p) => (
      <span className="text-xs">{p.username || t('common.guest')}</span>
    )),
    C.col('size_bytes', t('viewer.fileSize'), (p) =>
      sub(formatBytes(p.size_bytes), `${p.width}×${p.height}`, 'text-xs tabular-nums'),
    ),
    C.en('visibility', VIS_MAP, t('viewer.visibilityLabel')),
    C.en('scan_status', SCAN_MAP, tx('scanStatus'), 'pending'),
    C.dt('created_at'),
    C.acts((p) => [
      act(t('viewer.original'), I.Eye, () => openPhoto(p)),
      act(t('rehandle.trigger'), I.Sliders, () => rh.open([p.id])),
      editAct(t, () => editMod.openFor(p)),
      delAct(t, () => delMut.confirmOne(p.id, tx('deleteConfirm'))),
    ]),
  ];

  const photoEditFields: FormFieldSpec[] = [
    { name: 'visibility', label: t('viewer.visibilityLabel'), type: 'select', map: VIS_MAP },
    { name: 'scan_status', label: tx('scanStatus'), type: 'select', map: SCAN_MAP },
  ];

  const renderGridBody = (ctx: ResourceBodyCtx<T.AdminPhotoItem>) => {
    if (ctx.isLoading) {
      return (
        <div className="grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-6">
          {GRID_SKELETON_KEYS.map((k) => (
            <K.Skeleton key={k} className="aspect-square rounded-card" />
          ))}
        </div>
      );
    }
    if (!ctx.rows.length) {
      return <K.EmptyState title={t('common.noData')} />;
    }
    return (
      <PhotoCardGrid
        photos={ctx.rows}
        selected={ctx.selIds}
        onToggle={ctx.onToggle}
        onOpen={(i) => setViewerIdx(i)}
        cardCls="vercel-card stagger-item"
        isPlaceholderData={ctx.isPlaceholderData}
        badge={(p) => {
          const st = p.scan_status || 'pending';
          if (st === 'passed') return null;
          const [v, lk] = SCAN_MAP[st] ?? ['secondary', 'admin.photosAdmin.scanPending'];
          return (
            <K.Badge
              variant={v}
              className="pointer-events-none absolute right-2 top-2 z-10 bg-card text-box-trim"
            >
              {t(lk)}
            </K.Badge>
          );
        }}
        footer={(ap) => (
          <div className="flex items-center justify-between gap-2 border-t border-border px-3 py-2">
            <div className="min-w-0 text-xs">
              <p className="truncate font-medium">{ap.username || t('common.guest')}</p>
              <p className="text-xs tabular-nums text-muted-foreground">
                {formatBytes(ap.size_bytes)}
              </p>
            </div>
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={I.Pencil}
              label={t('common.edit')}
              className="hit-target shrink-0"
              onClick={() => editMod.openFor(ap)}
            />
          </div>
        )}
      />
    );
  };

  return (
    <PageHeader
      title={tx('title')}
      actions={
        <K.Button
          variant="outline"
          size="sm"
          aria-pressed={view === 'grid'}
          icon={<K.MorphIcon swapped={view === 'grid'} a={I.Grid2x2} b={I.Table} />}
          className="hit-target text-box-trim"
          onClick={() => setView((v) => (v === 'table' ? 'grid' : 'table'))}
        >
          {tx(view === 'table' ? 'gridView' : 'tableView')}
        </K.Button>
      }
    >
      {rh.bar}
      <ResourceDataTable<T.AdminPhotoItem>
        queryKey={['admin', 'photos']}
        endpoint="/api/v1/admin/photos"
        schema={AdminPhotoListSchema}
        getRowId={(r) => r.id}
        defaultPageSize={24}
        exportResourceType="photos"
        enableRowSelection
        onRowsChange={onRowsChange}
        filters={[
          fEn('visibility', t('viewer.visibilityLabel'), VIS_MAP, t),
          fEn('scan_status', tx('scanStatus'), SCAN_MAP, t),
          fSel('storage_id', t('admin.nav.storages'), storagesQ.data ?? []),
        ]}
        batchActions={[
          {
            id: 'rehandle',
            label: tx('rehandleSelected'),
            icon: I.Sliders,
            variant: 'outline',
            onExecute: (selected, { clearSelection }) =>
              void rh.open(
                selected.map((p) => p.id),
                clearSelection,
              ),
          },
          {
            id: 'delete',
            label: tx('deleteSelected'),
            icon: I.Trash2,
            variant: 'destructive',
            onExecute: (selected, { clearSelection }) =>
              delMut.confirmMany(
                selected.map((p) => p.id),
                t('photos.batchDeleteConfirm', { count: selected.length }),
                clearSelection,
              ),
          },
        ]}
        columns={columns}
        renderBody={view === 'grid' ? renderGridBody : undefined}
      />

      <FormDialog
        {...editMod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
        title={tx('editPhoto')}
        busy={editMut.isPending}
        {...editMod.draft.bind}
        fields={photoEditFields}
        onSubmit={() => {
          const target = editMod.editing;
          if (!target) return;
          editMut.mutate({ id: target.id, body: editMod.draft.v });
        }}
      />
      <NavViewer
        photos={rows}
        index={viewerIdx}
        setIndex={setViewerIdx}
        readOnly
        rehandleEndpoint="/api/v1/admin/photos/rehandle"
      />
      {rh.dialog}
    </PageHeader>
  );
}
