import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { useRehandle } from '@/components/media';
import { deleteOptimisticPhotos, useApiQuery } from '@/components/shell/queries';
import { toOpts, VIS_MAP } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api, fetchList } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import { decodeThumbHashToDataURL } from '@/lib/thumbhash';
import type * as T from '@/lib/types';
import { buildPhotoCopySnippets, cn, resolveAbsoluteUrl } from '@/lib/utils';

const AI_STAT = {
  pending: ['secondary', 'statusPending'],
  running: ['info', 'statusRunning'],
  completed: ['success', 'statusCompleted'],
  failed: ['destructive', 'statusFailed'],
} as const;
const AI_STAT_ICONS = {
  pending: <I.Clock className="h-3 w-3 shrink-0" />,
  running: <I.Loader2 className="h-3 w-3 shrink-0 animate-spin" />,
  completed: <I.CheckCircle2 className="h-3 w-3 shrink-0" />,
  failed: <I.AlertCircle className="h-3 w-3 shrink-0" />,
} as const;
const AI_TYPE = { tags: 'typeTags', description: 'typeDesc', enhance: 'typeEnhance' } as const;
const AI_BTNS = [
  ['tags', 'autoTag', I.Tag, 'outline'],
  ['description', 'genDesc', I.FileText, 'outline'],
  ['enhance', 'enhance', I.Wand2, 'secondary'],
] as const;
const SNIPPETS = [
  ['url', 'Direct URL'],
  ['markdown', 'Markdown'],
  ['html', 'HTML'],
  ['bbcode', 'BBCode'],
] as const;
const isLive = (s: T.AiTaskItem['status']) => s === 'pending' || s === 'running';
const PREFETCHED = new Set<string>();

const SecHead = (p: { icon?: K.IconLike; title: React.ReactNode; right?: React.ReactNode }) => (
  <div className="flex items-center justify-between gap-2">
    <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
      {K.renderIcon(p.icon)}
      <span>{p.title}</span>
    </div>
    {p.right}
  </div>
);

