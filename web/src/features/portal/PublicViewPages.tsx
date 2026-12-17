import { keepPreviousData, useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useParams } from 'react-router';
import { SafeMarkdown } from '@/components/home-blocks';
import { AlbumCard, PhotoCardGrid } from '@/components/media';
import { CenterCard, NavViewer } from '@/components/shell/chrome';
import { useSubmit } from '@/components/shell/hooks';
import { useApiQuery, useConfigs, useOptimisticMutation } from '@/components/shell/queries';
import { ReportDialog } from '@/components/support-blocks';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import * as A from '@/lib/api';
import { formatDate, formatDateTime } from '@/lib/format';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { cn, isSafeHttpUrl, safeCssUrl } from '@/lib/utils';

export function PageTitle({ title }: { title?: string }) {
  const { data: configs } = useConfigs();
  const siteName = configs?.site?.name || configs?.site?.title;
  if (!title) return null;
  return <title>{siteName ? `${title} · ${siteName}` : title}</title>;
}

const ErrorBox = ({ title, desc }: { title: string; desc?: string }) => (
  <div className="mx-auto max-w-md py-12">
    <K.ErrAlert title={title} msg={desc} />
  </div>
);

const GRID_SKELETON_KEYS = ['s1', 's2', 's3', 's4', 's5', 's6', 's7', 's8'] as const;

const GridSkeleton = () => (
  <div className="space-y-4 py-6">
    <K.Skeleton className="h-24 w-full rounded-card" />
    <div className="grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4">
      {GRID_SKELETON_KEYS.map((k) => (
        <K.Skeleton key={k} className="aspect-square rounded-card" />
      ))}
    </div>
  </div>
);

const PhotoThumbs = (p: { photos: T.PhotoItem[]; onOpen: (i: number) => void }) => (
  <PhotoCardGrid
    photos={p.photos}
    onOpen={p.onOpen}
    gridCls="grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5"
  />
);

export const flipLike = <X extends { liked?: boolean; likes_count?: number }>(
  x: X,
  cur?: boolean,
): X => ({
  ...x,
  liked: !cur,
  likes_count: Math.max(0, (x.likes_count ?? 0) + (cur ? -1 : 1)),
});

function UnlockCard(p: {
  inputId: string;
  title: string;
  btnLabel: string;
  endpoint: string;
  onUnlocked: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [pwd, setPwd] = React.useState('');
  const sub = useSubmit();
  return (
    <CenterCard
      minH="min-h-[65vh]"
      bodyCls="space-y-4"
      title={
        <div className="space-y-2 text-center">
          <I.Lock className="mx-auto h-6 w-6 text-muted-foreground" />
          <span className="type-vercel-heading-sm text-box-trim block text-foreground">
            {p.title}
          </span>
        </div>
      }
    >
      {sub.error && (
        <K.AlertBox variant="destructive" icon={I.AlertCircle}>
          {sub.error}
        </K.AlertBox>
      )}
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (pwd.trim())
            void sub.run(async () => {
              await A.api.post(p.endpoint, { password: pwd.trim() });
              setPwd('');
              await p.onUnlocked();
            });
        }}
        className="space-y-4"
      >
        <K.TextField
          id={p.inputId}
          label={t('albums.unlockInput')}
          type="password"
          required
          autoFocus
          disabled={sub.busy}
          value={pwd}
          onValue={setPwd}
        />
        <K.Button
          type="submit"
          loading={sub.busy}
          disabled={!pwd.trim()}
          icon={I.Unlock}
          className="w-full"
        >
          {p.btnLabel}
        </K.Button>
      </form>
    </CenterCard>
  );
}

