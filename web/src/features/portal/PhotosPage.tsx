import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { FormDialog, type FormFieldSpec } from '@/components/forms';
import { PhotoGalleryView, useRehandle } from '@/components/media';
import { NavViewer, PageHeader } from '@/components/shell/chrome';
import { useDraft } from '@/components/shell/hooks';
import {
  type PagedCache,
  useApiMutation,
  useCurrentUser,
  useOptimisticMutation,
  usePagedList,
  useSelectList,
} from '@/components/shell/queries';
import { toOpts } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import type * as T from '@/lib/types';
import {
  buildPhotoCopySnippets,
  copyToClipboard,
  resolveAbsoluteUrl,
  toggleSet,
} from '@/lib/utils';
import { SORT_MAP, type SortKey, scopeT } from './user-helpers';

type PhotoCache = PagedCache<T.PhotoItem> | T.PhotoItem[];

const PHOTOS_KEY = ['user', 'photos'] as const;

export function PhotosPage() {
  const { t } = useTranslation();
  const px = scopeT(t, 'photos');
  const qc = useQueryClient();
  const user = useCurrentUser();
  const relMut = useApiMutation();
  const [layout, setLayout] = React.useState<'grid' | 'masonry'>('grid');
  const [fv, setFv] = React.useState<{ vis: string; storage: string; sort: SortKey }>({
    vis: 'all',
    storage: 'all',
    sort: 'newest',
  });
  const [viewerIdx, setViewerIdx] = React.useState<number | null>(null);
  const [albumOpen, setAlbumOpen] = React.useState(false);
  const alb = useDraft({ albumId: '' });
  const [shareOpen, setShareOpen] = React.useState(false);
  const sh = useDraft({ title: '', pwd: '', exp: '' });
  const rh = useRehandle(
    '/api/v2/user/photos/rehandle',
    () => void qc.invalidateQueries({ queryKey: PHOTOS_KEY }),
  );

  const storagesQ = useSelectList<T.StoragePublic>(
    ['storages', 'public', user?.id ?? 'guest'],
    '/api/v2/storages',
    Boolean(user),
  );
  const albumsQ = useSelectList<T.AlbumItem>(['user', 'albums'], '/api/v2/user/albums', albumOpen);
  const list = usePagedList<T.PhotoItem>(PHOTOS_KEY, '/api/v2/user/photos', 24, {
    visibility: fv.vis !== 'all' ? fv.vis : undefined,
    storage_id: fv.storage !== 'all' ? fv.storage : undefined,
    ...SORT_MAP[fv.sort],
  });
  const { items } = list;
  const viewKey = `${list.page}|${list.q}|${fv.vis}|${fv.storage}|${fv.sort}`;
  const [selState, setSelState] = React.useState<{ key: string; ids: Set<string> }>({
    key: viewKey,
    ids: new Set(),
  });
  const rawSelected = selState.key === viewKey ? selState.ids : new Set<string>();
  const visibleIds = new Set(items.map((p) => p.id));
  const selected = new Set(Array.from(rawSelected).filter((id) => visibleIds.has(id)));
  const setSelected = (next: Set<string> | ((prev: Set<string>) => Set<string>)) =>
    setSelState((prev) => {
      const base = prev.key === viewKey ? prev.ids : new Set<string>();
      return { key: viewKey, ids: typeof next === 'function' ? next(base) : next };
    });
  const ids = () => Array.from(selected);
  const clearSel = () => setSelState({ key: viewKey, ids: new Set() });

  const visMut = useOptimisticMutation<
    PhotoCache,
    { ids: string[]; visibility: 'public' | 'private' }
  >({
    queryKey: PHOTOS_KEY,
    mutationFn: (vars) => api.post('/api/v2/user/photos/visibility', vars),
    update: (prev, { ids: targetIds, visibility }) => {
      const set = new Set(targetIds);
      const patch = (it: T.PhotoItem) => (set.has(it.id) ? { ...it, visibility } : it);
      if (Array.isArray(prev)) return prev.map(patch);
      if (!Array.isArray(prev.items)) return prev;
      return { ...prev, items: prev.items.map(patch) };
    },
    successMessage: t('common.savedSuccess'),
    onSuccess: clearSel,
  });

  const delMut = useOptimisticMutation<PhotoCache, string[]>({
    queryKey: PHOTOS_KEY,
    mutationFn: (targetIds) => api.delete('/api/v2/user/photos', { ids: targetIds }),
    update: (prev, targetIds) => {
      const set = new Set(targetIds);
      if (Array.isArray(prev)) return prev.filter((it) => !set.has(it.id));
      if (!Array.isArray(prev.items)) return prev;
      const nextItems = prev.items.filter((it) => !set.has(it.id));
      return {
        ...prev,
        items: nextItems,
        meta: {
          ...prev.meta,
          total: Math.max(0, prev.meta.total - (prev.items.length - nextItems.length)),
        },
      };
    },
    successMessage: t('common.deletedSuccess'),
    onSuccess: clearSel,
  });

  const busy = visMut.isPending || delMut.isPending || relMut.isPending;

  const onBatchVis = (visibility: 'public' | 'private') => {
    const targetIds = ids();
    if (!targetIds.length) return;
    visMut.mutate({ ids: targetIds, visibility });
  };
  const allSelected = items.length > 0 && items.every((p) => selected.has(p.id));
  const selectedUrls = items
    .filter((p) => selected.has(p.id))
    .map((p) => buildPhotoCopySnippets(p).url)
    .join('\n');
  const delSel = () => {
    const targetIds = ids();
    if (!targetIds.length) return;
    if (!window.confirm(px('batchDeleteConfirm', { count: targetIds.length }))) return;
    delMut.mutate(targetIds);
  };
  const makeUploadLink = (variant: K.ButtonVariant = 'default') => (
    <Link to="/upload" className={K.btnClass(variant, 'sm', 'hit-target text-box-trim')}>
      <I.Upload className="h-4 w-4 shrink-0" />
      {px('goUpload')}
    </Link>
  );
  const setF =
    <K2 extends keyof typeof fv>(k: K2) =>
    (v: string) =>
      setFv((p) => ({ ...p, [k]: v }));

  const quickShareFields: FormFieldSpec[] = [
    {
      name: 'title',
      label: t('shares.shareTitle'),
      type: 'text',
      id: 'quick-share-title',
    },
    { name: 'pwd', label: t('shares.passwordLabel'), type: 'password', id: 'quick-share-pwd' },
    {
      name: 'exp',
      label: t('shares.expiryLabel'),
      type: 'datetime-local',
      id: 'quick-share-exp',
    },
  ];

  return (
    <div className="space-y-5">
      <PageHeader title={px('title')} actions={makeUploadLink()} />
      {rh.bar}
      <PhotoGalleryView
        list={list}
        layout={layout}
        selected={selected}
        onClearSel={clearSel}
        onToggleSel={(id) => setSelected((p) => toggleSet(p, id))}
        onOpen={setViewerIdx}
        alwaysShowPager
        emptyIcon={I.Image}
        emptyTitle={px('emptyTitle')}
        emptyAction={makeUploadLink('neutral')}
        filters={[
          [
            'vis',
            fv.vis,
            setF('vis'),
            'w-36',
            [
              ['all', px('visibilityAll')],
              ['public', t('common.public')],
              ['private', t('common.private')],
            ],
          ],
          [
            'storage',
            fv.storage,
            setF('storage'),
            'w-40',
            toOpts(storagesQ.data, (s) => s.name, ['all', px('storageAll')]),
          ],
          [
            'sort',
            fv.sort,
            setF('sort'),
            'w-36',
            [
              ['newest', px('sortNewest')],
              ['oldest', px('sortOldest')],
              ['largest', px('sortLargest')],
            ],
          ],
        ]}
        rightTools={
          <>
            <K.Button
              variant="outline"
              size="sm"
              icon={<K.MorphIcon swapped={allSelected} a={I.CheckSquare} b={I.Minus} />}
              disabled={!items.length}
              onClick={() => setSelected(allSelected ? new Set() : new Set(items.map((p) => p.id)))}
            >
              {px('selectAll')}
            </K.Button>
            <K.SegSwitch
              aria-label={px('title')}
              value={layout}
              onChange={setLayout}
              items={[
                [
                  'grid',
                  <span key="g" className="sr-only">
                    {px('gridView')}
                  </span>,
                  I.Grid2x2,
                ],
                [
                  'masonry',
                  <span key="m" className="sr-only">
                    {px('masonryView')}
                  </span>,
                  I.LayoutGrid,
                ],
              ]}
            />
          </>
        }
        batchActions={
          <>
            <K.CopyButton
              variant="outline"
              size="sm"
              disabled={busy || !selectedUrls}
              value={selectedUrls}
              description={`${selected.size} URLs`}
            >
              {t('common.copy')}
            </K.CopyButton>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.FolderPlus}
              disabled={busy}
              onClick={() => setAlbumOpen(true)}
            >
              {px('batchAddAlbum')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Share2}
              disabled={busy}
              onClick={() => setShareOpen(true)}
            >
              {px('batchCreateShare')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Sliders}
              disabled={busy || rh.triggering}
              onClick={() => rh.open(ids(), clearSel)}
            >
              {px('batchRehandle')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Eye}
              disabled={busy}
              onClick={() => onBatchVis('public')}
            >
              {px('batchPublic')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.EyeOff}
              disabled={busy}
              onClick={() => onBatchVis('private')}
            >
              {px('batchPrivate')}
            </K.Button>
            <K.Button
              variant="destructive"
              size="sm"
              icon={I.Trash2}
              disabled={busy}
              onClick={delSel}
            >
              {px('batchDelete')}
            </K.Button>
          </>
        }
        badge={(p) =>
          p.visibility === 'private' ? (
            <K.Badge
              variant="warning"
              icon={<I.Lock className="h-3 w-3" />}
              className="pointer-events-none absolute right-2 top-2 z-10 gap-1 bg-card text-xs"
            >
              {t('common.private')}
            </K.Badge>
          ) : null
        }
        footer={(p) => (
          <div className="flex items-center justify-between gap-2 border-t border-border px-3 py-2">
            <div className="min-w-0">
              <p className="truncate text-xs font-medium">{p.title || p.original_name}</p>
              <p className="font-mono text-xs text-muted-foreground tabular-nums">
                {formatBytes(p.size_bytes)}
              </p>
            </div>
            <K.CopyButton
              value={buildPhotoCopySnippets(p).url}
              label={t('common.copy')}
              className="hit-target h-8 w-8 shrink-0"
            />
          </div>
        )}
      />
      <FormDialog
        open={albumOpen}
        onOpenChange={setAlbumOpen}
        title={px('batchAddAlbum')}
        busy={relMut.isPending}
        disabled={!alb.v.albumId}
        submitLabel={t('common.confirm')}
        {...alb.bind}
        fields={[
          {
            name: 'albumId',
            label: t('albums.selectAlbum'),
            type: 'select',
            placeholder: t('albums.selectAlbum'),
            options: toOpts(albumsQ.data, (a) => `${a.name} (${a.photo_count})`),
          },
        ]}
        onSubmit={() => {
          const arr = ids();
          if (!alb.v.albumId || !arr.length) return;
          relMut.fire(
            () => api.post(`/api/v2/user/albums/${alb.v.albumId}/photos`, { photo_ids: arr }),
            t('albums.addedToAlbum'),
            () => {
              setAlbumOpen(false);
              alb.reset();
              clearSel();
            },
            { invalidateKeys: [['user', 'albums']] },
          );
        }}
      />
      <FormDialog
        open={shareOpen}
        onOpenChange={setShareOpen}
        title={px('batchCreateShare')}
        busy={relMut.isPending}
        submitLabel={t('common.create')}
        {...sh.bind}
        fields={quickShareFields}
        onSubmit={() => {
          const arr = ids();
          if (!arr.length) return;
          relMut.fire(
            async () => {
              const created = await api.post<T.ShareItem>('/api/v2/user/shares', {
                title: sh.v.title.trim() || t('shares.defaultTitleCount', { count: arr.length }),
                password: sh.v.pwd.trim() || undefined,
                expires_at: sh.v.exp ? new Date(sh.v.exp).toISOString() : undefined,
                photo_ids: arr,
              });
              const url = resolveAbsoluteUrl(`/s/${created.slug}`);
              await copyToClipboard(url);
              return url;
            },
            false,
            (url) => {
              setShareOpen(false);
              sh.reset();
              clearSel();
              K.toast({ variant: 'success', title: t('shares.createdLink'), description: url });
            },
            { invalidateKeys: [['user', 'shares']] },
          );
        }}
      />
      <NavViewer
        photos={items}
        index={viewerIdx}
        setIndex={setViewerIdx}
        onDeleted={() => setViewerIdx(null)}
      />
      {rh.dialog}
    </div>
  );
}
