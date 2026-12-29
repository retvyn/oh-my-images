import { useMutation, useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import type { usePagedList } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api, fetchList } from '@/lib/api';
import { decodeThumbHashToDataURL, getThumbHashAspectRatio } from '@/lib/thumbhash';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

type RN = React.ReactNode;

const GALLERY_SKELETON = [
  12,
  'aspect-square rounded-card',
  'grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-6',
] as const;

type ThumbHashState =
  | { status: 'loading'; forSrc: string; activeSrc: string }
  | { status: 'loaded'; forSrc: string; activeSrc: string }
  | { status: 'failed'; forSrc: string };

export function ThumbHashImage(p: {
  src: string;
  fallbackSrc?: string;
  alt: string;
  thumbhash?: string | null;
  aspectRatio?: number;
  width?: number;
  height?: number;
  className?: string;
  imgClassName?: string;
  loading?: 'lazy' | 'eager';
  fetchPriority?: 'high' | 'low' | 'auto';
}) {
  const ph = decodeThumbHashToDataURL(p.thumbhash);
  const [st, setSt] = React.useState<ThumbHashState>(() => ({
    status: 'loading',
    forSrc: p.src,
    activeSrc: p.src,
  }));
  if (st.forSrc !== p.src) {
    setSt({ status: 'loading', forSrc: p.src, activeSrc: p.src });
  }
  const activeSrc = st.status === 'failed' ? null : st.activeSrc;
  const imgRef = React.useCallback(
    (el: HTMLImageElement | null) => {
      if (activeSrc && el?.complete && el.naturalWidth > 0) {
        setSt((prev) => (prev.status === 'loading' ? { ...prev, status: 'loaded' } : prev));
      }
    },
    [activeSrc],
  );
  const onErr = () => {
    setSt((prev) =>
      prev.status !== 'failed' && p.fallbackSrc && prev.activeSrc !== p.fallbackSrc
        ? { status: 'loading', forSrc: prev.forSrc, activeSrc: p.fallbackSrc }
        : { status: 'failed', forSrc: prev.forSrc },
    );
  };
  const showBg = Boolean(ph && st.status !== 'loaded');
  const wrapStyle: React.CSSProperties | undefined =
    p.aspectRatio || showBg
      ? {
          ...(p.aspectRatio ? { aspectRatio: String(p.aspectRatio) } : undefined),
          ...(showBg
            ? {
                backgroundImage: `url("${ph}")`,
                backgroundSize: 'cover',
                backgroundPosition: 'center',
              }
            : undefined),
        }
      : undefined;
  return (
    <div className={cn('relative overflow-hidden bg-muted', p.className)} style={wrapStyle}>
      {st.status === 'failed' ? (
        <div
          role="img"
          aria-label={p.alt}
          className="relative flex h-full w-full items-center justify-center bg-muted/60 text-muted-foreground"
        >
          <I.ImageOff className="h-5 w-5" />
        </div>
      ) : (
        <img
          ref={imgRef}
          src={st.activeSrc}
          alt={p.alt}
          width={p.width}
          height={p.height}
          loading={p.loading ?? 'lazy'}
          fetchPriority={p.fetchPriority}
          decoding="async"
          onLoad={() =>
            setSt((prev) => (prev.status === 'loading' ? { ...prev, status: 'loaded' } : prev))
          }
          onError={onErr}
          className={cn(
            'relative h-full w-full object-cover transition-opacity duration-150',
            st.status === 'loaded' ? 'opacity-100' : 'opacity-0',
            p.imgClassName,
          )}
        />
      )}
    </div>
  );
}

type PhotoCardProps = {
  ph: T.PhotoItem;
  idx: number;
  masonry: boolean;
  sel: boolean;
  selectLabel?: string;
  onToggle?: (id: string) => void;
  onOpen?: (idx: number) => void;
  badge?: RN;
  footer?: RN;
  cardCls?: string;
};