export function LikeReportBar(p: {
  liked?: boolean;
  likes?: number;
  busy?: boolean;
  mode?: 'bar' | 'card' | 'compact';
  onLike: () => void;
  onReport: () => void;
}) {
  const { t } = useTranslation();
  const bar = p.mode === 'bar';
  const ic = p.mode === 'compact' ? 'h-3 w-3' : 'h-4 w-4';
  return (
    <div className={cn('gap-bridge-row flex shrink-0 items-center', bar ? 'gap-2' : 'gap-1')}>
      <K.Button
        variant={bar ? (p.liked ? 'secondary' : 'outline') : 'ghost'}
        size="sm"
        disabled={p.busy}
        aria-label={t(p.liked ? 'social.liked' : 'social.like')}
        onClick={p.onLike}
        className={!bar ? 'hit-target h-8 gap-1 px-2 text-xs' : 'hit-target'}
      >
        <K.MorphIcon
          swapped={Boolean(p.liked)}
          a={<I.Heart className={ic} />}
          b={<I.Heart className={cn(ic, 'fill-destructive text-destructive')} />}
          iconClassName={ic}
        />
        <span className="tabular-nums">{p.likes ?? 0}</span>
      </K.Button>
      {bar ? (
        <K.Button variant="ghost" size="sm" icon={I.Flag} onClick={p.onReport}>
          {t('social.report')}
        </K.Button>
      ) : (
        <K.Button
          variant="ghost"
          size="icon-sm"
          icon={<I.Flag className={cn(ic, 'text-muted-foreground')} />}
          label={t('social.report')}
          className="hit-target h-8 w-8"
          onClick={p.onReport}
        />
      )}
    </div>
  );
}

export function UserPublicPage() {
  const { t, i18n } = useTranslation();
  const { username = '' } = useParams<{ username: string }>();
  const [viewerIdx, setViewerIdx] = React.useState<number | null>(null);
  const q = useApiQuery<T.PublicUserProfile>(
    ['explore', 'user', username],
    `/api/v2/explore/users/${encodeURIComponent(username)}`,
    { enabled: Boolean(username), retry: false },
  );
  if (q.isLoading) return <GridSkeleton />;
  if (q.isError || !q.data)
    return <ErrorBox title={t('publicUser.notFound')} desc={q.error?.message} />;
  const p = q.data;
  const [photos, albums, bg] = [p.photos ?? [], p.albums ?? [], safeCssUrl(p.background_url)];
  return (
    <>
      <PageTitle title={p.nickname || `@${p.username}`} />
      <div className="space-y-6">
        <K.Card className="overflow-hidden">
          <div
            className="h-32 w-full border-b border-border bg-muted bg-cover bg-center sm:h-40"
            style={bg ? { backgroundImage: bg } : undefined}
          />
          <div className="p-6">
            <div className="flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
              <div className="flex items-center gap-4">
                <K.UserAvatar
                  src={p.avatar_url}
                  name={p.nickname || p.username}
                  alt={p.username}
                  className="h-16 w-16 border border-border"
                />
                <div className="space-y-1">
                  <h1 className="type-vercel-heading text-box-trim text-foreground">
                    {p.nickname || p.username}
                  </h1>
                  <p className="font-mono text-xs text-muted-foreground">@{p.username}</p>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-xs text-muted-foreground tabular-nums">
                <span className="inline-flex items-center gap-2 text-secondary-foreground">
                  <I.Image className="h-4 w-4 text-muted-foreground" />
                  {p.photo_count ?? photos.length}
                </span>
                <span className="inline-flex items-center gap-2 text-secondary-foreground">
                  <I.FolderOpen className="h-4 w-4 text-muted-foreground" />
                  {p.album_count ?? albums.length}
                </span>
                {p.created_at && (
                  <span className="inline-flex items-center gap-2">
                    <I.Calendar className="h-4 w-4 text-muted-foreground" />
                    {t('publicUser.joinedAt', { date: formatDate(p.created_at, i18n.language) })}
                  </span>
                )}
              </div>
            </div>
            {p.bio && (
              <p className="mt-4 max-w-2xl text-sm leading-relaxed text-secondary-foreground">
                {p.bio}
              </p>
            )}
          </div>
        </K.Card>
        <K.TabBar
          defaultValue="photos"
          keepAlive
          items={[
            {
              value: 'photos',
              label: (
                <span className="tabular-nums">
                  {`${t('publicUser.photosTab')} (${photos.length})`}
                </span>
              ),
              icon: I.Image,
              body: !photos.length ? (
                <K.EmptyState icon={I.Image} title={t('explore.emptyPhotos')} />
              ) : (
                <PhotoThumbs photos={photos} onOpen={setViewerIdx} />
              ),
            },
            {
              value: 'albums',
              label: (
                <span className="tabular-nums">
                  {`${t('publicUser.albumsTab')} (${albums.length})`}
                </span>
              ),
              icon: I.FolderOpen,
              body: !albums.length ? (
                <K.EmptyState icon={I.FolderOpen} title={t('explore.emptyAlbums')} />
              ) : (
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                  {albums.map((a) => (
                    <AlbumCard key={a.id} album={a} coverCls="h-40" />
                  ))}
                </div>
              ),
            },
          ]}
        />
        <NavViewer photos={photos} index={viewerIdx} setIndex={setViewerIdx} readOnly />
      </div>
    </>
  );
}

