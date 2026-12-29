import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { useRehandle } from '@/components/media';
import {
  configsQueryOptions,
  deleteOptimisticPhotos,
  useApiQuery,
} from '@/components/shell/queries';
import { toOpts, VIS_MAP } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { isAndroidApp, setOverlayOpen, shareWithBridge } from '@/lib/android-bridge';
import { api, fetchList } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import { PhotoItemSchema, PhotoListSchema } from '@/lib/schemas';
import { decodeThumbHashToDataURL } from '@/lib/thumbhash';
import type * as T from '@/lib/types';
import { buildPhotoCopySnippets, cn, copyToClipboard, resolveAbsoluteUrl } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';

const AI_STAT = {
  pending: ['secondary', 'statusPending'],
  running: ['info', 'statusRunning'],
  completed: ['success', 'statusCompleted'],
  failed: ['destructive', 'statusFailed'],
  stale: ['warning', 'statusStale'],
} as const;
const AI_STAT_ICONS = {
  pending: <I.Clock className="h-3 w-3 shrink-0" />,
  running: <I.Loader2 className="h-3 w-3 shrink-0 animate-spin" />,
  completed: <I.CheckCircle2 className="h-3 w-3 shrink-0" />,
  failed: <I.AlertCircle className="h-3 w-3 shrink-0" />,
  stale: <I.AlertTriangle className="h-3 w-3 shrink-0" />,
} as const;
const AI_TYPE = {
  tags: 'typeTags',
  description: 'typeDesc',
  enhance: 'typeEnhance',
  ocr: 'typeOcr',
  filename: 'typeFilename',
  remove_bg: 'typeRemoveBg',
} as const;
const AI_BTNS = [
  ['tags', 'autoTag', I.Tag, 'outline'],
  ['description', 'genDesc', I.FileText, 'outline'],
  ['ocr', 'ocrAction', I.Search, 'outline'],
  ['filename', 'suggestFilename', I.Pencil, 'outline'],
  ['remove-bg', 'removeBg', I.Layers, 'outline'],
  ['enhance', 'enhance', I.Wand2, 'secondary'],
] as const;
type AiActionSlug = (typeof AI_BTNS)[number][0];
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

function RgbHistogramCanvas(p: {
  r: readonly number[];
  g: readonly number[];
  b: readonly number[];
  max: number;
  label: string;
}) {
  const ref = React.useRef<HTMLCanvasElement | null>(null);
  const resolvedTheme = useUiStore((s) => s.resolvedTheme);
  const isDark = resolvedTheme === 'dark';

  React.useEffect(() => {
    const isJsdom = typeof navigator !== 'undefined' && /jsdom/i.test(navigator.userAgent);
    if (isJsdom) return;
    const canvas = ref.current;
    if (!canvas) return;

    const draw = () => {
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return;
      let ctx: CanvasRenderingContext2D | null = null;
      try {
        ctx = canvas.getContext('2d');
      } catch {
        ctx = null;
      }
      if (!ctx) return;

      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const bufW = Math.max(1, Math.round(rect.width * dpr));
      const bufH = Math.max(1, Math.round(rect.height * dpr));
      if (canvas.width !== bufW || canvas.height !== bufH) {
        canvas.width = bufW;
        canvas.height = bufH;
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, rect.width, rect.height);

      // Distinct optical RGB channels in both light and dark themes (never reuse green --info in light mode).
      const channels: ReadonlyArray<readonly [readonly number[], string]> = isDark
        ? [
            [p.r, '#f05d5e'],
            [p.g, '#1ea88c'],
            [p.b, '#38bdf8'],
          ]
        : [
            [p.r, '#c93434'],
            [p.g, '#15846e'],
            [p.b, '#2563eb'],
          ];
      const padY = 2;
      const plotH = Math.max(1, rect.height - padY * 2);
      const maxVal = Math.max(1, p.max);

      for (const [bins, color] of channels) {
        if (!bins.length) continue;
        const denom = Math.max(1, bins.length - 1);
        ctx.beginPath();
        if (bins.length === 1) {
          const y = rect.height - padY - ((bins[0] ?? 0) / maxVal) * plotH;
          ctx.moveTo(0, y);
          ctx.lineTo(rect.width, y);
        } else {
          for (let i = 0; i < bins.length; i++) {
            const x = (i / denom) * rect.width;
            const y = rect.height - padY - ((bins[i] ?? 0) / maxVal) * plotH;
            if (i === 0) ctx.moveTo(x, y);
            else ctx.lineTo(x, y);
          }
        }
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.25;
        ctx.globalAlpha = 0.85;
        ctx.stroke();

        ctx.lineTo(rect.width, rect.height - padY);
        ctx.lineTo(0, rect.height - padY);
        ctx.closePath();
        ctx.fillStyle = color;
        ctx.globalAlpha = isDark ? 0.14 : 0.1;
        ctx.fill();
      }
      ctx.globalAlpha = 1;
      canvas.dataset.drawn = 'true';
    };

    draw();
    if (typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(draw);
      ro.observe(canvas);
      return () => ro.disconnect();
    }
    window.addEventListener('resize', draw, { passive: true });
    return () => window.removeEventListener('resize', draw);
  }, [p.r, p.g, p.b, p.max, isDark]);

  return (
    <canvas
      ref={ref}
      role="img"
      aria-label={p.label}
      data-histogram-theme={resolvedTheme}
      className="block h-14 w-full"
    />
  );
}

