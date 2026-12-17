import { keepPreviousData, useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useSearchParams } from 'react-router';
import { AlbumCard, PhotoCardGrid } from '@/components/media';
import { NavViewer } from '@/components/shell/chrome';
import { useDebouncedValue } from '@/components/shell/hooks';
import { ReportDialog } from '@/components/support-blocks';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { flipLike, LikeReportBar, PageTitle } from '@/features/portal/PublicViewPages';
import * as A from '@/lib/api';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

type ExplorePagedLikeCache = {
  items: Array<{ id: string; liked?: boolean; likes_count?: number }>;
  meta: A.PaginationMeta;
};

export function ExplorePage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const [searchParams, setSearchParams] = useSearchParams();
  const tab: 'photos' | 'albums' = searchParams.get('tab') === 'albums' ? 'albums' : 'photos';
  const tag = searchParams.get('tag') ?? '';
  const sortBy: 'newest' | 'popular' =
    searchParams.get('sort') === 'popular' ? 'popular' : 'newest';
  const urlQ = searchParams.get('q') ?? '';
  const rawPage = Number.parseInt(searchParams.get('page') ?? '1', 10);
  const page = Number.isFinite(rawPage) && rawPage > 0 ? rawPage : 1;

  const [draft, setDraft] = React.useState<{ base: string; value: string } | null>(null);
  const searchInput = draft && draft.base === urlQ ? draft.value : urlQ;
  const trimmedInput = searchInput.trim();
  const debouncedInput = useDebouncedValue(trimmedInput, 300);

  const updateParams = React.useCallback(
    (
      patch: Partial<{
        tab: 'photos' | 'albums';
        tag: string;
        sort: 'newest' | 'popular';
        q: string;
        page: number;
      }>,
      replace = false,
    ) => {
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          const apply = (k: string, val: string | number | undefined, def: string | number) => {
            if (val === undefined) return;
            if (val === def || val === '') next.delete(k);
            else next.set(k, String(val));
          };
          apply('tab', patch.tab, 'photos');
          apply('tag', patch.tag, '');
          apply('sort', patch.sort, 'newest');
          apply('q', patch.q, '');
          apply('page', patch.page, 1);
          return next;
        },
        { replace },
      );
    },
    [setSearchParams],
  );

  React.useEffect(() => {
    if (debouncedInput === trimmedInput && debouncedInput !== urlQ) {
      updateParams({ q: debouncedInput, page: 1 }, true);
    }
  }, [debouncedInput, trimmedInput, urlQ, updateParams]);

  const [viewerIdx, setViewerIdx] = React.useState<number | null>(null);
  const [report, setReport] = React.useState<{ endpoint: string; label: string } | null>(null);
  const tagsQ = useQuery({
    queryKey: ['explore', 'popular-tags'],
    queryFn: ({ signal }) =>
      A.fetchList<T.PopularTag>('/api/v2/explore/photos/popular-tags', undefined, signal),
    staleTime: 60_000,
  });

  const photoSort = sortBy === 'popular' ? 'likes' : 'created_at';
  const photosQ = useQuery({
    queryKey: ['explore', 'photos', { page, q: urlQ, tag: tag || undefined, sort_by: photoSort }],
    enabled: tab === 'photos',
    placeholderData: keepPreviousData,
    queryFn: ({ signal }) =>
      A.fetchPage<T.ExplorePhotoItem>(
        '/api/v2/explore/photos',
        page,
        24,
        { q: urlQ || undefined, tag: tag || undefined, sort_by: photoSort },
        signal,
      ),
  });
  const albumsQ = useQuery({
    queryKey: ['explore', 'albums', { page, q: urlQ }],
    enabled: tab === 'albums',
    placeholderData: keepPreviousData,
    queryFn: ({ signal }) =>
      A.fetchPage<T.AlbumItem>(
        '/api/v2/explore/albums',
        page,
        18,
        { q: urlQ || undefined },
        signal,
      ),
  });

  const photoItems = photosQ.data?.items ?? [];
  const photoMeta = photosQ.data?.meta ?? { page, per_page: 24, total: 0 };
  const photoTotalPages = Math.max(1, Math.ceil((photoMeta.total || 0) / 24));
  const albumItems = albumsQ.data?.items ?? [];
  const albumMeta = albumsQ.data?.meta ?? { page, per_page: 18, total: 0 };
  const albumTotalPages = Math.max(1, Math.ceil((albumMeta.total || 0) / 18));

  const likeMut = useMutation({
    mutationFn: ({ kind, id, liked }: { kind: 'photos' | 'albums'; id: string; liked?: boolean }) =>
      A.api.post(`/api/v2/explore/${kind}/${id}/${liked ? 'unlike' : 'like'}`),
    onMutate: async ({ kind, id, liked }) => {
      const qk = ['explore', kind] as const;
      if (qc.isFetching({ queryKey: qk }) > 0) {
        await qc.cancelQueries({ queryKey: qk });
      }
      const snaps = qc.getQueriesData<ExplorePagedLikeCache>({ queryKey: qk });
      qc.setQueriesData<ExplorePagedLikeCache>({ queryKey: qk }, (old) =>
        old
          ? {
              ...old,
              items: old.items.map((it) => (it.id === id ? flipLike(it, liked) : it)),
            }
          : old,
      );
      return { snaps };
    },
    onError: (err, _vars, ctx) => {
      if (ctx) {
        for (const [k, data] of ctx.snaps) qc.setQueryData(k, data);
      }
      K.showErrorToast(t('common.operationFailed'), err);
    },
    onSettled: (_data, _err, { kind }) => {
      void qc.invalidateQueries({ queryKey: ['explore', kind] });
    },
  });

  return (
    <>
      <PageTitle title={t('explore.title')} />
      <div className="space-y-6">
        <div className="flex flex-col gap-4 border-b border-border pb-6 sm:flex-row sm:items-end sm:justify-between">
          <h1 className="type-vercel-heading text-box-trim text-foreground">
            {t('explore.title')}
          </h1>
          <div className="gap-bridge-row flex flex-wrap items-center gap-2">
            <K.SearchBox
              value={searchInput}
              onChange={(value) => setDraft({ base: urlQ, value })}
              placeholder={t('common.search')}
            />
            {tab === 'photos' && (
              <K.SelectField
                value={sortBy}
                onChange={(sort) => updateParams({ sort, page: 1 })}
                options={[
                  ['newest', t('explore.sortNewest')],
                  ['popular', t('explore.sortPopular')],
                ]}
                aria-label={t('explore.title')}
                className="w-32"
              />
            )}
          </div>
        </div>
        <K.TabBar
          value={tab}
          onChange={(nextTab) => updateParams({ tab: nextTab, page: 1 })}
          contentCls="space-y-4"
          items={[
            {
              value: 'photos',
              label: t('explore.photosTab'),
              icon: I.Image,
              body:
                tab === 'photos' ? (
                  <>
                    {(tagsQ.data ?? []).length > 0 && (
                      <div className="gap-bridge-items flex flex-wrap items-center gap-2">
                        <span className="flex items-center gap-1 text-xs font-medium text-muted-foreground">
                          <I.Tag className="h-4 w-4" />
                          {t('explore.popularTags')}:
                        </span>
                        {[
                          { name: '', label: t('explore.allTags') },
                          ...(tagsQ.data ?? []).map((tg) => ({
                            name: tg.name,
                            label: `#${tg.name} (${tg.usage_count})`,
                          })),
                        ].map((it) => (
                          <button
                            key={it.name || '_all'}
                            type="button"
                            onClick={() =>
                              updateParams({ tag: it.name === tag ? '' : it.name, page: 1 })
                            }
                            className={cn(
                              'hit-target text-box-trim inline-flex items-center rounded-full border px-3 py-1 text-xs font-medium tabular-nums transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98]',
                              tag === it.name
                                ? 'border-border-strong bg-control-active text-control-active-foreground'
                                : 'border-border bg-badge-surface text-secondary-foreground hover:border-border-strong hover:text-foreground',
                            )}
                          >
                            {it.label}
                          </button>
                        ))}
                      </div>
                    )}
                    <K.AsyncBlock
                      q={photosQ}
                      empty={!photoItems.length}
                      sk={[
                        12,
                        'aspect-square rounded-card',
                        'grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-6',
                      ]}
                      emptyTitle={t('explore.emptyPhotos')}
                    >
                      <PhotoCardGrid
                        photos={photoItems}
                        onOpen={setViewerIdx}
                        isPlaceholderData={photosQ.isPlaceholderData}
                        footer={(ep) => (
                          <div className="flex items-center justify-between gap-2 border-t border-border px-3 py-2">
                            {ep.username ? (
                              <Link
                                to={`/u/${ep.username}`}
                                onPointerEnter={() => prefetchRoute(`/u/${ep.username}`)}
                                onFocus={() => prefetchRoute(`/u/${ep.username}`)}
                                className="truncate text-xs font-medium text-secondary-foreground transition-colors hover:text-foreground"
                              >
                                @{ep.username}
                              </Link>
                            ) : (
                              <span className="truncate text-xs text-muted-foreground">
                                {ep.title || ep.original_name}
                              </span>
                            )}
                            <LikeReportBar
                              mode="compact"
                              liked={ep.liked}
                              likes={ep.likes_count}
                              onLike={() =>
                                likeMut.mutate({ kind: 'photos', id: ep.id, liked: ep.liked })
                              }
                              onReport={() =>
                                setReport({
                                  endpoint: `/api/v2/explore/photos/${ep.id}/report`,
                                  label: ep.title || ep.short_key,
                                })
                              }
                            />
                          </div>
                        )}
                      />
                      {photoTotalPages > 1 && (
                        <K.Pager
                          page={page}
                          total={photoMeta.total}
                          totalPages={photoTotalPages}
                          onPage={(n) => updateParams({ page: n })}
                        />
                      )}
                    </K.AsyncBlock>
                  </>
                ) : undefined,
            },
            {
              value: 'albums',
              label: t('explore.albumsTab'),
              icon: I.FolderOpen,
              body:
                tab === 'albums' ? (
                  <K.AsyncBlock
                    q={albumsQ}
                    empty={!albumItems.length}
                    sk={[
                      6,
                      'h-56 rounded-card',
                      'grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3',
                    ]}
                    emptyTitle={t('explore.emptyAlbums')}
                  >
                    <div
                      className={cn(
                        'grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3',
                        albumsQ.isPlaceholderData && 'opacity-60 transition-opacity',
                      )}
                    >
                      {albumItems.map((a) => {
                        const owner = a.owner?.username || a.username;
                        return (
                          <AlbumCard key={a.id} album={a}>
                            <div className="flex items-center justify-between pt-1">
                              {owner ? (
                                <Link
                                  to={`/u/${owner}`}
                                  onPointerEnter={() => prefetchRoute(`/u/${owner}`)}
                                  onFocus={() => prefetchRoute(`/u/${owner}`)}
                                  className="text-xs font-medium text-secondary-foreground transition-colors hover:text-foreground"
                                >
                                  @{owner}
                                </Link>
                              ) : (
                                <span />
                              )}
                              <LikeReportBar
                                mode="card"
                                liked={a.liked}
                                likes={a.likes_count}
                                onLike={() =>
                                  likeMut.mutate({ kind: 'albums', id: a.id, liked: a.liked })
                                }
                                onReport={() =>
                                  setReport({
                                    endpoint: `/api/v2/explore/albums/${a.id}/report`,
                                    label: a.name,
                                  })
                                }
                              />
                            </div>
                          </AlbumCard>
                        );
                      })}
                    </div>
                    {albumTotalPages > 1 && (
                      <K.Pager
                        page={page}
                        total={albumMeta.total}
                        totalPages={albumTotalPages}
                        onPage={(n) => updateParams({ page: n })}
                      />
                    )}
                  </K.AsyncBlock>
                ) : undefined,
            },
          ]}
        />
        <NavViewer photos={photoItems} index={viewerIdx} setIndex={setViewerIdx} readOnly />
        {report && (
          <ReportDialog
            {...K.bindOpen(report, setReport)}
            endpoint={report.endpoint}
            targetLabel={report.label}
          />
        )}
      </div>
    </>
  );
}