function PublicCollectionShell(p: {
  header: React.ReactNode;
  liked?: boolean;
  likes?: number;
  busy: boolean;
  onLike: () => void;
  reportEndpoint?: string;
  reportLabel: string;
  photos: T.PhotoItem[];
  extraTop?: React.ReactNode;
  hasContent: boolean;
  pager?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const [viewerIdx, setViewerIdx] = React.useState<number | null>(null);
  const [reportOpen, setReportOpen] = React.useState(false);
  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 border-b border-border pb-6 sm:flex-row sm:items-end sm:justify-between">
        <div className="min-w-0 space-y-3">{p.header}</div>
        <LikeReportBar
          mode="bar"
          liked={p.liked}
          likes={p.likes}
          busy={p.busy}
          onLike={p.onLike}
          onReport={() => setReportOpen(true)}
        />
      </div>
      {p.extraTop}
      {!p.hasContent ? (
        <K.EmptyState title={t('common.noData')} />
      ) : (
        p.photos.length > 0 && (
          <>
            <PhotoThumbs photos={p.photos} onOpen={setViewerIdx} />
            {p.pager}
          </>
        )
      )}
      <NavViewer photos={p.photos} index={viewerIdx} setIndex={setViewerIdx} readOnly />
      {p.reportEndpoint && (
        <ReportDialog
          open={reportOpen}
          onOpenChange={setReportOpen}
          endpoint={p.reportEndpoint}
          targetLabel={p.reportLabel}
        />
      )}
    </div>
  );
}

export function AlbumUnlockPage() {
  const { t } = useTranslation();
  const { id } = useParams<{ id: string }>();
  const qc = useQueryClient();
  const queryKey = ['explore', 'album', id] as const;
  const q = useApiQuery<T.AlbumDetailResponse>(queryKey, `/api/v2/explore/albums/${id}`, {
    enabled: Boolean(id),
    retry: false,
  });
  const likeMut = useOptimisticMutation<T.AlbumDetailResponse, boolean>({
    queryKey,
    mutationFn: (liked) => A.api.post(`/api/v2/explore/albums/${id}/${liked ? 'unlike' : 'like'}`),
    update: (prev, liked) => (prev.album ? { ...prev, album: flipLike(prev.album, liked) } : prev),
  });
  if (q.isLoading) return <GridSkeleton />;
  if (q.isError || !q.data)
    return <ErrorBox title={t('common.loadError')} desc={q.error?.message} />;
  const { album, locked, photos } = q.data;
  if (locked) {
    const lockedTitle = album?.name || t('albums.unlockTitle');
    return (
      <>
        <PageTitle title={lockedTitle} />
        <UnlockCard
          inputId="album-unlock-pwd"
          title={lockedTitle}
          btnLabel={t('albums.unlockBtn')}
          endpoint={`/api/v2/explore/albums/${id}/unlock`}
          onUnlocked={() => qc.invalidateQueries({ queryKey })}
        />
      </>
    );
  }
  if (!album) return <ErrorBox title={t('common.loadError')} />;
  const owner = album.owner?.username || album.username;
  return (
    <>
      <PageTitle title={album.name} />
      <PublicCollectionShell
        liked={album.liked}
        likes={album.likes_count}
        busy={likeMut.isPending}
        reportEndpoint={id ? `/api/v2/explore/albums/${id}/report` : undefined}
        reportLabel={album.name}
        photos={photos}
        hasContent={photos.length > 0}
        onLike={() => id && likeMut.mutate(Boolean(album.liked))}
        header={
          <>
            <div className="flex flex-wrap items-center gap-3">
              <h1 className="type-vercel-heading text-box-trim text-foreground">{album.name}</h1>
              {album.has_password && (
                <K.Badge variant="warning" icon={I.Lock} className="gap-1">
                  {t('albums.lockedBadge')}
                </K.Badge>
              )}
            </div>
            {album.intro && (
              <p className="max-w-2xl text-sm leading-relaxed text-secondary-foreground">
                {album.intro}
              </p>
            )}
            <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-xs text-muted-foreground tabular-nums">
              <span className="inline-flex items-center gap-2">
                <I.Image className="h-4 w-4" />
                {t('albums.photoCount', { count: photos.length || album.photo_count })}
              </span>
              {owner && (
                <Link
                  to={`/u/${owner}`}
                  onPointerEnter={() => prefetchRoute(`/u/${owner}`)}
                  onFocus={() => prefetchRoute(`/u/${owner}`)}
                  className="inline-flex items-center gap-2 font-medium text-secondary-foreground transition-colors hover:text-foreground"
                >
                  <I.User className="h-4 w-4 text-muted-foreground" />@{owner}
                </Link>
              )}
            </div>
          </>
        }
      />
    </>
  );
}