const PhotoCard = React.memo(function PhotoCard({
  ph,
  idx,
  masonry,
  sel,
  selectLabel,
  onToggle,
  onOpen,
  badge,
  footer,
  cardCls,
}: PhotoCardProps) {
  const aspectRatio = masonry
    ? Math.max(
        0.5,
        Math.min(
          2.2,
          ph.width > 0 && ph.height > 0
            ? ph.width / ph.height
            : (getThumbHashAspectRatio(ph.thumbhash) ?? 1),
        ),
      )
    : 1;
  // In CSS multi-column masonry, items flow down column 1 first, so eager-loading idx 2..5
  // pulls offscreen column-1 images ahead of visible column-2+ items.
  const loading = masonry ? (idx < 2 ? 'eager' : 'lazy') : idx < 6 ? 'eager' : 'lazy';
  const fetchPriority = masonry ? (idx === 0 ? 'high' : undefined) : idx < 4 ? 'high' : undefined;
  const img = (
    <ThumbHashImage
      src={ph.thumbnail_url || ph.url}
      fallbackSrc={ph.url}
      alt={ph.title || ph.original_name}
      thumbhash={ph.thumbhash}
      aspectRatio={aspectRatio}
      width={ph.width > 0 ? ph.width : undefined}
      height={ph.height > 0 ? ph.height : undefined}
      loading={loading}
      fetchPriority={fetchPriority}
      className="w-full"
      imgClassName="transition-transform duration-200 ease-snappy group-hover:scale-[1.03]"
    />
  );
  return (
    <div
      data-photo-id={ph.id}
      className={cn(
        'stagger-item group relative overflow-hidden rounded-card bg-card key-card [content-visibility:auto] [contain-intrinsic-size:auto_240px]',
        masonry && 'mb-4 break-inside-avoid',
        sel && 'ring-2 ring-control-active',
        cardCls,
      )}
    >
      {onToggle && (
        <div
          className={cn(
            'absolute left-2 top-2 z-10 transition-opacity',
            sel
              ? 'opacity-100'
              : 'opacity-70 group-hover:opacity-100 group-focus-within:opacity-100',
          )}
        >
          <K.Checkbox
            checked={sel}
            onCheckedChange={() => onToggle(ph.id)}
            aria-label={selectLabel}
            className="bg-background/90"
          />
        </div>
      )}
      {badge}
      {onOpen || onToggle ? (
        <button
          type="button"
          onClick={() => (onOpen ? onOpen(idx) : onToggle?.(ph.id))}
          className="block w-full text-left"
        >
          {img}
        </button>
      ) : (
        img
      )}
      {footer}
    </div>
  );
});

export function PhotoCardGrid<TItem extends T.PhotoItem = T.PhotoItem>(p: {
  photos: readonly TItem[];
  layout?: 'grid' | 'masonry';
  gridCls?: string;
  selected?: ReadonlySet<string>;
  onToggle?: (id: string) => void;
  onOpen?: (idx: number) => void;
  badge?: (photo: TItem) => RN;
  footer?: (photo: TItem, idx: number) => RN;
  cardCls?: string;
  isPlaceholderData?: boolean;
}) {
  const { t } = useTranslation();
  const masonry = p.layout === 'masonry';
  const wrapCls = masonry
    ? 'columns-2 gap-4 sm:columns-3 lg:columns-4 xl:columns-5'
    : (p.gridCls ?? 'grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-6');
  return (
    <div className={cn(wrapCls, p.isPlaceholderData && 'opacity-60 transition-opacity')}>
      {p.photos.map((ph, idx) => (
        <PhotoCard
          key={ph.id}
          ph={ph}
          idx={idx}
          masonry={masonry}
          sel={Boolean(p.selected?.has(ph.id))}
          selectLabel={p.onToggle ? t('common.selectItem', { item: ph.original_name }) : undefined}
          onToggle={p.onToggle}
          onOpen={p.onOpen}
          badge={p.badge?.(ph)}
          footer={p.footer?.(ph, idx)}
          cardCls={p.cardCls}
        />
      ))}
    </div>
  );
}

