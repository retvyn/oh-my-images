import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { FormDialog, type FormFieldSpec, FormGrid } from '@/components/forms';
import { AlbumCard, PhotoCardGrid } from '@/components/media';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal, useSelection } from '@/components/shell/hooks';
import {
  useApiMutation,
  useApiQuery,
  useOptimisticMutation,
  useSelectList,
} from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { AlbumDetailResponseSchema, PhotoListSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';
import { copyToClipboard, resolveAbsoluteUrl, toLocalDateTimeInput } from '@/lib/utils';
import { dtCell, PhotoPickGrid, scopeT } from './user-helpers';

const ALBUMS_KEY = ['user', 'albums'] as const;
const SHARES_KEY = ['user', 'shares'] as const;

export function AlbumsPage() {
  const { t } = useTranslation();
  const ax = scopeT(t, 'albums');
  const mod = useEntityModal<T.AlbumItem, { name: string; intro: string; isPublic: boolean }>(
    (a) => ({ name: a?.name ?? '', intro: a?.intro ?? '', isPublic: Boolean(a?.is_public) }),
  );
  const [pwdAlbum, setPwdAlbum] = React.useState<T.AlbumItem | null>(null);
  const [pwd, setPwd] = React.useState('');
  const [managing, setManaging] = React.useState<T.AlbumItem | null>(null);
  const [addOpen, setAddOpen] = React.useState(false);
  const [smartOpen, setSmartOpen] = React.useState(false);
  const [smartName, setSmartName] = React.useState('');
  const [smartIntro, setSmartIntro] = React.useState('');
  const [smartTags, setSmartTags] = React.useState('');
  const [smartMime, setSmartMime] = React.useState('');
  const [smartPublic, setSmartPublic] = React.useState(false);
  const [orderIds, setOrderIds] = React.useState<string[] | null>(null);
  const picked = useSelection();
  const detailKey = ['user', 'album-detail', managing?.id] as const;
  const m = useApiMutation(ALBUMS_KEY, detailKey);
  const albumsQ = useSelectList<T.AlbumItem>(ALBUMS_KEY, '/api/v1/user/albums');
  const detailQ = useApiQuery<T.AlbumDetailResponse>(
    detailKey,
    `/api/v1/user/albums/${managing?.id ?? ''}`,
    { enabled: Boolean(managing?.id), schema: AlbumDetailResponseSchema },
  );
  const allPhotosQ = useSelectList<T.PhotoItem>(
    ['user', 'photos', 'album-picker'],
    '/api/v1/user/photos',
    addOpen,
    100,
    PhotoListSchema,
  );

  const delAlbumMut = useOptimisticMutation<T.AlbumItem[], string>({
    queryKey: ALBUMS_KEY,
    mutationFn: (id) => api.delete(`/api/v1/user/albums/${id}`),
    update: (prev, id) => prev.filter((it) => it.id !== id),
    successMessage: t('common.deletedSuccess'),
    onSuccess: (_data, id) => setManaging((cur) => (cur?.id === id ? null : cur)),
  });

  const editAlbumMut = useOptimisticMutation<
    T.AlbumItem[],
    { id: string; body: { name: string; intro: string; is_public: boolean } }
  >({
    queryKey: ALBUMS_KEY,
    mutationFn: ({ id, body }) => api.put(`/api/v1/user/albums/${id}`, body),
    update: (prev, { id, body }) => prev.map((it) => (it.id === id ? { ...it, ...body } : it)),
    invalidateKeys: managing?.id ? [detailKey] : undefined,
    successMessage: t('common.savedSuccess'),
    onSuccess: (_data, { id, body }) => {
      setManaging((cur) => (cur?.id === id ? { ...cur, ...body } : cur));
      mod.close();
    },
  });

  const setCoverMut = useOptimisticMutation<
    T.AlbumDetailResponse,
    { album: T.AlbumItem; photo: T.PhotoItem }
  >({
    queryKey: detailKey,
    mutationFn: ({ album, photo }) =>
      api.put(`/api/v1/user/albums/${album.id}`, {
        name: album.name,
        intro: album.intro ?? '',
        is_public: album.is_public,
        cover_photo_id: photo.id,
      }),
    update: (prev, { photo }) => {
      if (prev.locked || !prev.album) return prev;
      return {
        ...prev,
        album: {
          ...prev.album,
          cover_photo_id: photo.id,
          cover_url: photo.thumbnail_url ?? photo.url,
          cover_thumbhash: photo.thumbhash ?? null,
        },
      };
    },
    invalidateKeys: [ALBUMS_KEY],
    successMessage: t('common.savedSuccess'),
  });

  const removePhotoMut = useOptimisticMutation<
    T.AlbumDetailResponse,
    { albumId: string; photoId: string }
  >({
    queryKey: detailKey,
    mutationFn: ({ albumId, photoId }) =>
      api.delete(`/api/v1/user/albums/${albumId}/photos`, { photo_ids: [photoId] }),
    update: (prev, { photoId }) => {
      if (prev.locked) return prev;
      const photos = prev.photos.filter((it) => it.id !== photoId);
      return {
        ...prev,
        photos,
        total: Math.max(0, prev.total - (prev.photos.length - photos.length)),
      };
    },
    invalidateKeys: [ALBUMS_KEY],
    successMessage: false,
  });

  const busy = m.isPending || editAlbumMut.isPending;
  const detailBusy = m.isPending || setCoverMut.isPending || removePhotoMut.isPending;
  const albums = albumsQ.data ?? [];
  const rawManaged = detailQ.data?.photos ?? [];
  const managed = React.useMemo(() => {
    if (!orderIds) return rawManaged;
    const byId = new Map(rawManaged.map((p) => [p.id, p]));
    const ordered = orderIds.map((id) => byId.get(id)).filter((p): p is T.PhotoItem => Boolean(p));
    const missing = rawManaged.filter((p) => !orderIds.includes(p.id));
    return [...ordered, ...missing];
  }, [rawManaged, orderIds]);
  const managedIds = new Set(managed.map((p) => p.id));
  const movePhoto = (idx: number, delta: -1 | 1) => {
    const curIds = managed.map((p) => p.id);
    const target = idx + delta;
    if (target < 0 || target >= curIds.length) return;
    const next = [...curIds];
    const [item] = next.splice(idx, 1);
    if (item !== undefined) next.splice(target, 0, item);
    setOrderIds(next);
  };
  const albumFields: FormFieldSpec[] = [
    { name: 'name', label: ax('name'), type: 'text', id: 'alb-name', required: true },
    { name: 'intro', label: ax('intro'), type: 'textarea', id: 'alb-intro', rows: 3 },
    { name: 'isPublic', label: ax('isPublic'), type: 'switch', id: 'alb-public' },
  ];
  const makeCreateBtn = (variant: K.ButtonVariant = 'default') => (
    <div className="flex items-center gap-2">
      <K.Button
        variant="outline"
        size="sm"
        icon={I.Sparkles}
        className="min-h-10 sm:min-h-8"
        onClick={() => setSmartOpen(true)}
      >
        {ax('createSmartBtn')}
      </K.Button>
      <K.Button
        variant={variant}
        size="sm"
        icon={I.Plus}
        className="min-h-10 sm:min-h-8"
        onClick={() => mod.openFor(null)}
      >
        {ax('createBtn')}
      </K.Button>
    </div>
  );

  return (
    <div className="space-y-6">
      <PageHeader title={ax('title')} actions={makeCreateBtn()} />
      <K.AsyncBlock
        q={albumsQ}
        empty={!albums.length}
        sk={[6, 'h-60 w-full rounded-card', 'grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3']}
        emptyIcon={I.FolderOpen}
        emptyTitle={ax('emptyTitle')}
        emptyAction={makeCreateBtn('neutral')}
      >
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
          {albums.map((a) => (
            <AlbumCard
              key={a.id}
              album={a}
              coverCls="h-40"
              plainCount
              badges={
                a.has_password || !a.is_public ? (
                  <>
                    {a.has_password && (
                      <K.Badge variant="warning" icon={I.Lock} className="gap-1 bg-card">
                        {ax('lockedBadge')}
                      </K.Badge>
                    )}
                    {!a.is_public && (
                      <K.Badge variant="secondary" className="bg-card">
                        {t('common.private')}
                      </K.Badge>
                    )}
                  </>
                ) : undefined
              }
            >
              <div className="gap-bridge-row flex flex-wrap items-center gap-2 border-t border-border pt-3">
                <K.Button
                  variant="outline"
                  size="sm"
                  icon={I.Images}
                  className="hit-target h-10 px-3 text-xs sm:h-8 sm:px-2"
                  onClick={() => setManaging(a)}
                >
                  {ax('managePhotos')}
                </K.Button>
                <K.Button
                  variant="outline"
                  size="sm"
                  icon={I.KeyRound}
                  className="hit-target h-10 px-3 text-xs sm:h-8 sm:px-2"
                  onClick={() => {
                    setPwd('');
                    setPwdAlbum(a);
                  }}
                >
                  {ax('setPassword')}
                </K.Button>
                <K.CopyButton
                  value={resolveAbsoluteUrl(`/albums/${a.id}`)}
                  label={ax('copyAlbumLink')}
                  className="hit-target h-10 w-10 sm:h-8 sm:w-8"
                />
                <K.Button
                  variant="ghost"
                  size="icon-sm"
                  icon={I.Pencil}
                  label={t('common.edit')}
                  className="hit-target h-10 w-10 sm:h-8 sm:w-8"
                  onClick={() => mod.openFor(a)}
                />
                <K.Button
                  variant="ghost"
                  size="icon-sm"
                  icon={I.Trash2}
                  label={t('common.delete')}
                  className="hit-target ml-auto h-10 w-10 text-destructive sm:h-8 sm:w-8"
                  onClick={() => {
                    if (!window.confirm(ax('deleteConfirm', { name: a.name }))) return;
                    delAlbumMut.mutate(a.id);
                  }}
                />
              </div>
            </AlbumCard>
          ))}
        </div>
      </K.AsyncBlock>
      <FormDialog
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-md"
        title={ax(mod.editing ? 'editBtn' : 'createBtn')}
        busy={busy}
        disabled={!mod.draft.v.name.trim()}
        {...mod.draft.bind}
        fields={albumFields}
        onSubmit={() => {
          if (!mod.draft.v.name.trim()) return;
          const body = {
            name: mod.draft.v.name.trim(),
            intro: mod.draft.v.intro.trim(),
            is_public: mod.draft.v.isPublic,
          };
          const editingId = mod.editing?.id;
          if (editingId) {
            editAlbumMut.mutate({ id: editingId, body });
            return;
          }
          m.fire(() => api.post('/api/v1/user/albums', body), t('common.savedSuccess'), mod.close);
        }}
      />
      <K.Modal
        {...K.bindOpen(pwdAlbum, setPwdAlbum)}
        className="w-[calc(100%-1.5rem)] max-w-md"
        icon={I.Lock}
        title={ax('passwordTitle')}
        busy={m.isPending}
        disabled={pwd.trim().length < 4}
        leftFooter={
          pwdAlbum?.has_password ? (
            <K.Button
              variant="outline"
              icon={I.LockOpen}
              disabled={m.isPending}
              onClick={() =>
                m.fire(
                  () => api.delete(`/api/v1/user/albums/${pwdAlbum.id}/password`),
                  ax('passwordRemoved'),
                  () => {
                    setPwdAlbum(null);
                    setPwd('');
                  },
                )
              }
            >
              {ax('removePassword')}
            </K.Button>
          ) : undefined
        }
        onSubmit={() => {
          if (!pwdAlbum || !pwd.trim()) return;
          m.fire(
            () => api.put(`/api/v1/user/albums/${pwdAlbum.id}/password`, { password: pwd.trim() }),
            ax('passwordUpdated'),
            () => {
              setPwdAlbum(null);
              setPwd('');
            },
          );
        }}
      >
        <K.TextField
          id="alb-pwd"
          label={ax('newPassword')}
          type="password"
          required
          minLength={4}
          value={pwd}
          onValue={setPwd}
        />
      </K.Modal>
      <K.Modal
        side="right"
        open={Boolean(managing)}
        onOpenChange={(o) => {
          if (!o) {
            setManaging(null);
            setOrderIds(null);
          }
        }}
        title={managing?.name}
        description={
          <span className="tabular-nums">{ax('photoCount', { count: managed.length })}</span>
        }
        className="vercel-elevated w-full max-w-lg rounded-none"
      >
        <div className="flex flex-wrap items-center justify-end gap-2">
          {orderIds && managing && (
            <K.Button
              size="sm"
              variant="secondary"
              icon={I.Save}
              loading={m.isPending}
              onClick={() =>
                m.fire(
                  () =>
                    api.put(`/api/v1/user/albums/${managing.id}/order`, { photo_ids: orderIds }),
                  t('common.savedSuccess'),
                  () => setOrderIds(null),
                )
              }
            >
              {ax('saveOrder')}
            </K.Button>
          )}
          <K.Button
            size="sm"
            icon={I.Plus}
            onClick={() => {
              picked.clear();
              setAddOpen(true);
            }}
          >
            {ax('addPhotos')}
          </K.Button>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain pr-2">
          <K.AsyncBlock
            q={detailQ}
            empty={!managed.length}
            sk={[4, 'aspect-square rounded-card', 'grid grid-cols-2 gap-3']}
            emptyNode={
              <p className="py-12 text-center text-sm text-muted-foreground">
                {t('common.noData')}
              </p>
            }
          >
            <PhotoCardGrid
              photos={managed}
              gridCls="grid grid-cols-2 gap-2 sm:gap-3"
              cardCls="rounded-card border border-border shadow-none"
              footer={(p, idx) => {
                const isCover = detailQ.data?.album?.cover_photo_id === p.id;
                return (
                  <div className="gap-bridge-row flex items-center justify-between gap-1 p-2">
                    <K.Button
                      variant="ghost"
                      size="icon-sm"
                      icon={I.ChevronLeft}
                      label={ax('moveEarlier')}
                      disabled={detailBusy || idx === 0}
                      className="h-8 w-7 shrink-0"
                      onClick={() => movePhoto(idx, -1)}
                    />
                    <K.Button
                      variant="ghost"
                      size="icon-sm"
                      icon={I.ChevronRight}
                      label={ax('moveLater')}
                      disabled={detailBusy || idx === managed.length - 1}
                      className="h-8 w-7 shrink-0"
                      onClick={() => movePhoto(idx, 1)}
                    />
                    <K.Button
                      size="sm"
                      variant={isCover ? 'secondary' : 'ghost'}
                      icon={
                        <K.MorphIcon
                          swapped={isCover}
                          a={<I.Star className="h-3 w-3" />}
                          b={<I.Star className="h-3 w-3 fill-current" />}
                        />
                      }
                      disabled={detailBusy}
                      className="hit-target h-10 min-w-0 flex-1 px-2 text-xs sm:h-8"
                      onClick={() => managing && setCoverMut.mutate({ album: managing, photo: p })}
                    >
                      <span className="truncate">{ax('setAsCover')}</span>
                    </K.Button>
                    <K.Button
                      variant="ghost"
                      size="icon-sm"
                      icon={I.X}
                      label={ax('removeFromAlbum')}
                      disabled={detailBusy}
                      className="hit-target h-10 w-10 shrink-0 text-destructive sm:h-8 sm:w-8"
                      onClick={() =>
                        managing && removePhotoMut.mutate({ albumId: managing.id, photoId: p.id })
                      }
                    />
                  </div>
                );
              }}
            />
          </K.AsyncBlock>
        </div>
      </K.Modal>
      <K.Modal
        open={smartOpen}
        onOpenChange={setSmartOpen}
        className="w-[calc(100%-1.5rem)] max-w-md"
        icon={I.Sparkles}
        title={ax('createSmartBtn')}
        busy={m.isPending}
        disabled={!smartName.trim()}
        onSubmit={() => {
          if (!smartName.trim()) return;
          const tags = smartTags
            .split(',')
            .map((s) => s.trim())
            .filter(Boolean);
          m.fire(
            () =>
              api.post('/api/v1/user/albums/smart', {
                name: smartName.trim(),
                intro: smartIntro.trim(),
                is_public: smartPublic,
                smart_rules: {
                  ...(tags.length ? { tags } : {}),
                  ...(smartMime.trim() ? { mime_prefix: smartMime.trim() } : {}),
                },
              }),
            t('common.savedSuccess'),
            () => {
              setSmartOpen(false);
              setSmartName('');
              setSmartIntro('');
              setSmartTags('');
              setSmartMime('');
              setSmartPublic(false);
            },
          );
        }}
      >
        <div className="space-y-3">
          <K.TextField
            id="smart-alb-name"
            label={ax('name')}
            required
            value={smartName}
            onValue={setSmartName}
          />
          <K.TextField
            id="smart-alb-intro"
            label={ax('intro')}
            value={smartIntro}
            onValue={setSmartIntro}
          />
          <K.TextField
            id="smart-alb-tags"
            label={ax('smartTagsLabel')}
            placeholder="portrait, wallpaper"
            value={smartTags}
            onValue={setSmartTags}
          />
          <K.TextField
            id="smart-alb-mime"
            label={ax('smartMimeLabel')}
            placeholder="image/webp"
            value={smartMime}
            onValue={setSmartMime}
          />
          <div className="flex items-center justify-between pt-1">
            <span className="text-xs font-medium">{ax('isPublic')}</span>
            <K.Switch checked={smartPublic} onCheckedChange={setSmartPublic} />
          </div>
        </div>
      </K.Modal>
      <K.Modal
        open={addOpen}
        onOpenChange={setAddOpen}
        className="w-[calc(100%-1.5rem)] max-w-2xl"
        title={ax('addPhotos')}
        busy={m.isPending}
        disabled={!picked.count}
        submitLabel={
          <span className="tabular-nums">{`${t('common.confirm')} (${picked.count})`}</span>
        }
        onSubmit={() => {
          if (!managing || !picked.count) return;
          m.fire(
            () =>
              api.post(`/api/v1/user/albums/${managing.id}/photos`, {
                photo_ids: Array.from(picked.selected),
              }),
            ax('addedToAlbum'),
            () => {
              setAddOpen(false);
              picked.clear();
            },
          );
        }}
      >
        <div className="h-80 overflow-y-auto overscroll-contain pr-2">
          <PhotoPickGrid
            photos={(allPhotosQ.data ?? []).filter((p) => !managedIds.has(p.id))}
            picked={picked.selected}
            onToggle={picked.toggle}
            cols="grid-cols-2 sm:grid-cols-4"
          />
        </div>
      </K.Modal>
    </div>
  );
}

export function SharesPage() {
  const { t, i18n } = useTranslation();
  const sx = scopeT(t, 'shares');
  const m = useApiMutation(SHARES_KEY);
  const sharesQ = useSelectList<T.ShareItem>(SHARES_KEY, '/api/v1/user/shares');
  const mod = useEntityModal<
    T.ShareItem,
    { title: string; pwd: string; clearPwd: boolean; expires: string }
  >((s) => ({
    title: s?.title ?? '',
    pwd: '',
    clearPwd: false,
    expires: toLocalDateTimeInput(s?.expires_at),
  }));
  const selPhotos = useSelection();
  const selAlbums = useSelection();
  const photosQ = useSelectList<T.PhotoItem>(
    ['user', 'photos', 'share-picker'],
    '/api/v1/user/photos',
    mod.open,
    60,
    PhotoListSchema,
  );
  const albumsQ = useSelectList<T.AlbumItem>(ALBUMS_KEY, '/api/v1/user/albums', mod.open);

  const delShareMut = useOptimisticMutation<T.ShareItem[], string>({
    queryKey: SHARES_KEY,
    mutationFn: (id) => api.delete(`/api/v1/user/shares/${id}`),
    update: (prev, id) => prev.filter((it) => it.id !== id),
    successMessage: t('common.deletedSuccess'),
  });

  const editShareMut = useOptimisticMutation<
    T.ShareItem[],
    { id: string; body: Record<string, unknown>; patch: Partial<T.ShareItem> }
  >({
    queryKey: SHARES_KEY,
    mutationFn: ({ id, body }) => api.put(`/api/v1/user/shares/${id}`, body),
    update: (prev, { id, patch }) => prev.map((it) => (it.id === id ? { ...it, ...patch } : it)),
    successMessage: t('common.savedSuccess'),
    onSuccess: mod.close,
  });

  const openForm = (s: T.ShareItem | null) => {
    mod.openFor(s);
    selPhotos.setSelected(new Set(s?.photo_ids ?? []));
    selAlbums.setSelected(new Set(s?.album_ids ?? []));
  };
  const makeCreateBtn = (variant: K.ButtonVariant = 'default') => (
    <K.Button
      variant={variant}
      size="sm"
      icon={I.Plus}
      className="min-h-10 sm:min-h-8"
      onClick={() => openForm(null)}
    >
      {sx('createBtn')}
    </K.Button>
  );
  const shareFields: FormFieldSpec[] = [
    {
      name: 'title',
      label: sx('shareTitle'),
      type: 'text',
      id: 'shr-title',
      required: true,
    },
    { name: 'expires', label: sx('expiryLabel'), type: 'datetime-local', id: 'shr-exp' },
    {
      name: 'pwd',
      label: sx('passwordLabel'),
      type: 'password',
      id: 'shr-pwd',
      disabled: mod.draft.v.clearPwd,
      span: !mod.editing?.has_password,
    },
    ...(mod.editing?.has_password
      ? [
          {
            name: 'clearPwd',
            label: sx('clearPassword'),
            type: 'switch' as const,
            id: 'shr-clear-pwd',
          },
        ]
      : []),
  ];

  return (
    <div className="space-y-6">
      <PageHeader title={sx('title')} actions={makeCreateBtn()} />
      <K.DataCardTable
        q={sharesQ}
        rows={sharesQ.data ?? []}
        rowKey={(s) => s.id}
        empty={sx('emptyTitle')}
        emptyIcon={I.Share2}
        emptyAction={makeCreateBtn('neutral')}
        headers={[
          sx('shareTitle'),
          t('admin.sharesAdmin.slug'),
          t('admin.sharesAdmin.views'),
          t('admin.sharesAdmin.expiresAt'),
          [t('common.actions'), 'w-40 text-right'],
        ]}
        cells={(s) => {
          const path = `/s/${s.slug}`;
          return [
            <div key="t" className="flex items-center gap-2">
              <span className="font-medium">{s.title || s.slug}</span>
              {s.has_password && (
                <K.Badge
                  variant="warning"
                  icon={<I.Lock className="h-3 w-3" />}
                  className="gap-1 text-xs"
                >
                  {t('albums.lockedBadge')}
                </K.Badge>
              )}
            </div>,
            <code key="p" className="font-mono text-xs text-muted-foreground tabular-nums">
              {path}
            </code>,
            <span
              key="v"
              className="inline-flex items-center gap-1 text-xs text-muted-foreground tabular-nums"
            >
              <I.Eye className="h-3 w-3 shrink-0" />
              {s.views}
            </span>,
            dtCell(s.expires_at, i18n.language, t('common.permanent')),
            [
              <div key="a" className="gap-bridge-row flex flex-wrap items-center justify-end gap-1">
                <K.CopyButton
                  value={resolveAbsoluteUrl(path)}
                  label={sx('copyLink')}
                  className="h-10 w-10 sm:h-8 sm:w-8"
                />
                <Link
                  to={path}
                  title={sx('openLink')}
                  aria-label={sx('openLink')}
                  className={K.btnClass('ghost', 'icon-sm', 'hit-target h-10 w-10 sm:h-8 sm:w-8')}
                >
                  <I.ExternalLink className="h-4 w-4 shrink-0" />
                </Link>
                <K.Button
                  variant="ghost"
                  size="icon-sm"
                  icon={I.Pencil}
                  label={t('common.edit')}
                  className="h-10 w-10 sm:h-8 sm:w-8"
                  onClick={() => openForm(s)}
                />
                <K.Button
                  variant="ghost"
                  size="icon-sm"
                  icon={I.Trash2}
                  label={t('common.delete')}
                  className="h-10 w-10 text-destructive sm:h-8 sm:w-8"
                  onClick={() => {
                    if (!window.confirm(sx('deleteConfirm', { title: s.title || s.slug }))) return;
                    delShareMut.mutate(s.id);
                  }}
                />
              </div>,
              'text-right',
            ],
          ];
        }}
      />
      <K.Modal
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-lg"
        title={sx(mod.editing ? 'editBtn' : 'createBtn')}
        busy={m.isPending || editShareMut.isPending}
        disabled={!mod.editing && !selPhotos.count && !selAlbums.count}
        onSubmit={() => {
          const editing = mod.editing;
          const v = mod.draft.v;
          const title = v.title.trim() || sx('defaultTitle');
          const expiresAt = v.expires ? new Date(v.expires).toISOString() : null;
          const body: Record<string, unknown> = { title, expires_at: expiresAt };
          const hasNewPwd = Boolean(v.pwd.trim());
          if (hasNewPwd) body.password = v.pwd.trim();
          else if (editing && v.clearPwd)
            Object.assign(body, { clear_password: true, password: '' });
          const photoIds = Array.from(selPhotos.selected);
          const albumIds = Array.from(selAlbums.selected);
          const includeItems = !editing || selPhotos.count > 0 || selAlbums.count > 0;
          if (includeItems) Object.assign(body, { photo_ids: photoIds, album_ids: albumIds });
          if (editing) {
            const patch: Partial<T.ShareItem> = { title, expires_at: expiresAt };
            if (hasNewPwd) patch.has_password = true;
            else if (v.clearPwd) patch.has_password = false;
            if (includeItems) {
              patch.photo_ids = photoIds;
              patch.album_ids = albumIds;
            }
            editShareMut.mutate({ id: editing.id, body, patch });
            return;
          }
          m.fire(
            async () => {
              const created = await api.post<T.ShareItem>('/api/v1/user/shares', body);
              if (created?.slug) await copyToClipboard(resolveAbsoluteUrl(`/s/${created.slug}`));
            },
            sx('createdLink'),
            mod.close,
          );
        }}
      >
        <FormGrid {...mod.draft.bind} fields={shareFields} />
        {(albumsQ.data ?? []).length > 0 && (
          <K.Field label={sx('selectAlbums')}>
            <K.CheckGrid
              prefix="share-album"
              className="bg-subtle"
              items={(albumsQ.data ?? []).map((a) => ({
                id: a.id,
                label: a.name,
                badge: `(${a.photo_count})`,
              }))}
              selected={selAlbums.selected}
              onToggle={selAlbums.toggle}
            />
          </K.Field>
        )}
        {(photosQ.data ?? []).length > 0 && (
          <K.Field
            label={
              <span className="tabular-nums">{`${sx('selectPhotos')} (${selPhotos.count})`}</span>
            }
          >
            <PhotoPickGrid
              photos={photosQ.data ?? []}
              picked={selPhotos.selected}
              onToggle={selPhotos.toggle}
              cols="grid-cols-3 sm:grid-cols-6"
            />
          </K.Field>
        )}
      </K.Modal>
    </div>
  );
}