function AiStudioSection(p: {
  photoId: string;
  aiDescription?: string;
  onTaskCompleted: () => void;
}) {
  const { t: at } = useTranslation('translation', { keyPrefix: 'ai' });
  const qc = useQueryClient();
  const [pickedDriverId, setPickedDriverId] = React.useState('');
  const [busy, setBusy] = React.useState<'tags' | 'description' | 'enhance' | null>(null);
  const [open, setOpen] = React.useState(false);
  const [prompt, setPrompt] = React.useState('');

  const driversQ = useQuery({
    queryKey: ['user', 'ai', 'drivers'],
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      fetchList<T.AiDriverPublic>('/api/v2/user/ai/drivers', undefined, signal),
  });
  const drivers = driversQ.data ?? [];
  const driverId =
    pickedDriverId && drivers.some((d) => d.id === pickedDriverId)
      ? pickedDriverId
      : (drivers[0]?.id ?? '');

  const tasks =
    useQuery({
      queryKey: ['user', 'ai', 'tasks', p.photoId],
      retry: false,
      queryFn: ({ signal }) =>
        fetchList<T.AiTaskItem>('/api/v2/user/ai/tasks', { photo_id: p.photoId }, signal),
      refetchInterval: (q) => ((q.state.data ?? []).some((i) => isLive(i.status)) ? 2000 : false),
    }).data ?? [];

  const activeRef = React.useRef<Set<string>>(new Set());
  React.useEffect(() => {
    const prev = activeRef.current;
    const next = new Set<string>();
    let done = false;
    for (const tk of tasks) {
      if (isLive(tk.status)) next.add(tk.id);
      else if (prev.has(tk.id)) {
        if (tk.status === 'completed') done = true;
        else if (tk.status === 'failed')
          K.toast({
            variant: 'destructive',
            title: at('taskFailed'),
            description: tk.error_msg || undefined,
          });
      }
    }
    activeRef.current = next;
    if (done) {
      K.toast({ variant: 'success', title: at('taskCompleted') });
      p.onTaskCompleted();
    }
  }, [tasks, p.onTaskCompleted, at]);

  if (!driversQ.isLoading && !drivers.length && !p.aiDescription && !tasks.length) return null;

  const trigger = async (action: 'tags' | 'description' | 'enhance', pr?: string) => {
    setBusy(action);
    try {
      const { task: created } = await api.post<{ task?: T.AiTaskItem }>(
        `/api/v2/user/ai/${action}`,
        { photo_id: p.photoId, driver_id: driverId || undefined, prompt: pr?.trim() || undefined },
      );
      if (created && isLive(created.status)) activeRef.current.add(created.id);
      K.toast({ variant: 'success', title: at('taskQueued') });
      void qc.invalidateQueries({ queryKey: ['user', 'ai', 'tasks', p.photoId] });
      if (created?.status === 'completed') p.onTaskCompleted();
      if (action === 'enhance') {
        setOpen(false);
        setPrompt('');
      }
    } catch (err) {
      K.showErrorToast(at('taskFailed'), err);
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
      <div className="space-y-3">
        <SecHead icon={<I.Sparkles className="h-4 w-4 text-lavender" />} title={at('title')} />
        {drivers.length > 0 && (
          <div className="space-y-2">
            {drivers.length > 1 && (
              <K.SelectField
                value={driverId}
                onChange={setPickedDriverId}
                options={toOpts(drivers, (d) => d.name)}
                placeholder={at('driverLabel')}
                aria-label={at('driverLabel')}
                className="h-8 text-xs"
              />
            )}
            <div className="grid grid-cols-3 gap-2 gap-bridge-row">
              {AI_BTNS.map(([act, key, Icon, variant]) => (
                <K.Button
                  key={act}
                  size="sm"
                  variant={variant}
                  icon={<Icon className="h-3 w-3" />}
                  loading={busy === act}
                  disabled={busy !== null}
                  onClick={() => (act === 'enhance' ? setOpen(true) : void trigger(act))}
                  className="h-8 px-2 text-xs"
                >
                  {at(key)}
                </K.Button>
              ))}
            </div>
          </div>
        )}
        {p.aiDescription && (
          <div className="rounded-md border border-border bg-subtle p-3 text-xs">
            <p className="mb-1 font-medium text-muted-foreground">{at('descriptionTitle')}</p>
            <p className="leading-relaxed">{p.aiDescription}</p>
          </div>
        )}
        {tasks.length > 0 && (
          <div className="space-y-2">
            <p className="text-xs font-medium text-muted-foreground">{at('tasksTitle')}</p>
            <div className="divide-y divide-border border-t border-border text-xs">
              {tasks.slice(0, 5).map((tk) => {
                const url = tk.result?.url ? resolveAbsoluteUrl(tk.result.url) : null;
                const [v, lk] = AI_STAT[tk.status];
                return (
                  <div key={tk.id} className="space-y-2 py-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-medium">{at(AI_TYPE[tk.task_type])}</span>
                      <K.Badge
                        variant={v}
                        className="gap-1"
                        icon={<K.MorphIcon states={AI_STAT_ICONS} active={tk.status} />}
                      >
                        {at(lk)}
                      </K.Badge>
                    </div>
                    {tk.error_msg && <p className="text-destructive">{tk.error_msg}</p>}
                    {tk.status === 'completed' && url && (
                      <a
                        href={url}
                        target="_blank"
                        rel="noreferrer"
                        className="flex items-center gap-2 rounded-md border border-border bg-muted/40 p-2 font-medium hover:bg-accent"
                      >
                        <img
                          src={url}
                          alt={at('viewEnhanced')}
                          width={32}
                          height={32}
                          loading="lazy"
                          decoding="async"
                          className="h-8 w-8 rounded-xs object-cover"
                        />
                        <span className="flex-1 truncate">{at('viewEnhanced')}</span>
                        <I.ExternalLink className="h-3 w-3 shrink-0 text-muted-foreground" />
                      </a>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </div>
      <K.Modal
        open={open}
        onOpenChange={setOpen}
        className="max-w-md"
        icon={I.Wand2}
        title={at('enhanceTitle')}
        busy={busy === 'enhance'}
        submitLabel={at('enhanceSubmit')}
        onSubmit={() => void trigger('enhance', prompt)}
      >
        <K.TextField
          multiline
          id="ai-enhance-prompt"
          label={at('enhancePrompt')}
          rows={3}
          value={prompt}
          onValue={setPrompt}
        />
      </K.Modal>
    </>
  );
}

type DirtyPhotoFields = Partial<{
  title: string;
  description: string;
  visibility: 'public' | 'private';
}>;

export function PhotoViewer(p: {
  photo: T.PhotoItem | null;
  open: boolean;
  onOpenChange: (o: boolean) => void;
  onPrev?: () => void;
  onNext?: () => void;
  hasPrev?: boolean;
  hasNext?: boolean;
  readOnly?: boolean;
  rehandleEndpoint?: '/api/v2/user/photos/rehandle' | '/api/v2/admin/photos/rehandle';
  onUpdated?: (ph: T.PhotoItem) => void;
  onDeleted?: (id: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const vt = (k: string) => t(`viewer.${k}`);
  const qc = useQueryClient();
  const readOnly = Boolean(p.readOnly);
  const rehandleEp = p.rehandleEndpoint ?? '/api/v2/user/photos/rehandle';
  const isAdminRehandle = rehandleEp === '/api/v2/admin/photos/rehandle';
  const photoId = p.photo?.id ?? '';

  const [imgSt, setImgSt] = React.useState({
    forId: photoId,
    orig: false,
    fb: false,
    loaded: false,
    err: false,
    tick: 0,
  });
  if (imgSt.forId !== photoId) {
    setImgSt({ forId: photoId, orig: false, fb: false, loaded: false, err: false, tick: 0 });
  }
  const mainImgRef = React.useCallback((el: HTMLImageElement | null) => {
    if (el?.complete && el.naturalWidth > 0) {
      setImgSt((s) => (s.loaded ? s : { ...s, loaded: true }));
    }
  }, []);
  const [dirty, setDirty] = React.useState<{ forId: string; fields: DirtyPhotoFields }>({
    forId: '',
    fields: {},
  });
  const [newTag, setNewTag] = React.useState('');

  const invList = React.useCallback(
    (id?: string) => {
      if (id) void qc.invalidateQueries({ queryKey: ['user', 'photo-detail', id] });
      void qc.invalidateQueries({
        queryKey: isAdminRehandle ? ['admin', 'photos'] : ['user', 'photos'],
      });
    },
    [qc, isAdminRehandle],
  );
  const rh = useRehandle(rehandleEp, () => invList(photoId || undefined));
  const detailQ = useApiQuery<T.PhotoItem>(
    ['user', 'photo-detail', photoId],
    `/api/v2/user/photos/${photoId}`,
    { enabled: p.open && Boolean(photoId) && !readOnly },
  );
  const cur = detailQ.data ?? p.photo;
  const curId = cur?.id ?? '';

  const handleAiDone = React.useCallback(() => {
    if (curId) invList(curId);
  }, [invList, curId]);

  const saveMut = useMutation({
    mutationFn: ({
      id,
      body,
    }: {
      id: string;
      body: { title: string; description: string; visibility: 'public' | 'private' };
    }) => api.put<T.PhotoItem>(`/api/v2/user/photos/${id}`, body),
    onMutate: async ({ id, body }) => {
      const detailKey = ['user', 'photo-detail', id] as const;
      await Promise.all([
        qc.cancelQueries({ queryKey: detailKey }),
        qc.cancelQueries({ queryKey: ['user', 'photos'] }),
      ]);
      const prevDetail = qc.getQueryData<T.PhotoItem>(detailKey);
      const prevPages = qc.getQueriesData<{ items: T.PhotoItem[]; meta: unknown }>({
        queryKey: ['user', 'photos'],
      });
      qc.setQueryData<T.PhotoItem>(detailKey, (old) => (old ? { ...old, ...body } : old));
      qc.setQueriesData<{ items: T.PhotoItem[]; meta: unknown }>(
        { queryKey: ['user', 'photos'] },
        (old) =>
          old
            ? { ...old, items: old.items.map((it) => (it.id === id ? { ...it, ...body } : it)) }
            : old,
      );
      return { detailKey, prevDetail, prevPages };
    },
    onError: (err, _vars, ctx) => {
      if (ctx) {
        qc.setQueryData(ctx.detailKey, ctx.prevDetail);
        for (const [k, data] of ctx.prevPages) qc.setQueryData(k, data);
      }
      K.showErrorToast(t('common.operationFailed'), err);
    },
    onSuccess: (upd, { id, body }) => {
      setDirty({ forId: id, fields: {} });
      K.toast({ variant: 'success', title: t('common.savedSuccess') });
      if (cur) p.onUpdated?.(upd ?? { ...cur, ...body });
    },
    onSettled: (_data, _err, { id }) => {
      void qc.invalidateQueries({ queryKey: ['user', 'photo-detail', id] });
      void qc.invalidateQueries({ queryKey: ['user', 'photos'] });
    },
  });

  const tagMut = useMutation({
    mutationFn: ({ id, tag, mode }: { id: string; tag: string; mode: 'add' | 'remove' }) =>
      mode === 'add'
        ? api.post(`/api/v2/user/photos/${id}/tags`, { tags: [tag], name: tag })
        : api.delete(`/api/v2/user/photos/${id}/tags`, { tags: [tag], name: tag }),
    onMutate: async ({ id, tag, mode }) => {
      const detailKey = ['user', 'photo-detail', id] as const;
      await qc.cancelQueries({ queryKey: detailKey });
      const prevDetail = qc.getQueryData<T.PhotoItem>(detailKey);
      qc.setQueryData<T.PhotoItem>(detailKey, (old) => {
        if (!old) return old;
        const list = old.tags ?? [];
        const next =
          mode === 'add'
            ? list.includes(tag)
              ? list
              : [...list, tag]
            : list.filter((x) => x !== tag);
        return { ...old, tags: next };
      });
      if (mode === 'add') setNewTag('');
      return { detailKey, prevDetail };
    },
    onError: (err, _vars, ctx) => {
      if (ctx) qc.setQueryData(ctx.detailKey, ctx.prevDetail);
      K.showErrorToast(t('common.operationFailed'), err);
    },
    onSettled: (_data, _err, { id }) => {
      void qc.invalidateQueries({ queryKey: ['user', 'photo-detail', id] });
    },
  });

  const deleteMut = useMutation({
    mutationFn: (id: string) =>
      deleteOptimisticPhotos(qc, [id], () => api.delete(`/api/v2/user/photos/${id}`)),
    onError: (err) => K.showErrorToast(t('common.operationFailed'), err),
    onSuccess: (_data, id) => {
      K.toast({ variant: 'success', title: t('common.deletedSuccess') });
      p.onDeleted?.(id);
    },
  });

  React.useEffect(() => {
    if (!p.open) return;
    const onKey = (e: KeyboardEvent) => {
      const tag = e.target instanceof HTMLElement ? e.target.tagName : undefined;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
      const fn =
        e.key === 'ArrowLeft' && p.hasPrev
          ? p.onPrev
          : e.key === 'ArrowRight' && p.hasNext
            ? p.onNext
            : null;
      if (fn) {
        e.preventDefault();
        React.startTransition(fn);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [p.open, p.hasPrev, p.hasNext, p.onPrev, p.onNext]);

  if (!cur) return null;

  const busy = saveMut.isPending || tagMut.isPending || deleteMut.isPending;
  const activeDirty = dirty.forId === cur.id ? dirty.fields : {};
  const editValues = {
    title: activeDirty.title ?? cur.title ?? '',
    description: activeDirty.description ?? cur.description ?? '',
    visibility: activeDirty.visibility ?? cur.visibility,
  };
  const onEditChange = (k: string, v: unknown) => {
    setDirty((prev) => ({
      forId: cur.id,
      fields: { ...(prev.forId === cur.id ? prev.fields : {}), [k]: v },
    }));
  };
  const editFields: FormFieldSpec[] = [
    { name: 'title', label: vt('titleLabel'), type: 'text', id: 'viewer-title' },
    { name: 'description', label: vt('descLabel'), type: 'textarea', id: 'viewer-desc', rows: 2 },
    { name: 'visibility', label: vt('visibilityLabel'), type: 'select', map: VIS_MAP },
  ];

  const ph = decodeThumbHashToDataURL(cur.thumbhash);
  const sn = buildPhotoCopySnippets(cur);
  const tags = cur.tags ?? [];
  const exif = Object.entries(cur.raw_exif ?? {}).filter(([, v]) => v != null && v !== '');
  const em = new Map(exif.map(([k, v]) => [k.toLowerCase(), String(v)]));
  const exifScent = [
    em.get('model') || em.get('make'),
    em.get('fnumber') && `f/${em.get('fnumber')}`,
    (em.get('iso') || em.get('isospeedratings')) &&
      `ISO ${em.get('iso') || em.get('isospeedratings')}`,
  ]
    .filter(Boolean)
    .join(' · ');
  const activeImgSrc = imgSt.orig || imgSt.fb ? cur.url : cur.thumbnail_url || cur.url;
  const addTag = () => {
    const trimmed = newTag.trim();
    if (trimmed) tagMut.mutate({ id: cur.id, tag: trimmed, mode: 'add' });
  };

  return (
    <>
      <K.Modal
        open={p.open}
        onOpenChange={p.onOpenChange}
        hideClose
        srHeader
        title={cur.title || cur.original_name}
        className="h-[92vh] w-[96vw] max-w-6xl"
        bodyClassName="flex h-full flex-col gap-0 overflow-hidden p-0 lg:flex-row"
      >
        <div className="dark relative flex min-h-72 flex-1 flex-col bg-background text-foreground">
          <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-3">
            <div className="min-w-0">
              <p className="truncate text-xs font-medium">{cur.title || cur.original_name}</p>
              <p className="text-xs text-muted-foreground tabular-nums">
                {cur.width > 0 ? `${cur.width}×${cur.height} · ` : ''}
                {formatBytes(cur.size_bytes)} · {cur.mime_type}
              </p>
            </div>
            <div className="flex items-center gap-2 gap-bridge-row">
              {cur.thumbnail_url && (
                <K.Button
                  size="sm"
                  variant={imgSt.orig ? 'secondary' : 'ghost'}
                  icon={<K.MorphIcon swapped={imgSt.orig} a={I.Eye} b={I.Image} />}
                  onClick={() =>
                    React.startTransition(() =>
                      setImgSt((s) => ({
                        ...s,
                        orig: !s.orig,
                        fb: false,
                        loaded: false,
                        err: false,
                      })),
                    )
                  }
                  className="h-7 px-2 text-xs text-foreground hover:bg-muted"
                >
                  {vt(imgSt.orig ? 'preview' : 'original')}
                </K.Button>
              )}
              <a
                href={cur.url}
                download={cur.original_name}
                target="_blank"
                rel="noopener noreferrer"
                className={K.btnClass(
                  'ghost',
                  'sm',
                  'h-7 px-2 text-xs text-foreground hover:bg-muted',
                )}
              >
                <I.Download className="h-4 w-4 shrink-0" />
                <span className="hidden sm:inline">{vt('download')}</span>
              </a>
              <K.Button
                variant="ghost"
                size="icon-sm"
                icon={I.X}
                label={t('common.close')}
                onClick={() => p.onOpenChange(false)}
                className="text-foreground hover:bg-muted lg:hidden"
              />
            </div>
          </div>
          <div className="relative flex flex-1 items-center justify-center overflow-hidden p-4">
            <div
              data-active={imgSt.orig ? 'true' : undefined}
              className={cn(
                'relative flex h-full w-full items-center justify-center rounded-md border bg-card/40 p-3 transition-colors',
                imgSt.orig ? 'border-border-strong' : 'border-border',
              )}
            >
              {ph && !imgSt.loaded && (
                <img
                  src={ph}
                  alt=""
                  aria-hidden="true"
                  decoding="async"
                  className="pointer-events-none absolute inset-3 m-auto h-[calc(100%-1.5rem)] w-[calc(100%-1.5rem)] rounded-xs object-contain opacity-35 blur-md"
                />
              )}
              {imgSt.err ? (
                <div className="animate-omi-fade-in relative flex flex-col items-center gap-3 rounded-md border border-border bg-card/90 px-6 py-5 text-center">
                  <I.ImageOff className="h-6 w-6 text-muted-foreground" />
                  <p className="text-xs font-medium">{t('common.imageLoadFailed')}</p>
                  <K.Button
                    size="sm"
                    variant="secondary"
                    icon={I.RefreshCw}
                    onClick={() =>
                      setImgSt((s) => ({
                        ...s,
                        err: false,
                        fb: false,
                        loaded: false,
                        tick: s.tick + 1,
                      }))
                    }
                  >
                    {t('common.retry')}
                  </K.Button>
                </div>
              ) : (
                <React.ViewTransition key={`${activeImgSrc}-${imgSt.tick}`}>
                  <img
                    ref={mainImgRef}
                    src={activeImgSrc}
                    alt={cur.title || cur.original_name}
                    width={cur.width > 0 ? cur.width : undefined}
                    height={cur.height > 0 ? cur.height : undefined}
                    decoding="async"
                    fetchPriority="high"
                    onLoad={() => setImgSt((s) => (s.loaded ? s : { ...s, loaded: true }))}
                    onError={() =>
                      setImgSt((s) =>
                        !s.orig && !s.fb && cur.thumbnail_url && cur.url !== cur.thumbnail_url
                          ? { ...s, fb: true, loaded: false }
                          : { ...s, err: true },
                      )
                    }
                    className={cn(
                      'relative max-h-full max-w-full rounded-xs object-contain transition-opacity duration-150',
                      imgSt.loaded ? 'opacity-100' : 'opacity-0',
                    )}
                  />
                </React.ViewTransition>
              )}
            </div>
            {p.hasPrev && p.onPrev && (
              <K.Button
                size="icon"
                variant="secondary"
                icon={I.ChevronLeft}
                label={vt('prevPhoto')}
                onClick={() => p.onPrev && React.startTransition(p.onPrev)}
                className="absolute left-6 top-1/2 -translate-y-1/2 rounded-md border border-border bg-card/90 text-foreground hover:bg-muted"
              />
            )}
            {p.hasNext && p.onNext && (
              <K.Button
                size="icon"
                variant="secondary"
                icon={I.ChevronRight}
                label={vt('nextPhoto')}
                onClick={() => p.onNext && React.startTransition(p.onNext)}
                className="absolute right-6 top-1/2 -translate-y-1/2 rounded-md border border-border bg-card/90 text-foreground hover:bg-muted"
              />
            )}
          </div>
        </div>

        <div className="flex w-full shrink-0 flex-col border-t border-border bg-card lg:w-96 lg:border-l lg:border-t-0">
          <div className="flex items-center justify-between border-b border-border px-4 py-3">
            <span className="text-sm font-semibold">{vt('details')}</span>
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={I.X}
              label={t('common.close')}
              onClick={() => p.onOpenChange(false)}
            />
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
            <div className="space-y-stack-sm p-card-sm">
              <div className="space-y-2">
                <K.Label className="text-xs font-medium text-muted-foreground">
                  {vt('copyLinks')}
                </K.Label>
                <div className="grid grid-cols-2 gap-2 gap-bridge-row">
                  {SNIPPETS.map(([k, lbl]) => (
                    <K.CopyButton
                      key={k}
                      variant="outline"
                      size="sm"
                      value={sn[k]}
                      description={lbl}
                      title={sn[k]}
                      icon={<I.Copy className="h-4 w-4 text-muted-foreground" />}
                      className="justify-start text-xs data-[copied=true]:border-success data-[copied=true]:text-success"
                    >
                      {lbl}
                    </K.CopyButton>
                  ))}
                </div>
                {(!readOnly || isAdminRehandle) && (
                  <K.Button
                    variant="outline"
                    size="sm"
                    icon={I.RefreshCw}
                    loading={rh.triggering || rh.isRunning}
                    onClick={() => rh.open([cur.id])}
                    className="w-full text-xs"
                  >
                    {rh.isRunning && rh.job
                      ? t('rehandle.running', {
                          processed: rh.job.processed,
                          total: rh.job.total,
                        })
                      : t('rehandle.trigger')}
                  </K.Button>
                )}
              </div>
              <hr className="border-border" />
              <dl className="grid grid-cols-2 gap-x-3 gap-y-2 text-xs">
                {(
                  [
                    [vt('shortKey'), cur.short_key, true],
                    [vt('dimensions'), `${cur.width} × ${cur.height}`, true],
                    [vt('fileSize'), formatBytes(cur.size_bytes), false],
                    [vt('mimeType'), cur.mime_type, true],
                    [t('common.createdAt'), formatDateTime(cur.created_at, i18n.language), false],
                  ] as const
                ).map(([k, v, isMono], i) => (
                  <div key={k} className={i === 4 ? 'col-span-2' : undefined}>
                    <dt className="text-muted-foreground">{k}</dt>
                    <dd className={cn('font-medium tabular-nums', isMono && 'font-mono')}>{v}</dd>
                  </div>
                ))}
              </dl>
              {!readOnly && (
                <>
                  <hr className="border-border" />
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      saveMut.mutate({
                        id: cur.id,
                        body: {
                          title: editValues.title.trim(),
                          description: editValues.description.trim(),
                          visibility: editValues.visibility,
                        },
                      });
                    }}
                    className="space-y-stack"
                  >
                    <FormGrid
                      cols={1}
                      values={editValues}
                      onChange={onEditChange}
                      fields={editFields}
                    />
                    <K.Button
                      type="submit"
                      size="sm"
                      icon={I.Save}
                      loading={saveMut.isPending}
                      disabled={busy}
                      className="w-full"
                    >
                      {t('common.save')}
                    </K.Button>
                  </form>
                </>
              )}
              <hr className="border-border" />
              <div className="space-y-2">
                <SecHead icon={I.Tag} title={vt('tags')} />
                <div className="flex flex-wrap gap-2">
                  {!tags.length ? (
                    <span className="text-xs text-muted-foreground">—</span>
                  ) : (
                    tags.map((tag) => (
                      <K.Badge key={tag} variant="secondary" className="gap-1 pr-1 font-normal">
                        <span>{tag}</span>
                        {!readOnly && (
                          <button
                            type="button"
                            disabled={busy}
                            aria-label={t('common.removeItem', { item: tag })}
                            onClick={() => tagMut.mutate({ id: cur.id, tag, mode: 'remove' })}
                            className="rounded-xs p-1 text-muted-foreground transition-colors hover:text-destructive"
                          >
                            <I.X className="h-3 w-3" />
                          </button>
                        )}
                      </K.Badge>
                    ))
                  )}
                </div>
                {!readOnly && (
                  <div className="flex items-center gap-2">
                    <K.Input
                      value={newTag}
                      disabled={busy}
                      placeholder={vt('addTag')}
                      onChange={(e) => setNewTag(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault();
                          addTag();
                        }
                      }}
                      className="h-8 text-xs"
                    />
                    <K.Button
                      variant="outline"
                      size="icon-sm"
                      icon={I.Plus}
                      label={vt('addTag')}
                      disabled={busy || !newTag.trim()}
                      onClick={addTag}
                    />
                  </div>
                )}
              </div>
              <hr className="border-border" />
              {!readOnly && (
                <>
                  <AiStudioSection
                    key={cur.id}
                    photoId={cur.id}
                    aiDescription={cur.ai_description}
                    onTaskCompleted={handleAiDone}
                  />
                  <hr className="border-border" />
                </>
              )}
              <div className="space-y-2">
                {!exif.length ? (
                  <>
                    <SecHead
                      icon={I.Camera}
                      title={vt('exifTitle')}
                      right={
                        detailQ.isFetching && (
                          <I.Loader2 className="h-3 w-3 animate-spin text-muted-foreground" />
                        )
                      }
                    />
                    <span className="text-xs text-muted-foreground">—</span>
                  </>
                ) : (
                  <details className="group">
                    <summary className="flex cursor-pointer list-none items-center justify-between gap-2 py-1 text-left transition-colors hover:text-foreground">
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
                          <I.Camera className="h-4 w-4 shrink-0" />
                          <span>{vt('exifTitle')}</span>
                          <span className="tabular-nums">{exif.length}</span>
                          {detailQ.isFetching && (
                            <I.Loader2 className="h-3 w-3 animate-spin text-muted-foreground" />
                          )}
                        </div>
                        {exifScent && (
                          <p className="mt-1 truncate font-mono text-xs text-muted-foreground tabular-nums group-open:hidden">
                            {exifScent}
                          </p>
                        )}
                      </div>
                      <I.ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground transition-transform duration-150 group-open:rotate-180" />
                    </summary>
                    <dl className="mt-2 divide-y divide-border border-t border-border text-xs">
                      {exif.map(([k, v]) => (
                        <div key={k} className="flex justify-between gap-3 py-1">
                          <dt className="shrink-0 text-muted-foreground">{k}</dt>
                          <dd className="break-all text-right font-mono tabular-nums">
                            {typeof v === 'object' ? JSON.stringify(v) : String(v)}
                          </dd>
                        </div>
                      ))}
                    </dl>
                  </details>
                )}
              </div>
              {!readOnly && (
                <>
                  <hr className="border-border" />
                  <K.Button
                    size="sm"
                    variant="destructive"
                    icon={I.Trash2}
                    loading={deleteMut.isPending}
                    disabled={busy}
                    className="w-full"
                    onClick={() => {
                      if (!window.confirm(vt('deleteConfirm'))) return;
                      p.onOpenChange(false);
                      deleteMut.mutate(cur.id);
                    }}
                  >
                    {vt('deletePhoto')}
                  </K.Button>
                </>
              )}
            </div>
          </div>
        </div>
      </K.Modal>
      {rh.dialog}
    </>
  );
}

export function NavViewer({
  photos,
  index,
  setIndex,
  ...p
}: Omit<
  React.ComponentProps<typeof PhotoViewer>,
  'photo' | 'open' | 'onOpenChange' | 'hasPrev' | 'hasNext' | 'onPrev' | 'onNext'
> & {
  photos: T.PhotoItem[];
  index: number | null;
  setIndex: React.Dispatch<React.SetStateAction<number | null>>;
}) {
  React.useEffect(() => {
    if (index === null || typeof Image === 'undefined') return;
    for (const neighbor of [photos[index - 1], photos[index + 1]]) {
      const src = neighbor?.thumbnail_url || neighbor?.url;
      if (!src || PREFETCHED.has(src)) continue;
      if (PREFETCHED.size >= 128) PREFETCHED.clear();
      PREFETCHED.add(src);
      const preload = new Image();
      preload.decoding = 'async';
      preload.src = src;
    }
  }, [photos, index]);

  return (
    <PhotoViewer
      {...p}
      photo={index !== null ? (photos[index] ?? null) : null}
      open={index !== null}
      onOpenChange={(o) => !o && setIndex(null)}
      hasPrev={index !== null && index > 0}
      hasNext={index !== null && index < photos.length - 1}
      onPrev={() => setIndex((i) => (i !== null && i > 0 ? i - 1 : i))}
      onNext={() => setIndex((i) => (i !== null && i < photos.length - 1 ? i + 1 : i))}
    />
  );
}