export function PhotoGalleryView<TItem extends T.PhotoItem>(p: {
  list: ReturnType<typeof usePagedList<TItem>>;
  filters: ReadonlyArray<
    readonly [string, string, (v: string) => void, string, readonly K.OptInput[]]
  >;
  rightTools?: RN;
  selected: ReadonlySet<string>;
  onClearSel: () => void;
  onToggleSel: (id: string) => void;
  batchActions: RN;
  layout?: 'grid' | 'masonry';
  gridCls?: string;
  renderItems?: (items: readonly TItem[]) => RN;
  onOpen: (idx: number) => void;
  badge?: (ph: TItem) => RN;
  footer?: (ph: TItem, idx: number) => RN;
  emptyIcon?: K.IconLike;
  emptyTitle?: RN;
  emptyAction?: RN;
  alwaysShowPager?: boolean;
}) {
  const { t } = useTranslation();
  const { list } = p;
  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-2 lg:flex-row lg:items-center lg:justify-between">
        <div className="flex flex-1 flex-wrap items-center gap-2 gap-bridge-row">
          <K.SearchBox
            value={list.search}
            onChange={list.setSearch}
            placeholder={t('common.search')}
          />
          {p.filters.map(([k, val, onCh, cls, options]) => (
            <K.SelectField
              key={k}
              value={val}
              onChange={(v) => {
                onCh(v);
                list.setPage(1);
              }}
              options={options}
              className={cls}
            />
          ))}
        </div>
        <div className="flex flex-wrap items-center gap-2 gap-bridge-row">
          {p.rightTools}
          <K.RefreshBtn loading={list.query.isFetching} onClick={() => void list.query.refetch()} />
        </div>
      </div>
      <BatchBar count={p.selected.size} onClear={p.onClearSel}>
        {p.batchActions}
      </BatchBar>
      <K.AsyncBlock
        q={list.query}
        empty={!list.items.length}
        sk={GALLERY_SKELETON}
        emptyIcon={p.emptyIcon}
        emptyTitle={p.emptyTitle}
        emptyAction={p.emptyAction}
      >
        {p.renderItems ? (
          p.renderItems(list.items)
        ) : (
          <PhotoCardGrid
            photos={list.items}
            layout={p.layout}
            gridCls={p.gridCls}
            selected={p.selected}
            onToggle={p.onToggleSel}
            onOpen={p.onOpen}
            isPlaceholderData={list.query.isPlaceholderData}
            badge={p.badge}
            footer={p.footer}
          />
        )}
      </K.AsyncBlock>
      {(p.alwaysShowPager ? list.meta.total > 0 : list.totalPages > 1) && <K.Pager list={list} />}
    </div>
  );
}

export function AlbumCard(p: {
  album: T.AlbumItem;
  coverCls?: string;
  badges?: RN;
  plainCount?: boolean;
  children?: RN;
}) {
  const { t } = useTranslation();
  const a = p.album;
  const cnt = t('albums.photoCount', { count: a.photo_count });
  return (
    <K.Card className="overflow-hidden">
      <Link to={`/albums/${a.id}`} className="block">
        <div className={cn('relative w-full bg-muted', p.coverCls ?? 'h-44')}>
          {a.cover_url ? (
            <ThumbHashImage
              src={a.cover_url}
              alt={a.name}
              thumbhash={a.cover_thumbhash}
              className="h-full w-full"
            />
          ) : (
            <div className="flex h-full w-full items-center justify-center text-muted-foreground/50">
              <I.FolderOpen className="h-8 w-8" />
            </div>
          )}
          {p.badges && (
            <div className="absolute right-2 top-2 flex items-center gap-2">{p.badges}</div>
          )}
        </div>
      </Link>
      <div className="space-y-2 p-4">
        <div className="flex items-center justify-between gap-2">
          <Link
            to={`/albums/${a.id}`}
            className="truncate text-sm font-medium hover:text-secondary-foreground"
          >
            {a.name}
          </Link>
          {p.plainCount ? (
            <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{cnt}</span>
          ) : (
            <K.Badge variant="secondary" className="shrink-0 tabular-nums">
              {cnt}
            </K.Badge>
          )}
        </div>
        {a.intro && <p className="line-clamp-2 text-xs text-secondary-foreground">{a.intro}</p>}
        {p.children}
      </div>
    </K.Card>
  );
}