type ShareVisitorCache = { data: T.ShareVisitorResponse; meta?: A.PaginationMeta };

export function ShareViewPage() {
  const { t, i18n } = useTranslation();
  const { slug } = useParams<{ slug: string }>();
  const qc = useQueryClient();
  const [page, setPage] = React.useState(1);
  const baseKey = ['share', 'visitor', slug] as const;
  const pageKey = ['share', 'visitor', slug, page] as const;
  const q = useQuery<ShareVisitorCache, Error>({
    queryKey: pageKey,
    enabled: Boolean(slug),
    placeholderData: keepPreviousData,
    retry: false,
    queryFn: async ({ signal }) => {
      const r = await A.api.getEnvelope<T.ShareVisitorResponse>(
        `/api/v2/shares/${slug}`,
        { page, per_page: 20 },
        { signal },
      );
      return { data: r.data, meta: r.meta };
    },
  });
  const likeMut = useOptimisticMutation<ShareVisitorCache, void>({
    queryKey: pageKey,
    invalidateKeys: [baseKey],
    mutationFn: () => A.api.post(`/api/v2/shares/${slug}/like`),
    update: (prev) =>
      prev.data.share
        ? {
            ...prev,
            data: {
              ...prev.data,
              share: flipLike(prev.data.share, prev.data.share.liked),
            },
          }
        : prev,
  });
  if (q.isLoading) return <GridSkeleton />;
  if (q.isError || !q.data?.data)
    return <ErrorBox title={t('shares.expiredOrMissing')} desc={q.error?.message} />;
  const { share, locked, photos, albums } = q.data.data;
  if (locked) {
    const lockedTitle = share?.title || t('shares.unlockTitle');
    return (
      <>
        <PageTitle title={lockedTitle} />
        <UnlockCard
          inputId="share-unlock-pwd"
          title={lockedTitle}
          btnLabel={t('shares.unlockBtn')}
          endpoint={`/api/v2/shares/${slug}/unlock`}
          onUnlocked={async () => {
            setPage(1);
            await qc.invalidateQueries({ queryKey: baseKey });
          }}
        />
      </>
    );
  }
  if (!share) return <ErrorBox title={t('shares.expiredOrMissing')} />;
  const meta = q.data.meta ?? { page, per_page: 20, total: photos.length };
  const totalPages = Math.max(1, Math.ceil((meta.total || 0) / 20));
  const shareTitle = share.title || share.slug;
  return (
    <>
      <PageTitle title={shareTitle} />
      <PublicCollectionShell
        liked={share.liked}
        likes={share.likes_count}
        busy={likeMut.isPending}
        reportEndpoint={slug ? `/api/v2/shares/${slug}/report` : undefined}
        reportLabel={shareTitle}
        photos={photos}
        hasContent={photos.length > 0 || albums.length > 0}
        pager={
          totalPages > 1 && (
            <K.Pager page={page} total={meta.total} totalPages={totalPages} onPage={setPage} />
          )
        }
        onLike={() => slug && likeMut.mutate()}
        header={
          <>
            <h1 className="type-vercel-heading text-box-trim text-foreground">{shareTitle}</h1>
            <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-xs text-muted-foreground tabular-nums">
              <span className="inline-flex items-center gap-2">
                <I.Eye className="h-4 w-4" />
                {t('shares.views', { count: share.views })}
              </span>
              {share.expires_at && (
                <span className="inline-flex items-center gap-2">
                  <I.Clock className="h-4 w-4" />
                  {formatDateTime(share.expires_at, i18n.language)}
                </span>
              )}
            </div>
          </>
        }
        extraTop={
          albums.length > 0 && (
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
              {albums.map((a) => (
                <AlbumCard key={a.id} album={a} coverCls="h-32" plainCount />
              ))}
            </div>
          )
        }
      />
    </>
  );
}

