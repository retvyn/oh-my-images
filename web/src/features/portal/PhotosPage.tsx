import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { FormDialog, type FormFieldSpec } from '@/components/forms';
import { PhotoGalleryView, ThumbHashImage, useRehandle } from '@/components/media';
import { NavViewer, PageHeader } from '@/components/shell/chrome';
import { useDraft } from '@/components/shell/hooks';
import {
  configsQueryOptions,
  type PagedCache,
  useApiMutation,
  useApiQuery,
  useCurrentUser,
  useOptimisticMutation,
  usePagedList,
  useSelectList,
} from '@/components/shell/queries';
import { toOpts } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import { PhotoListSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';
import {
  buildPhotoCopySnippets,
  cn,
  copyToClipboard,
  resolveAbsoluteUrl,
  toggleSet,
} from '@/lib/utils';
import { SORT_MAP, type SortKey, scopeT } from './user-helpers';

type PhotoCache = PagedCache<T.PhotoItem> | T.PhotoItem[];
type PhotoViewMode = 'grid' | 'masonry' | 'timeline' | 'list';
type ThumbSize = 'sm' | 'md' | 'lg';

const PHOTOS_KEY = ['user', 'photos'] as const;
const GRID_SIZE_CLS: Record<ThumbSize, string> = {
  sm: 'grid grid-cols-3 gap-3 sm:grid-cols-4 lg:grid-cols-6 xl:grid-cols-8',
  md: 'grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-6',
  lg: 'grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4',
};

function applyCopyTemplate(tpl: string, p: T.PhotoItem): string {
  const url = resolveAbsoluteUrl(p.url);
  const title = p.title || p.original_name;
  const vars: Record<string, string> = {
    url,
    title,
    name: p.original_name,
    short_key: p.short_key,
    width: String(p.width),
    height: String(p.height),
  };
  return tpl.replace(
    /\{\{?\s*(url|title|name|short_key|width|height)\s*\}?\}/g,
    (_m, k: string) => vars[k] ?? '',
  );
}

export function PhotosPage() {
  const { t, i18n } = useTranslation();
  const px = scopeT(t, 'photos');
  const qc = useQueryClient();
  const user = useCurrentUser();
  const relMut = useApiMutation();
  const [viewMode, setViewMode] = React.useState<PhotoViewMode>('grid');
  const [timelineBy, setTimelineBy] = React.useState<'created_at' | 'taken_at'>('created_at');
  const [thumbSize, setThumbSize] = React.useState<ThumbSize>('md');
  const [ocrMode, setOcrMode] = React.useState(false);
  const [copyTplOpen, setCopyTplOpen] = React.useState(false);
  const [pickedTpl, setPickedTpl] = React.useState('{url}');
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
  const galleryRef = React.useRef<HTMLDivElement>(null);
  const [marquee, setMarquee] = React.useState<{
    startX: number;
    startY: number;
    curX: number;
    curY: number;
  } | null>(null);
  const rh = useRehandle(
    '/api/v1/user/photos/rehandle',
    () => void qc.invalidateQueries({ queryKey: PHOTOS_KEY }),
  );

  const prefsQ = useApiQuery<T.UserPreferences>(
    ['user', 'preferences'],
    '/api/v1/user/preferences',
    { enabled: copyTplOpen, staleTime: 60_000 },
  );
  const storagesQ = useSelectList<T.StoragePublic>(
    ['storages', 'public', user?.id ?? 'guest'],
    '/api/v1/storages',
    Boolean(user),
  );
  const albumsQ = useSelectList<T.AlbumItem>(['user', 'albums'], '/api/v1/user/albums', albumOpen);
  const listEndpoint = ocrMode ? '/api/v1/user/photos/ocr-search' : '/api/v1/user/photos';
  const list = usePagedList<T.PhotoItem>(
    ocrMode ? ['user', 'photos', 'ocr'] : PHOTOS_KEY,
    listEndpoint,
    24,
    {
      visibility: fv.vis !== 'all' ? fv.vis : undefined,
      storage_id: fv.storage !== 'all' ? fv.storage : undefined,
      ...SORT_MAP[fv.sort],
    },
    true,
    PhotoListSchema,
  );
  const { items } = list;
  const viewKey = `${list.page}|${list.q}|${ocrMode}|${fv.vis}|${fv.storage}|${fv.sort}`;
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
    mutationFn: (vars) => api.post('/api/v1/user/photos/visibility', vars),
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
    invalidateKeys: [configsQueryOptions.queryKey],
    mutationFn: (targetIds) => api.delete('/api/v1/user/photos', { ids: targetIds }),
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
  const selectedPhotos = items.filter((p) => selected.has(p.id));
  const selectedUrls = selectedPhotos.map((p) => buildPhotoCopySnippets(p).url).join('\n');
  const copyTemplates = React.useMemo(() => {
    const builtIn: Array<{ name: string; template: string }> = [
      { name: 'Direct URL', template: '{url}' },
      { name: 'Markdown', template: '![{title}]({url})' },
      { name: 'HTML', template: '<img src="{url}" alt="{title}" />' },
      { name: 'BBCode', template: '[img]{url}[/img]' },
    ];
    const custom = (prefsQ.data?.copy_templates ?? []).map((ct) => ({
      name: ct.name,
      template: ct.template,
    }));
    return [...builtIn, ...custom];
  }, [prefsQ.data]);
  const batchTemplateOutput = selectedPhotos.map((p) => applyCopyTemplate(pickedTpl, p)).join('\n');

  const onGalleryPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || e.pointerType !== 'mouse') return;
    if ((e.target as HTMLElement | null)?.closest('button, a, input, select, textarea, label')) {
      return;
    }
    setMarquee({ startX: e.clientX, startY: e.clientY, curX: e.clientX, curY: e.clientY });
  };
  const onGalleryPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!marquee) return;
    setMarquee((prev) => (prev ? { ...prev, curX: e.clientX, curY: e.clientY } : null));
  };
  const onGalleryPointerUp = () => {
    if (!marquee) return;
    const left = Math.min(marquee.startX, marquee.curX);
    const right = Math.max(marquee.startX, marquee.curX);
    const top = Math.min(marquee.startY, marquee.curY);
    const bottom = Math.max(marquee.startY, marquee.curY);
    setMarquee(null);
    if (right - left < 12 && bottom - top < 12) return;
    const container = galleryRef.current;
    if (!container) return;
    const hitIds: string[] = [];
    container.querySelectorAll<HTMLElement>('[data-photo-id]').forEach((el) => {
      const r = el.getBoundingClientRect();
      if (r.right >= left && r.left <= right && r.bottom >= top && r.top <= bottom) {
        const pid = el.dataset.photoId;
        if (pid) hitIds.push(pid);
      }
    });
    if (hitIds.length) {
      setSelected((prev) => new Set([...prev, ...hitIds]));
    }
  };

  const renderTimelineOrList = (viewItems: readonly T.PhotoItem[]) => {
    if (viewMode === 'list') {
      return (
        <div className="divide-y divide-border overflow-hidden rounded-card border border-border bg-card">
          {viewItems.map((p, idx) => {
            const isSel = selected.has(p.id);
            return (
              <div
                key={p.id}
                data-photo-id={p.id}
                className={cn(
                  'flex items-center gap-3 px-4 py-2 transition-colors hover:bg-subtle',
                  isSel && 'bg-muted/60',
                )}
              >
                <K.Checkbox
                  checked={isSel}
                  onCheckedChange={() => setSelected((prev) => toggleSet(prev, p.id))}
                  aria-label={t('common.selectItem', { item: p.original_name })}
                />
                <button
                  type="button"
                  onClick={() => setViewerIdx(idx)}
                  className="h-10 w-10 shrink-0 overflow-hidden rounded-md border border-border bg-muted"
                >
                  <ThumbHashImage
                    src={p.thumbnail_url || p.url}
                    fallbackSrc={p.url}
                    alt={p.title || p.original_name}
                    thumbhash={p.thumbhash}
                    className="h-full w-full"
                  />
                </button>
                <button
                  type="button"
                  onClick={() => setViewerIdx(idx)}
                  className="min-w-0 flex-1 text-left"
                >
                  <p className="truncate text-sm font-medium text-foreground">
                    {p.title || p.original_name}
                  </p>
                  <p className="text-xs text-muted-foreground tabular-nums">
                    {p.width}×{p.height} · {formatBytes(p.size_bytes)} · {p.mime_type}
                  </p>
                </button>
                <span className="hidden text-xs text-muted-foreground tabular-nums sm:inline">
                  {formatDateTime(p.created_at, i18n.language)}
                </span>
                <K.CopyButton
                  value={buildPhotoCopySnippets(p).url}
                  label={t('common.copy')}
                  className="h-8 w-8 shrink-0"
                />
              </div>
            );
          })}
        </div>
      );
    }
    const groups = new Map<string, Array<{ photo: T.PhotoItem; idx: number }>>();
    viewItems.forEach((p, idx) => {
      const exifDate =
        typeof p.raw_exif?.DateTimeOriginal === 'string'
          ? p.raw_exif.DateTimeOriginal.slice(0, 10).replaceAll(':', '-')
          : '';
      const rawDate =
        timelineBy === 'taken_at'
          ? p.taken_at?.slice(0, 10) || exifDate || (p.created_at || '').slice(0, 10)
          : (p.created_at || '').slice(0, 10);
      const day = rawDate || '—';
      const arr = groups.get(day) ?? [];
      arr.push({ photo: p, idx });
      groups.set(day, arr);
    });
    return (
      <div className="space-y-6">
        {Array.from(groups.entries()).map(([day, entries]) => (
          <section key={day} className="space-y-3">
            <div className="flex items-center gap-2 border-b border-border pb-2">
              <I.Calendar className="h-4 w-4 text-muted-foreground" />
              <h3 className="text-xs font-medium text-foreground tabular-nums">{day}</h3>
              <K.Badge variant="secondary" className="tabular-nums">
                {entries.length}
              </K.Badge>
            </div>
            <div className={GRID_SIZE_CLS[thumbSize]}>
              {entries.map(({ photo: p, idx }) => {
                const isSel = selected.has(p.id);
                return (
                  <div
                    key={p.id}
                    data-photo-id={p.id}
                    className={cn(
                      'group relative overflow-hidden rounded-card border border-border bg-card',
                      isSel && 'ring-2 ring-control-active',
                    )}
                  >
                    <div className="absolute left-2 top-2 z-10">
                      <K.Checkbox
                        checked={isSel}
                        onCheckedChange={() => setSelected((prev) => toggleSet(prev, p.id))}
                        aria-label={t('common.selectItem', { item: p.original_name })}
                        className="bg-background/90"
                      />
                    </div>
                    <button
                      type="button"
                      onClick={() => setViewerIdx(idx)}
                      className="block w-full text-left"
                    >
                      <ThumbHashImage
                        src={p.thumbnail_url || p.url}
                        fallbackSrc={p.url}
                        alt={p.title || p.original_name}
                        thumbhash={p.thumbhash}
                        aspectRatio={1}
                        className="w-full"
                      />
                    </button>
                  </div>
                );
              })}
            </div>
          </section>
        ))}
      </div>
    );
  };
  const delSel = () => {
    const targetIds = ids();
    if (!targetIds.length) return;
    if (!window.confirm(px('batchDeleteConfirm', { count: targetIds.length }))) return;
    delMut.mutate(targetIds);
  };
  const makeUploadLink = (variant: K.ButtonVariant = 'default') => (
    <Link
      to="/upload"
      className={K.btnClass(variant, 'sm', 'hit-target text-box-trim min-h-10 sm:min-h-8')}
    >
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
    <div
      ref={galleryRef}
      onPointerDown={onGalleryPointerDown}
      onPointerMove={onGalleryPointerMove}
      onPointerUp={onGalleryPointerUp}
      className="relative space-y-5"
    >
      {marquee && (
        <div
          aria-hidden="true"
          className="pointer-events-none fixed z-40 rounded-xs border border-primary bg-primary/10"
          style={{
            left: Math.min(marquee.startX, marquee.curX),
            top: Math.min(marquee.startY, marquee.curY),
            width: Math.abs(marquee.curX - marquee.startX),
            height: Math.abs(marquee.curY - marquee.startY),
          }}
        />
      )}
      <PageHeader
        title={px('title')}
        actions={
          <div className="flex items-center gap-2">
            <Link
              to="/trash"
              className={K.btnClass(
                'outline',
                'sm',
                'hit-target text-box-trim min-h-10 sm:min-h-8',
              )}
            >
              <I.Trash2 className="h-4 w-4 shrink-0" />
              {px('trashBtn')}
            </Link>
            {makeUploadLink()}
          </div>
        }
      />
      {rh.bar}
      <PhotoGalleryView
        list={list}
        layout={viewMode === 'masonry' ? 'masonry' : 'grid'}
        gridCls={GRID_SIZE_CLS[thumbSize]}
        renderItems={
          viewMode === 'timeline' || viewMode === 'list' ? renderTimelineOrList : undefined
        }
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
            'w-full sm:w-36',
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
            'w-full sm:w-40',
            toOpts(storagesQ.data, (s) => s.name, ['all', px('storageAll')]),
          ],
          [
            'sort',
            fv.sort,
            setF('sort'),
            'w-full sm:w-36',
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
              variant={ocrMode ? 'secondary' : 'outline'}
              size="sm"
              icon={I.Search}
              className="min-h-10 sm:min-h-8"
              onClick={() => {
                setOcrMode((v) => !v);
                list.setPage(1);
              }}
            >
              {px('ocrSearchToggle')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={<K.MorphIcon swapped={allSelected} a={I.CheckSquare} b={I.Minus} />}
              disabled={!items.length}
              className="min-h-10 sm:min-h-8"
              onClick={() => setSelected(allSelected ? new Set() : new Set(items.map((p) => p.id)))}
            >
              {px('selectAll')}
            </K.Button>
            {viewMode === 'timeline' && (
              <K.SelectField
                value={timelineBy}
                onChange={(v) => setTimelineBy(v as 'created_at' | 'taken_at')}
                options={[
                  ['created_at', px('timelineByUpload')],
                  ['taken_at', px('timelineByTaken')],
                ]}
                className="h-10 w-36 text-xs sm:h-8"
              />
            )}
            {(viewMode === 'grid' || viewMode === 'timeline') && (
              <K.SegSwitch
                aria-label={px('thumbSizeLabel')}
                value={thumbSize}
                onChange={setThumbSize}
                items={[
                  ['sm', 'S'],
                  ['md', 'M'],
                  ['lg', 'L'],
                ]}
              />
            )}
            <K.SegSwitch
              aria-label={px('title')}
              value={viewMode}
              onChange={setViewMode}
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
                [
                  'timeline',
                  <span key="t" className="sr-only">
                    {px('timelineView')}
                  </span>,
                  I.Calendar,
                ],
                [
                  'list',
                  <span key="l" className="sr-only">
                    {px('listView')}
                  </span>,
                  I.Table,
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
              className="min-h-10 sm:min-h-8"
            >
              {t('common.copy')}
            </K.CopyButton>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.FileText}
              disabled={busy || !selectedPhotos.length}
              className="min-h-10 sm:min-h-8"
              onClick={() => setCopyTplOpen(true)}
            >
              {px('batchCopyTemplate')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.FolderPlus}
              disabled={busy}
              className="min-h-10 sm:min-h-8"
              onClick={() => setAlbumOpen(true)}
            >
              {px('batchAddAlbum')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Share2}
              disabled={busy}
              className="min-h-10 sm:min-h-8"
              onClick={() => setShareOpen(true)}
            >
              {px('batchCreateShare')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Sliders}
              disabled={busy || rh.triggering}
              className="min-h-10 sm:min-h-8"
              onClick={() => rh.open(ids(), clearSel)}
            >
              {px('batchRehandle')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Eye}
              disabled={busy}
              className="min-h-10 sm:min-h-8"
              onClick={() => onBatchVis('public')}
            >
              {px('batchPublic')}
            </K.Button>
            <K.Button
              variant="outline"
              size="sm"
              icon={I.EyeOff}
              disabled={busy}
              className="min-h-10 sm:min-h-8"
              onClick={() => onBatchVis('private')}
            >
              {px('batchPrivate')}
            </K.Button>
            <K.Button
              variant="destructive"
              size="sm"
              icon={I.Trash2}
              disabled={busy}
              className="min-h-10 sm:min-h-8"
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
              <p className="text-xs text-muted-foreground tabular-nums">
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
        className="w-[calc(100%-1.5rem)] max-w-md"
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
            () => api.post(`/api/v1/user/albums/${alb.v.albumId}/photos`, { photo_ids: arr }),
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
        className="w-[calc(100%-1.5rem)] max-w-md"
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
              const created = await api.post<T.ShareItem>('/api/v1/user/shares', {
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
      <K.Modal
        open={copyTplOpen}
        onOpenChange={setCopyTplOpen}
        className="w-[calc(100%-1.5rem)] max-w-lg"
        icon={I.FileText}
        title={px('batchCopyTemplate')}
        footer={
          <>
            <K.Button variant="outline" onClick={() => setCopyTplOpen(false)}>
              {t('common.close')}
            </K.Button>
            <K.CopyButton
              variant="default"
              value={batchTemplateOutput}
              description={`${selectedPhotos.length} items`}
            >
              {t('common.copy')}
            </K.CopyButton>
          </>
        }
      >
        <div className="space-y-3">
          <div className="flex flex-wrap gap-2">
            {copyTemplates.map((ct) => (
              <K.Button
                key={`${ct.name}-${ct.template}`}
                size="sm"
                variant={pickedTpl === ct.template ? 'default' : 'outline'}
                onClick={() => setPickedTpl(ct.template)}
              >
                {ct.name}
              </K.Button>
            ))}
          </div>
          <K.TextField
            id="batch-copy-tpl-input"
            label={px('customTemplateLabel')}
            value={pickedTpl}
            onValue={setPickedTpl}
          />
          <textarea
            readOnly
            rows={6}
            value={batchTemplateOutput}
            className="w-full rounded-md border border-border bg-subtle p-3 font-mono text-xs text-foreground"
          />
        </div>
      </K.Modal>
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