export function useRehandle(
  endpoint: '/api/v1/user/photos/rehandle' | '/api/v1/admin/photos/rehandle',
  onFinished?: () => void,
) {
  const { t } = useTranslation();
  const isAdmin = endpoint === '/api/v1/admin/photos/rehandle';
  const [activeJob, setActiveJob] = React.useState<T.RehandleStatusResponse | null>(null);
  const [pick, setPick] = React.useState<{ ids: string[]; done?: () => void } | null>(null);
  const [pickedDriverId, setPickedDriverId] = React.useState<string | null>(null);
  const notifyFinished = React.useEffectEvent(() => onFinished?.());
  const reportedJobRef = React.useRef<string | null>(null);

  const driversQ = useQuery({
    queryKey: [isAdmin ? 'admin' : 'user', 'handle-drivers', 'rehandle'],
    enabled: Boolean(pick),
    staleTime: 30_000,
    queryFn: async ({ signal }): Promise<T.HandleDriverPublic[]> =>
      isAdmin
        ? (
            await fetchList<T.AdminDriver>(
              '/api/v1/admin/drivers',
              { category: 'handle', per_page: 100 },
              signal,
            )
          )
            .filter((d) => d.is_enabled)
            .map(({ id, name, provider, is_default }) => ({ id, name, provider, is_default }))
        : api.get<T.HandleDriverPublic[]>('/api/v1/user/handle-drivers', undefined, { signal }),
  });
  const drivers = driversQ.data ?? [];
  const driverId =
    pickedDriverId &&
    (pickedDriverId === '__default__' || drivers.some((d) => d.id === pickedDriverId))
      ? pickedDriverId
      : (drivers[0]?.id ?? '__default__');

  const jobId = activeJob?.job_id ?? null;
  const initialRunning = Boolean(
    activeJob && activeJob.status !== 'completed' && activeJob.status !== 'failed',
  );
  const statusQ = useQuery<T.RehandleStatusResponse>({
    queryKey: ['rehandle-status', endpoint, jobId],
    enabled: Boolean(jobId && initialRunning),
    retry: false,
    refetchInterval: (q) => {
      const st = q.state.data?.status;
      return st === 'completed' || st === 'failed' ? false : 1500;
    },
    queryFn: ({ signal }) =>
      api.get<T.RehandleStatusResponse>(`${endpoint}-status`, { job_id: jobId }, { signal }),
  });

  const job =
    statusQ.data && activeJob && statusQ.data.job_id === activeJob.job_id
      ? statusQ.data
      : activeJob;
  const isRunning = Boolean(job && job.status !== 'completed' && job.status !== 'failed');

  React.useEffect(() => {
    if (!job || (job.status !== 'completed' && job.status !== 'failed')) return;
    if (reportedJobRef.current === job.job_id) return;
    reportedJobRef.current = job.job_id;
    K.toast({
      variant: job.status === 'completed' ? 'success' : 'destructive',
      title:
        job.status === 'completed'
          ? t('rehandle.completed', { succeeded: job.succeeded, failed: job.failed })
          : t('rehandle.failed'),
      description: job.errors?.[0],
    });
    notifyFinished();
  }, [job, t]);

  const startMut = useMutation({
    mutationFn: ({
      submitted,
      dId,
    }: {
      submitted: { ids: string[]; done?: () => void };
      dId?: string;
    }) =>
      api.post<T.RehandleStartResponse>(endpoint, {
        photo_ids: submitted.ids,
        driver_id: dId || undefined,
      }),
    onSuccess: (res, { submitted }) => {
      const [tot, done] = [res.total ?? submitted.ids.length, res.status === 'completed'];
      reportedJobRef.current = done ? res.job_id : null;
      setActiveJob({
        job_id: res.job_id,
        status: res.status || 'running',
        total: tot,
        processed: done ? tot : 0,
        succeeded: done ? tot : 0,
        failed: 0,
      });
      K.toast({
        variant: 'success',
        title: t('rehandle.triggered'),
        description: t('rehandle.photoCount', { count: tot }),
      });
      submitted.done?.();
      setPick((cur) => (cur === submitted ? null : cur));
      if (done) onFinished?.();
    },
    onError: (err) => {
      K.showErrorToast(t('rehandle.failed'), err);
    },
  });

  const bar = job && (
    <div className="space-y-2 rounded-md border border-border bg-card p-4">
      <div className="flex items-center justify-between gap-2 text-xs">
        <div className="flex items-center gap-2 font-medium tabular-nums">
          <K.MorphIcon
            states={{
              running: (
                <I.Loader2 className="h-4 w-4 shrink-0 animate-spin text-muted-foreground" />
              ),
              completed: <I.CheckCircle2 className="h-4 w-4 shrink-0 text-success" />,
              failed: <I.AlertCircle className="h-4 w-4 shrink-0 text-destructive" />,
            }}
            active={isRunning ? 'running' : job.status === 'failed' ? 'failed' : 'completed'}
          />
          <span>
            {t(
              isRunning
                ? 'rehandle.running'
                : job.status === 'failed'
                  ? 'rehandle.failed'
                  : 'rehandle.completed',
              {
                processed: job.processed,
                total: job.total,
                succeeded: job.succeeded,
                failed: job.failed,
              },
            )}
          </span>
        </div>
        <K.Button
          variant="ghost"
          size="icon-sm"
          icon={I.X}
          label={t('common.close')}
          onClick={() => setActiveJob(null)}
        />
      </div>
      <K.Progress value={job.total > 0 ? Math.round((job.processed / job.total) * 100) : 0} />
    </div>
  );
  const opts: K.OptInput[] = [
    ...(isAdmin ? [['__default__', t('rehandle.driverDefault')] as const] : []),
    ...drivers.map((d): [string, string] => [
      d.id,
      d.is_default ? `${d.name} (${t('common.default')})` : d.name,
    ]),
  ];
  const onSubmit = () => {
    if (!pick || startMut.isPending) return;
    startMut.mutate({
      submitted: pick,
      dId: driverId === '__default__' ? '' : driverId,
    });
  };
  const dialog = (
    <K.Modal
      {...K.bindOpen(pick, setPick)}
      className="max-w-md"
      icon={I.Sliders}
      title={t('rehandle.selectDriverTitle')}
      busy={startMut.isPending}
      disabled={!pick?.ids.length || driversQ.isLoading}
      submitLabel={t('rehandle.startBtn')}
      onSubmit={onSubmit}
    >
      <K.Field htmlFor="rehandle-driver-select" label={t('rehandle.driverLabel')}>
        {driversQ.isLoading ? (
          <K.Skeleton className="h-9 w-full" />
        ) : drivers.length > 0 ? (
          <K.SelectField
            id="rehandle-driver-select"
            value={driverId}
            onChange={setPickedDriverId}
            options={opts}
          />
        ) : (
          <K.AlertBox variant="info" icon={I.Info} title={t('rehandle.driverDefault')} />
        )}
      </K.Field>
    </K.Modal>
  );

  return {
    open: (ids: string[], done?: () => void) => ids.length > 0 && setPick({ ids, done }),
    job,
    triggering: startMut.isPending,
    isRunning,
    bar,
    dialog,
  };
}

export function BatchBar(p: {
  count: number;
  onClear?: () => void;
  className?: string;
  children: RN;
}) {
  const { t } = useTranslation();
  if (p.count <= 0) return null;
  return (
    <div
      className={cn(
        'flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-subtle px-4 py-2',
        p.className,
      )}
    >
      <div className="flex items-center gap-2 text-xs font-medium">
        <span className="tabular-nums text-foreground">
          {t('common.selectedCount', { count: p.count })}
        </span>
        {p.onClear && (
          <K.Button
            variant="ghost"
            size="sm"
            onClick={p.onClear}
            className="h-7 px-2 text-xs text-muted-foreground"
          >
            {t('common.clearSelection')}
          </K.Button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2 gap-bridge-row">{p.children}</div>
    </div>
  );
}

export const StatBar = ({
  left,
  right,
  pct,
  className = 'w-36',
}: {
  left: RN;
  right?: RN;
  pct?: number | null;
  className?: string;
}) => (
  <div className={cn('space-y-1', className)}>
    <div className="flex justify-between text-xs tabular-nums">
      <span>{left}</span>
      {right}
    </div>
    {pct != null && <K.Progress value={Math.min(100, Math.max(0, pct))} />}
  </div>
);