export function CustomPageView() {
  const { t } = useTranslation();
  const { slug = '' } = useParams<{ slug: string }>();
  const q = useApiQuery<T.CustomPageItem>(
    ['public', 'page', slug],
    `/api/v2/pages/${encodeURIComponent(slug)}`,
    { enabled: Boolean(slug), retry: false },
  );
  if (q.isLoading)
    return (
      <div className="mx-auto max-w-3xl space-y-4 py-8">
        <K.Skeleton className="h-8 w-56" />
        <K.Skeleton className="h-64 w-full rounded-card" />
      </div>
    );
  if (q.isError || !q.data) return <ErrorBox title={t('common.noData')} desc={q.error?.message} />;
  const pg = q.data;
  const breadcrumb = (
    <nav
      aria-label="Breadcrumb"
      className="gap-bridge-items flex items-center gap-2 text-xs text-muted-foreground"
    >
      <Link
        to="/"
        onPointerEnter={() => prefetchRoute('/')}
        onFocus={() => prefetchRoute('/')}
        className="text-box-trim transition-colors duration-150 hover:text-foreground"
      >
        {t('portal.nav.home')}
      </Link>
      <span aria-hidden="true">/</span>
      <span className="truncate text-foreground">{pg.name}</span>
    </nav>
  );
  const pageTitle = pg.title || pg.name;
  if (pg.type === 'external' && pg.url && isSafeHttpUrl(pg.url))
    return (
      <>
        <PageTitle title={pageTitle} />
        <div className="mx-auto max-w-xl space-y-6 py-6">
          {breadcrumb}
          <K.Box title={pageTitle} bodyCls="space-y-4 text-center">
            <p className="break-all font-mono text-xs text-muted-foreground tabular-nums">
              {pg.url}
            </p>
            <a
              href={pg.url}
              target="_blank"
              rel="noopener noreferrer"
              className={K.btnClass('default', 'default')}
            >
              <I.ExternalLink className="h-4 w-4 shrink-0" />
              {pg.name}
            </a>
          </K.Box>
        </div>
      </>
    );
  return (
    <>
      <PageTitle title={pageTitle} />
      <article className="mx-auto max-w-4xl space-y-6 py-4">
        <div className="space-y-3 border-b border-border pb-6">
          {breadcrumb}
          <h1 className="type-vercel-heading text-box-trim text-foreground">{pageTitle}</h1>
        </div>
        <K.Card className="p-6 sm:p-10">
          {pg.content ? (
            <SafeMarkdown content={pg.content} />
          ) : (
            <p className="text-sm text-muted-foreground">{t('common.noData')}</p>
          )}
        </K.Card>
      </article>
    </>
  );
}