function AiStudioSection(p: {
  photoId: string;
  aiDescription?: string;
  onTaskCompleted: () => void;
}) {
  const { t, t: rawT } = useTranslation();
  const { t: at } = useTranslation('translation', { keyPrefix: 'ai' });
  const qc = useQueryClient();
  const [pickedDriverId, setPickedDriverId] = React.useState('');
  const [busy, setBusy] = React.useState<AiActionSlug | 'review' | 'plan' | null>(null);
  const [open, setOpen] = React.useState(false);
  const [prompt, setPrompt] = React.useState('');
  const [planOpen, setPlanOpen] = React.useState(false);
  const [planPrompt, setPlanPrompt] = React.useState('');
  const [planItem, setPlanItem] = React.useState<T.AiChatPlanItem | null>(null);

  const driversQ = useQuery({
    queryKey: ['user', 'ai', 'drivers'],
    staleTime: 60_000,
    retry: false,
    queryFn: ({ signal }) =>
      fetchList<T.AiDriverPublic>('/api/v1/user/ai/drivers', undefined, signal),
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
        fetchList<T.AiTaskItem>('/api/v1/user/ai/tasks', { photo_id: p.photoId }, signal),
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

  const trigger = async (action: AiActionSlug, pr?: string) => {
    setBusy(action);
    try {
      const { task: created } = await api.post<{ task?: T.AiTaskItem }>(
        `/api/v1/user/ai/${action}`,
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

  const reviewSuggestion = async (taskId: string, decision: 'accept' | 'dismiss') => {
    setBusy('review');
    try {
      await api.post(`/api/v1/user/ai/tasks/${taskId}/${decision}`);
      K.toast({
        variant: 'success',
        title: decision === 'accept' ? at('accepted') : at('dismissed'),
      });
      void qc.invalidateQueries({ queryKey: ['user', 'ai', 'tasks', p.photoId] });
      p.onTaskCompleted();
    } catch (err) {
      K.showErrorToast(t('common.operationFailed'), err);
    } finally {
      setBusy(null);
    }
  };

  const createPlan = async () => {
    if (!planPrompt.trim()) return;
    setBusy('plan');
    try {
      const res = await api.post<T.AiChatPlanItem>('/api/v1/user/ai/chat-plans', {
        prompt: planPrompt.trim(),
        photo_ids: [p.photoId],
      });
      setPlanItem(res);
    } catch (err) {
      K.showErrorToast(rawT('common.operationFailed'), err);
    } finally {
      setBusy(null);
    }
  };

  const finishPlan = async (action: 'confirm' | 'cancel') => {
    if (!planItem) return;
    setBusy('plan');
    try {
      await api.post(`/api/v1/user/ai/chat-plans/${planItem.id}/${action}`);
      K.toast({
        variant: 'success',
        title: action === 'confirm' ? at('planConfirmed') : at('planCancelled'),
      });
      setPlanItem(null);
      setPlanPrompt('');
      setPlanOpen(false);
      p.onTaskCompleted();
    } catch (err) {
      K.showErrorToast(rawT('common.operationFailed'), err);
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
      <div className="space-y-3">
        <SecHead
          icon={<I.Sparkles className="h-4 w-4 text-lavender" />}
          title={at('title')}
          right={
            <K.Button
              variant="ghost"
              size="sm"
              icon={I.MessageSquare}
              onClick={() => setPlanOpen(true)}
              className="h-7 px-2 text-xs"
            >
              {at('chatPlanBtn')}
            </K.Button>
          }
        />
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
            <div className="gap-bridge-grid grid grid-cols-2 gap-2">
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
          <div className="border-t border-border pt-3 text-xs">
            <p className="mb-1 font-medium text-muted-foreground">{at('descriptionTitle')}</p>
            <p className="leading-relaxed text-foreground">{p.aiDescription}</p>
          </div>
        )}
        {tasks.length > 0 && (
          <div className="space-y-2">
            <p className="text-xs font-medium text-muted-foreground">{at('tasksTitle')}</p>
            <div className="divide-y divide-border border-t border-border text-xs">
              {tasks.slice(0, 5).map((tk) => {
                const url = tk.result?.url ? resolveAbsoluteUrl(tk.result.url) : null;
                const ocrText =
                  typeof tk.result?.ocr_text === 'string'
                    ? tk.result.ocr_text
                    : typeof tk.result?.text === 'string'
                      ? tk.result.text
                      : '';
                const suggestedFilename =
                  typeof tk.result?.filename === 'string'
                    ? tk.result.filename
                    : typeof tk.result?.suggested_filename === 'string'
                      ? tk.result.suggested_filename
                      : '';
                const [v, lk] = AI_STAT[tk.status] ?? AI_STAT.pending;
                const sugStatus =
                  typeof tk.result?.suggestion_status === 'string'
                    ? tk.result.suggestion_status
                    : '';
                const canReview =
                  tk.status === 'completed' &&
                  sugStatus !== 'accepted' &&
                  sugStatus !== 'dismissed' &&
                  sugStatus !== 'stale' &&
                  (tk.task_type === 'tags' ||
                    tk.task_type === 'description' ||
                    tk.task_type === 'ocr' ||
                    tk.task_type === 'filename');
                return (
                  <div key={tk.id} className="space-y-2 py-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-medium">{at(AI_TYPE[tk.task_type])}</span>
                      <div className="flex items-center gap-1">
                        {sugStatus && sugStatus !== 'pending' && (
                          <K.Badge
                            variant={
                              sugStatus === 'accepted'
                                ? 'success'
                                : sugStatus === 'stale'
                                  ? 'warning'
                                  : 'secondary'
                            }
                          >
                            {sugStatus === 'accepted'
                              ? at('accepted')
                              : sugStatus === 'dismissed'
                                ? at('dismissed')
                                : at('statusStale')}
                          </K.Badge>
                        )}
                        <K.Badge
                          variant={v}
                          className="gap-1"
                          icon={<K.MorphIcon states={AI_STAT_ICONS} active={tk.status} />}
                        >
                          {at(lk)}
                        </K.Badge>
                      </div>
                    </div>
                    {tk.error_msg && <p className="text-destructive">{tk.error_msg}</p>}
                    {tk.status === 'completed' && ocrText && (
                      <p className="border-l-2 border-border pl-2 text-xs text-secondary-foreground">
                        {ocrText}
                      </p>
                    )}
                    {tk.status === 'completed' && suggestedFilename && (
                      <p className="rounded-md border border-border bg-subtle px-2 py-1 font-mono text-xs">
                        {suggestedFilename}
                      </p>
                    )}
                    {canReview && (
                      <div className="flex items-center gap-2">
                        <K.Button
                          size="sm"
                          variant="outline"
                          icon={I.Check}
                          disabled={busy !== null}
                          onClick={() => void reviewSuggestion(tk.id, 'accept')}
                          className="h-7 flex-1 text-xs"
                        >
                          {at('acceptBtn')}
                        </K.Button>
                        <K.Button
                          size="sm"
                          variant="ghost"
                          icon={I.X}
                          disabled={busy !== null}
                          onClick={() => void reviewSuggestion(tk.id, 'dismiss')}
                          className="h-7 flex-1 text-xs"
                        >
                          {at('dismissBtn')}
                        </K.Button>
                      </div>
                    )}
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
      <K.Modal
        open={planOpen}
        onOpenChange={(o) => {
          setPlanOpen(o);
          if (!o) setPlanItem(null);
        }}
        className="max-w-md"
        icon={I.MessageSquare}
        title={at('chatPlanTitle')}
        footer={
          planItem ? (
            <>
              <K.Button
                variant="outline"
                disabled={busy === 'plan'}
                onClick={() => void finishPlan('cancel')}
              >
                {t('common.cancel')}
              </K.Button>
              <K.Button loading={busy === 'plan'} onClick={() => void finishPlan('confirm')}>
                {at('planConfirmBtn')}
              </K.Button>
            </>
          ) : (
            <K.Button
              loading={busy === 'plan'}
              disabled={!planPrompt.trim()}
              onClick={() => void createPlan()}
            >
              {at('planGenerateBtn')}
            </K.Button>
          )
        }
      >
        {planItem ? (
          <div className="space-y-2 text-xs">
            <p className="font-medium text-foreground">{planItem.plan_summary}</p>
            <div className="rounded-md border border-border bg-subtle p-3">
              <pre className="max-h-48 overflow-auto whitespace-pre-wrap font-mono text-xs text-muted-foreground">
                {JSON.stringify(planItem.actions, null, 2)}
              </pre>
            </div>
          </div>
        ) : (
          <K.TextField
            multiline
            id="ai-plan-prompt"
            label={at('chatPlanPrompt')}
            placeholder={at('chatPlanPlaceholder')}
            rows={3}
            value={planPrompt}
            onValue={setPlanPrompt}
          />
        )}
      </K.Modal>
    </>
  );
}

function PhotoInsightsSection(p: { photoId: string; onReplaced: () => void }) {
  const { t } = useTranslation();
  const vt = (k: string) => t(`viewer.${k}`);
  const replaceInputRef = React.useRef<HTMLInputElement>(null);
  const [replacing, setReplacing] = React.useState(false);

  const metaQ = useApiQuery<T.PhotoExtendedMeta>(
    ['user', 'photo-meta', p.photoId],
    `/api/v1/user/photos/${p.photoId}/meta`,
    { enabled: Boolean(p.photoId), retry: false },
  );
  const similarQ = useApiQuery<T.PhotoItem[]>(
    ['user', 'photo-similar', p.photoId],
    `/api/v1/user/photos/${p.photoId}/similar`,
    { enabled: Boolean(p.photoId), retry: false, schema: PhotoListSchema },
  );
  const statsQ = useApiQuery<T.PhotoDailyStat[]>(
    ['user', 'photo-stats', p.photoId],
    `/api/v1/user/photos/${p.photoId}/stats`,
    { enabled: Boolean(p.photoId), retry: false },
  );

  const meta = metaQ.data;
  const similar = similarQ.data ?? [];
  const daily = statsQ.data ?? [];
  const totalRequests = daily.reduce((sum, d) => sum + d.requests, 0);
  const totalBytesOut = daily.reduce((sum, d) => sum + d.bytes_sent, 0);
  const hist = meta?.rgb_histogram;
  const maxHist = hist ? Math.max(1, ...hist.r, ...hist.g, ...hist.b) : 1;
  const maxReq = Math.max(1, ...daily.map((d) => d.requests));

  const onReplaceFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    setReplacing(true);
    try {
      const fd = new FormData();
      fd.append('file', file, file.name);
      await api.put(`/api/v1/user/photos/${p.photoId}/replacement`, fd);
      K.toast({ variant: 'success', title: vt('replaceSuccess') });
      p.onReplaced();
    } catch (err) {
      K.showErrorToast(t('common.operationFailed'), err);
    } finally {
      setReplacing(false);
    }
  };

  return (
    <div className="space-y-3">
      <SecHead
        icon={I.BarChart3}
        title={vt('insightsTitle')}
        right={
          <>
            <input
              ref={replaceInputRef}
              type="file"
              accept="image/*"
              className="hidden"
              onChange={(e) => void onReplaceFile(e)}
            />
            <K.Button
              variant="outline"
              size="sm"
              icon={I.Upload}
              loading={replacing}
              onClick={() => replaceInputRef.current?.click()}
              className="px-2 text-xs"
            >
              {vt('replaceFile')}
            </K.Button>
          </>
        }
      />

      {meta?.has_gps && (
        <K.AlertBox variant="warning" icon={I.AlertTriangle} className="text-xs">
          {vt('gpsWarning')}
        </K.AlertBox>
      )}

      {meta?.dominant_colors && meta.dominant_colors.length > 0 && (
        <div className="space-y-1">
          <p className="text-xs text-muted-foreground">{vt('dominantColors')}</p>
          <div className="gap-bridge-row flex flex-wrap gap-2">
            {meta.dominant_colors.map((hex) => (
              <button
                key={hex}
                type="button"
                onClick={() => {
                  void copyToClipboard(hex);
                  K.toast({ variant: 'success', title: t('common.copied'), description: hex });
                }}
                className="hit-target text-box-trim inline-flex items-center gap-1 rounded-md border border-border bg-subtle px-2 py-1 font-mono text-xs transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98]"
              >
                <span
                  aria-hidden="true"
                  className="h-3 w-3 rounded-xs border border-border"
                  style={{ backgroundColor: hex }}
                />
                <span>{hex}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {hist && hist.r.length > 0 && (
        <div className="space-y-1">
          <p className="text-xs text-muted-foreground">{vt('histogram')}</p>
          <div className="rounded-inset-2 border border-border bg-subtle p-2">
            <RgbHistogramCanvas
              r={hist.r}
              g={hist.g}
              b={hist.b}
              max={maxHist}
              label={vt('histogram')}
            />
          </div>
        </div>
      )}

      {daily.length > 0 && (
        <div className="space-y-1">
          <div className="flex items-center justify-between text-xs text-muted-foreground">
            <span>{vt('accessStats')}</span>
            <span className="font-mono tabular-nums">
              {totalRequests} · {formatBytes(totalBytesOut)}
            </span>
          </div>
          <div className="flex h-12 items-end gap-1 rounded-md border border-border bg-subtle p-2">
            {daily.slice(-14).map((d) => (
              <K.Tooltip key={d.date} content={`${d.date}: ${d.requests}`}>
                <div
                  className="flex-1 rounded-xs bg-primary/70"
                  style={{ height: `${Math.max(8, Math.round((d.requests / maxReq) * 100))}%` }}
                />
              </K.Tooltip>
            ))}
          </div>
        </div>
      )}

      {similar.length > 0 && (
        <div className="space-y-1">
          <p className="text-xs text-muted-foreground">{vt('similarPhotos')}</p>
          <div className="grid grid-cols-4 gap-2">
            {similar.slice(0, 4).map((s) => (
              <a
                key={s.id}
                href={s.url}
                target="_blank"
                rel="noreferrer"
                title={s.title || s.original_name}
                className="overflow-hidden rounded-md border border-border bg-muted"
              >
                <img
                  src={s.thumbnail_url || s.url}
                  alt={s.original_name}
                  className="aspect-square w-full object-cover"
                />
              </a>
            ))}
          </div>
        </div>
      )}
    </div>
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
  rehandleEndpoint?: '/api/v1/user/photos/rehandle' | '/api/v1/admin/photos/rehandle';
  onUpdated?: (ph: T.PhotoItem) => void;
  onDeleted?: (id: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const vt = (k: string) => t(`viewer.${k}`);
  const qc = useQueryClient();
  const readOnly = Boolean(p.readOnly);
  const rehandleEp = p.rehandleEndpoint ?? '/api/v1/user/photos/rehandle';
  const isAdminRehandle = rehandleEp === '/api/v1/admin/photos/rehandle';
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
  const swipeRef = React.useRef<{
    pointerId: number;
    startX: number;
    startY: number;
  } | null>(null);

  React.useEffect(() => {
    if (!p.open) return;
    setOverlayOpen(true);
    return () => {
      setOverlayOpen(false);
    };
  }, [p.open]);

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
    `/api/v1/user/photos/${photoId}`,
    { enabled: p.open && Boolean(photoId) && !readOnly, schema: PhotoItemSchema },
  );
  const cur = detailQ.data ?? p.photo;
  const curId = cur?.id ?? '';

  const handleAiDone = React.useCallback(() => {
    if (curId) invList(curId);
  }, [invList, curId]);

  const handleReplaced = React.useCallback(() => {
    setImgSt((s) => ({ ...s, fb: false, loaded: false, err: false, tick: s.tick + 1 }));
    if (curId) {
      invList(curId);
      void qc.invalidateQueries({ queryKey: ['user', 'photo-meta', curId] });
      void qc.invalidateQueries({ queryKey: ['user', 'photo-similar', curId] });
      void qc.invalidateQueries({ queryKey: ['user', 'photo-stats', curId] });
    }
    void qc.invalidateQueries({ queryKey: configsQueryOptions.queryKey });
  }, [invList, curId, qc]);

  const saveMut = useMutation({
    mutationFn: ({
      id,
      body,
    }: {
      id: string;
      body: { title: string; description: string; visibility: 'public' | 'private' };
    }) => api.put<T.PhotoItem>(`/api/v1/user/photos/${id}`, body),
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
        ? api.post(`/api/v1/user/photos/${id}/tags`, { tags: [tag], name: tag })
        : api.delete(`/api/v1/user/photos/${id}/tags`, { tags: [tag], name: tag }),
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
      deleteOptimisticPhotos(qc, [id], () => api.delete(`/api/v1/user/photos/${id}`)),
    onError: (err) => K.showErrorToast(t('common.operationFailed'), err),
    onSuccess: (_data, id) => {
      void qc.invalidateQueries({ queryKey: configsQueryOptions.queryKey });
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
  const baseImgSrc = imgSt.orig || imgSt.fb ? cur.url : cur.thumbnail_url || cur.url;
  const activeImgSrc =
    imgSt.tick > 0 && baseImgSrc
      ? `${baseImgSrc}${baseImgSrc.includes('?') ? '&' : '?'}v=${imgSt.tick}`
      : baseImgSrc;
  const addTag = () => {
    const trimmed = newTag.trim();
    if (trimmed) tagMut.mutate({ id: cur.id, tag: trimmed, mode: 'add' });
  };
  const handleShare = async () => {
    const absUrl = resolveAbsoluteUrl(cur.url);
    const title = cur.title || cur.original_name || t('common.brand');
    if (isAndroidApp()) {
      if (shareWithBridge(title, absUrl)) {
        K.toast({ variant: 'success', title: vt('shareSuccess') });
      } else {
        K.toast({ variant: 'destructive', title: t('common.operationFailed') });
      }
      return;
    }
    if (typeof navigator !== 'undefined' && typeof navigator.share === 'function') {
      try {
        await navigator.share({ title, url: absUrl });
        K.toast({ variant: 'success', title: vt('shareSuccess') });
        return;
      } catch (err) {
        if (err instanceof Error && err.name === 'AbortError') return;
      }
    }
    const ok = await copyToClipboard(absUrl);
    K.toast({
      variant: ok ? 'success' : 'destructive',
      title: ok ? t('common.copied') : t('common.operationFailed'),
    });
  };
  const onStagePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    if ((e.target as HTMLElement | null)?.closest('button, a, input, select, textarea')) return;
    swipeRef.current = { pointerId: e.pointerId, startX: e.clientX, startY: e.clientY };
  };
  const onStagePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const st = swipeRef.current;
    swipeRef.current = null;
    if (!st || st.pointerId !== e.pointerId) return;
    const dx = e.clientX - st.startX;
    const dy = e.clientY - st.startY;
    if (Math.abs(dx) < 48 || Math.abs(dx) <= Math.abs(dy) * 1.2) return;
    if (dx > 0 && p.hasPrev && p.onPrev) {
      React.startTransition(p.onPrev);
    } else if (dx < 0 && p.hasNext && p.onNext) {
      React.startTransition(p.onNext);
    }
  };
  const onStagePointerCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    if (swipeRef.current?.pointerId === e.pointerId) {
      swipeRef.current = null;
    }
  };

  return (
    <>
      <K.Modal
        open={p.open}
        onOpenChange={p.onOpenChange}
        hideClose
        srHeader
        title={cur.title || cur.original_name}
        className="h-[92vh] w-[calc(100%-1rem)] max-w-6xl sm:w-[96vw]"
        bodyClassName="flex h-full flex-col gap-0 overflow-y-auto p-0 lg:flex-row lg:overflow-hidden"
      >
        <div className="dark relative flex h-[42dvh] min-h-56 shrink-0 flex-col bg-background text-foreground lg:h-auto lg:min-h-72 lg:flex-1 lg:shrink">
          <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-2 sm:px-4 sm:py-3">
            <div className="min-w-0 flex-1">
              <p className="truncate text-xs font-medium">{cur.title || cur.original_name}</p>
              <p className="truncate text-xs text-muted-foreground tabular-nums">
                {cur.width > 0 ? `${cur.width}×${cur.height} · ` : ''}
                {formatBytes(cur.size_bytes)} · {cur.mime_type}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-1 sm:gap-2 gap-bridge-row">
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
                  className="min-h-11 px-2 text-xs text-foreground hover:bg-muted lg:h-7 lg:min-h-0"
                >
                  {vt(imgSt.orig ? 'preview' : 'original')}
                </K.Button>
              )}
              <K.Button
                size="sm"
                variant="ghost"
                icon={I.Share2}
                label={vt('sharePhoto')}
                onClick={() => void handleShare()}
                className="min-h-11 min-w-11 px-2 text-xs text-foreground hover:bg-muted lg:h-7 lg:min-h-0 lg:min-w-0"
              >
                <span className="hidden sm:inline">{t('common.share')}</span>
              </K.Button>
              <a
                href={cur.url}
                download={cur.original_name}
                target="_blank"
                rel="noopener noreferrer"
                aria-label={vt('download')}
                className={K.btnClass(
                  'ghost',
                  'sm',
                  'min-h-11 min-w-11 px-2 text-xs text-foreground hover:bg-muted lg:h-7 lg:min-h-0 lg:min-w-0',
                )}
              >
                <I.Download className="h-4 w-4 shrink-0" />
                <span className="hidden sm:inline">{vt('download')}</span>
              </a>
              <K.Button
                variant="ghost"
                size="icon"
                icon={I.X}
                label={t('common.close')}
                onClick={() => p.onOpenChange(false)}
                className="min-h-11 min-w-11 text-foreground hover:bg-muted lg:hidden"
              />
            </div>
          </div>
          <div
            data-photo-stage="true"
            onPointerDown={onStagePointerDown}
            onPointerUp={onStagePointerUp}
            onPointerCancel={onStagePointerCancel}
            className="relative flex flex-1 touch-pan-y items-center justify-center overflow-hidden p-4 select-none"
          >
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
                    draggable={false}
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
                className="absolute left-3 top-1/2 min-h-11 min-w-11 -translate-y-1/2 rounded-md border border-border bg-card/90 text-foreground hover:bg-muted sm:left-6 lg:min-h-9 lg:min-w-9"
              />
            )}
            {p.hasNext && p.onNext && (
              <K.Button
                size="icon"
                variant="secondary"
                icon={I.ChevronRight}
                label={vt('nextPhoto')}
                onClick={() => p.onNext && React.startTransition(p.onNext)}
                className="absolute right-3 top-1/2 min-h-11 min-w-11 -translate-y-1/2 rounded-md border border-border bg-card/90 text-foreground hover:bg-muted sm:right-6 lg:min-h-9 lg:min-w-9"
              />
            )}
          </div>
        </div>

        <div className="flex w-full shrink-0 flex-col border-t border-border bg-card lg:min-h-0 lg:w-96 lg:border-l lg:border-t-0">
          <div className="flex items-center justify-between border-b border-border px-4 py-3">
            <span className="text-sm font-semibold">{vt('details')}</span>
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={I.X}
              label={t('common.close')}
              onClick={() => p.onOpenChange(false)}
              className="min-h-11 min-w-11 lg:h-8 lg:w-8 lg:min-h-0 lg:min-w-0"
            />
          </div>
          <div className="lg:min-h-0 lg:flex-1 lg:overflow-y-auto lg:overscroll-contain">
            <div className="space-y-stack-group p-card-sm">
              <div className="space-y-2">
                <K.Label className="text-xs font-medium text-muted-foreground">
                  {vt('copyLinks')}
                </K.Label>
                <div className="gap-bridge-grid grid grid-cols-2 gap-2">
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
                          succeeded: rh.job.succeeded,
                          failed: rh.job.failed,
                        })
                      : t('rehandle.trigger')}
                  </K.Button>
                )}
              </div>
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
              )}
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
                            className="relative rounded-2xs p-1 text-muted-foreground transition-[color,transform] duration-150 ease-snappy after:absolute after:-inset-2 after:content-[''] [@media(pointer:coarse)]:after:-inset-4 hover:text-destructive active:scale-[0.98]"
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
                      className="h-10 text-xs sm:h-8"
                    />
                    <K.Button
                      variant="outline"
                      size="icon-sm"
                      icon={I.Plus}
                      label={vt('addTagBtn')}
                      disabled={busy || !newTag.trim()}
                      onClick={addTag}
                      className="min-h-10 min-w-10 sm:h-8 sm:w-8 sm:min-h-0 sm:min-w-0"
                    />
                  </div>
                )}
              </div>
              {!readOnly && (
                <>
                  <AiStudioSection
                    key={cur.id}
                    photoId={cur.id}
                    aiDescription={cur.ai_description}
                    onTaskCompleted={handleAiDone}
                  />
                  <PhotoInsightsSection photoId={cur.id} onReplaced={handleReplaced} />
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
