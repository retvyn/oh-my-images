import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { ThumbHashImage } from '@/components/media';
import { useSubmit } from '@/components/shell/hooks';
import { createIdempotencyKey, useCurrentUser, useSelectList } from '@/components/shell/queries';
import { toOpts } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import type * as T from '@/lib/types';
import { buildPhotoCopySnippets, cn } from '@/lib/utils';
import { ACTIVE, type Item, type Status, startable, useUploadQueue } from './upload-queue';

const LazyEditor = React.lazy(async () => ({
  default: (await import('./ImageEditorDialog')).ImageEditorDialog,
}));

type Fmt = 'url' | 'markdown' | 'html' | 'bbcode';
type IconCmp = React.ComponentType<{ className?: string }>;
const EXP: ReadonlyArray<readonly [string, string]> = [
  ['0', 'expiryNever'],
  ['1', 'expiry1h'],
  ['24', 'expiry24h'],
  ['168', 'expiry7d'],
  ['720', 'expiry30d'],
];
const CONC: K.OptInput[] = [1, 2, 3, 5, 8].map((n) => [String(n), String(n)]);
const COPY_FMT = [
  ['url', 'URL'],
  ['markdown', 'MD'],
  ['html', 'HTML'],
  ['bbcode', 'BBCode'],
] as const;
const STATUS_VAR: Partial<Record<Status, K.BadgeProps['variant']>> = {
  error: 'destructive',
  queued: 'outline',
  hashing: 'info',
  prechecking: 'info',
};
const QUEUE_STAT_ICONS = {
  queued: <I.Clock className="h-3 w-3 shrink-0" />,
  active: <I.Loader2 className="h-3 w-3 shrink-0 animate-spin" />,
  completed: <I.CheckCircle2 className="h-3 w-3 shrink-0" />,
  instantHit: <I.Zap className="h-3 w-3 shrink-0" />,
  error: <I.AlertCircle className="h-3 w-3 shrink-0" />,
  cancelled: <I.XCircle className="h-3 w-3 shrink-0" />,
} as const;
const BAR =
  'flex flex-wrap items-center gap-inline border-b border-border bg-subtle px-card-sm py-cell sm:px-card';
const COPY_BTN =
  'h-8 gap-1 rounded-none px-3 text-xs font-medium transition-[transform,background-color,color] active:scale-[0.96] [&_svg]:size-3';

const SectionCard = (p: {
  title: React.ReactNode;
  icon?: K.IconLike;
  count: number;
  actions: React.ReactNode;
  children: React.ReactNode;
}) => (
  <K.Card className="overflow-hidden">
    <div className={cn(BAR, 'justify-between')}>
      <div className="flex items-center gap-2">
        {K.renderIcon(p.icon)}
        <span className="text-sm font-medium">{p.title}</span>
        <span className="text-xs text-muted-foreground tabular-nums">{p.count}</span>
      </div>
      <div className="flex flex-wrap items-center gap-2 gap-bridge-row">{p.actions}</div>
    </div>
    <div className="divide-y divide-border">{p.children}</div>
  </K.Card>
);

const NameLine = (p: { name: string; meta: string; children?: React.ReactNode }) => (
  <div className="flex flex-wrap items-center gap-2">
    <span className="truncate text-sm font-medium">{p.name}</span>
    {p.children}
    <span className="text-xs text-muted-foreground tabular-nums">{p.meta}</span>
  </div>
);

const QueueRow = React.memo(function QueueRow({
  it,
  ut,
  onEdit,
  onCancel,
  onRemove,
}: {
  it: Item;
  ut: (k: string, opts?: Record<string, unknown>) => string;
  onEdit: (id: string) => void;
  onCancel: (id: string) => void;
  onRemove: (id: string) => void;
}) {
  const busy = ACTIVE.has(it.status);
  const ok = it.status === 'completed';
  const label =
    ok && it.instantHit
      ? 'instantHit'
      : `status${it.status[0]?.toUpperCase()}${it.status.slice(1)}`;
  const iconState = busy
    ? 'active'
    : ok && it.instantHit
      ? 'instantHit'
      : it.status === 'completed'
        ? 'completed'
        : it.status === 'error'
          ? 'error'
          : it.status === 'cancelled'
            ? 'cancelled'
            : 'queued';
  return (
    <div className="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center">
      {it.previewUrl ? (
        <img
          src={it.previewUrl}
          alt={it.file.name}
          width={48}
          height={48}
          decoding="async"
          className="h-12 w-12 shrink-0 rounded-md border border-border bg-muted object-cover"
        />
      ) : (
        <div className="h-12 w-12 shrink-0 rounded-md border border-border bg-muted" />
      )}
      <div className="min-w-0 flex-1 space-y-2">
        <NameLine name={it.file.name} meta={formatBytes(it.file.size)}>
          <K.Badge
            variant={ok ? 'success' : (STATUS_VAR[it.status] ?? 'secondary')}
            icon={<K.MorphIcon states={QUEUE_STAT_ICONS} active={iconState} />}
            className="gap-1 tabular-nums"
          >
            {`${ut(label)}${it.status === 'uploading' ? ` ${it.progress}%` : ''}`}
          </K.Badge>
        </NameLine>
        {busy && <K.Progress value={it.progress} />}
        {it.status === 'error' && <p className="text-xs text-destructive">{it.error}</p>}
      </div>
      <div className="flex shrink-0 items-center gap-2 gap-bridge-row">
        {it.status === 'queued' && (
          <K.Button variant="outline" size="sm" icon={I.Crop} onClick={() => onEdit(it.id)}>
            {ut('editImage')}
          </K.Button>
        )}
        {busy && (
          <K.Button variant="outline" size="sm" icon={I.X} onClick={() => onCancel(it.id)}>
            {ut('cancelFile')}
          </K.Button>
        )}
        {!busy && (
          <K.Button
            variant="ghost"
            size="icon-sm"
            icon={I.Trash2}
            label={ut('removeFile')}
            onClick={() => onRemove(it.id)}
          />
        )}
      </div>
    </div>
  );
});

const CompletedRow = React.memo(function CompletedRow({
  photo,
  hit,
  fmt,
  instantHitLabel,
  onSelect,
}: {
  photo: T.PhotoItem;
  hit: boolean;
  fmt: Fmt;
  instantHitLabel: string;
  onSelect?: (ph: T.PhotoItem) => void;
}) {
  const sn = buildPhotoCopySnippets(photo);
  const dims = photo.width > 0 ? `${photo.width}×${photo.height} · ` : '';
  return (
    <div className="flex flex-col gap-3 px-4 py-4 md:flex-row md:items-center">
      <button
        type="button"
        onClick={() => onSelect?.(photo)}
        className="h-14 w-14 shrink-0 overflow-hidden rounded-md border border-border bg-muted"
      >
        <ThumbHashImage
          src={photo.thumbnail_url || photo.url}
          fallbackSrc={photo.url}
          alt={photo.original_name}
          thumbhash={photo.thumbhash}
          width={56}
          height={56}
          className="h-full w-full"
        />
      </button>
      <div className="min-w-0 flex-1 space-y-1">
        <NameLine
          name={photo.original_name || photo.short_key}
          meta={dims + formatBytes(photo.size_bytes)}
        >
          {hit && (
            <K.Badge variant="success" icon={I.Zap} className="gap-1">
              {instantHitLabel}
            </K.Badge>
          )}
        </NameLine>
        <p className="truncate font-mono text-xs text-secondary-foreground">{sn[fmt]}</p>
      </div>
      <div className="inline-flex shrink-0 items-center divide-x divide-border overflow-hidden rounded-md border border-border bg-subtle">
        {COPY_FMT.map(([f, short]) => (
          <K.CopyButton
            key={f}
            variant="ghost"
            size="sm"
            value={sn[f]}
            description={short}
            icon={<I.Copy className="h-3 w-3 shrink-0 opacity-60" />}
            iconClassName="h-3 w-3 shrink-0"
            className={cn(
              COPY_BTN,
              fmt === f
                ? 'bg-badge-surface text-foreground'
                : 'text-secondary-foreground hover:bg-badge-surface hover:text-foreground',
              'data-[copied=true]:bg-card data-[copied=true]:text-success',
            )}
          >
            {short}
          </K.CopyButton>
        ))}
      </div>
    </div>
  );
});

export function UploadWorkbench(p: {
  albumId?: string;
  defaultConcurrency?: number;
  onUploaded?: (ph: T.PhotoItem) => void;
  onSelectPhoto?: (ph: T.PhotoItem) => void;
  className?: string;
}) {
  const { t } = useTranslation();
  const ut = React.useCallback(
    (k: string, opts?: Record<string, unknown>) =>
      opts ? t(`uploader.${k}`, opts) : t(`uploader.${k}`),
    [t],
  );
  const user = useCurrentUser();
  const isAuth = Boolean(user);
  const storages =
    useSelectList<T.StoragePublic>(
      ['storages', 'public', user?.id ?? 'guest'],
      '/api/v2/storages',
      isAuth,
    ).data ?? [];
  const defConc = p.defaultConcurrency ?? 3;
  const [tab, setTab] = React.useState<'local' | 'remote'>('local');
  const [pickedStorageId, setPickedStorageId] = React.useState('');
  const storageId =
    pickedStorageId && storages.some((s) => s.id === pickedStorageId)
      ? pickedStorageId
      : (storages.find((s) => s.is_default)?.id ?? storages[0]?.id ?? '');
  const [vis, setVis] = React.useState<'public' | 'private'>('public');
  const [exp, setExp] = React.useState('0');
  const [conc, setConc] = React.useState(defConc);
  const [optsOpen, setOptsOpen] = React.useState(false);
  const [drag, setDrag] = React.useState(false);
  const [editId, setEditId] = React.useState<string | null>(null);
  const [remoteUrl, setRemoteUrl] = React.useState('');
  const remoteSub = useSubmit();
  const [done, setDone] = React.useState<Array<{ photo: T.PhotoItem; hit: boolean; at: number }>>(
    [],
  );
  const [fmt, setFmt] = React.useState<Fmt>('url');
  const inputRef = React.useRef<HTMLInputElement>(null);

  const opts = isAuth
    ? {
        storage_id: storageId || undefined,
        visibility: vis,
        album_id: p.albumId || undefined,
        expires_in_hours: Number(exp) > 0 ? Number(exp) : undefined,
      }
    : null;
  const recordDone = (photo: T.PhotoItem, hit: boolean) => {
    setDone((prev) => [{ photo, hit, at: Date.now() }, ...prev]);
    p.onUploaded?.(photo);
  };
  const q = useUploadQueue({ opts, conc, onDone: recordDone });
  const { addFiles, cancel, drop } = q;
  const handleRemove = React.useCallback(
    (id: string) => {
      cancel(id);
      drop((x) => x.id === id);
    },
    [cancel, drop],
  );

  React.useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      const el = e.target instanceof HTMLElement ? e.target : null;
      if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable))
        return;
      const files = Array.from(e.clipboardData?.items ?? []).flatMap((it) => {
        const b = it.kind === 'file' && it.type.startsWith('image/') ? it.getAsFile() : null;
        if (!b || (b.name && b.name !== 'image.png')) return b ? [b] : [];
        return [
          new File([b], `clipboard-${Date.now()}.${b.type.split('/')[1] || 'png'}`, {
            type: b.type,
          }),
        ];
      });
      if (!files[0]) return;
      e.preventDefault();
      addFiles(files);
      K.toast({ title: ut('queueTitle'), description: `+${files.length} ${files[0].name}` });
    };
    window.addEventListener('paste', onPaste);
    return () => window.removeEventListener('paste', onPaste);
  }, [addFiles, ut]);

  const editItem = q.queue.find((it) => it.id === editId) ?? null;
  const queuedN = q.queue.filter((it) => startable(it, editId)).length;
  const activeN = q.queue.filter((it) => ACTIVE.has(it.status)).length;
  const expKey = EXP.find(([v]) => v === exp)?.[1];
  const scent = [
    vis === 'private' && t('common.private'),
    exp !== '0' && expKey && ut(expKey),
    conc !== defConc && `${conc}×`,
  ].filter(Boolean);
  const renderOptSelect = <V extends string>(
    k: string,
    Icon: IconCmp,
    value: V,
    onChange: (v: V) => void,
    options: ReadonlyArray<K.OptInput<V>>,
    cls: string,
    extra?: { disabled: boolean; placeholder: string },
  ) => (
    <div className="flex items-center gap-2" title={ut(k)}>
      <Icon className="h-4 w-4 shrink-0 text-muted-foreground" />
      {!extra && <span className="text-xs text-secondary-foreground">{ut(k)}</span>}
      <K.SelectField
        value={value}
        onChange={onChange}
        options={options}
        aria-label={ut(k)}
        disabled={extra?.disabled}
        placeholder={extra?.placeholder}
        className={`h-8 text-xs ${cls}`}
      />
    </div>
  );

  return (
    <div className={cn('space-y-stack-group', p.className)}>
      <K.Card className="overflow-hidden">
        <div className={cn(BAR, 'flex-col gap-3 lg:flex-row lg:justify-between')}>
          <K.SegSwitch
            value={tab}
            onChange={setTab}
            items={[
              ['local', ut('localTab'), <I.Upload key="l" className="h-3 w-3" />],
              ['remote', ut('remoteTab'), <I.Link2 key="r" className="h-3 w-3" />],
            ]}
          />
          {isAuth && (
            <div className="flex flex-wrap items-center gap-2 gap-bridge-row">
              {renderOptSelect(
                'storageStrategy',
                I.HardDrive,
                storageId,
                setPickedStorageId,
                toOpts(storages, (s) => s.name),
                'w-36',
                { disabled: !storages.length, placeholder: ut('noStorageAvailable') },
              )}
              <K.Button
                variant={optsOpen || scent.length > 0 ? 'secondary' : 'outline'}
                size="sm"
                icon={I.Sliders}
                rightIcon={
                  <K.MorphIcon
                    swapped={optsOpen}
                    a={I.ChevronDown}
                    b={I.ChevronUp}
                    iconClassName="h-3 w-3 shrink-0 text-muted-foreground"
                  />
                }
                aria-expanded={optsOpen}
                onClick={() => setOptsOpen((v) => !v)}
                className="h-8 gap-2 text-xs"
              >
                <span>{ut('moreOptions')}</span>
                {scent.length > 0 && (
                  <span className="rounded-xs bg-background px-1 text-xs text-muted-foreground tabular-nums">
                    {scent.join(' · ')}
                  </span>
                )}
              </K.Button>
            </div>
          )}
        </div>
        {isAuth && optsOpen && (
          <div className={cn(BAR, 'animate-omi-fade-in gap-4 bg-muted/20')}>
            {renderOptSelect(
              'visibility',
              I.Globe,
              vis,
              setVis,
              [
                ['public', t('common.public')],
                ['private', t('common.private')],
              ],
              'w-24',
            )}
            {renderOptSelect(
              'expiry',
              I.Clock,
              exp,
              setExp,
              EXP.map(([v, k]): K.OptInput => [v, ut(k)]),
              'w-28',
            )}
            {renderOptSelect(
              'concurrency',
              I.Gauge,
              String(conc),
              (v) => setConc(Number(v)),
              CONC,
              'w-16 tabular-nums',
            )}
          </div>
        )}
        <div className="p-card-sm sm:p-card">
          {tab === 'local' ? (
            <>
              <input
                ref={inputRef}
                type="file"
                multiple
                accept="image/*"
                className="hidden"
                onChange={(e) => {
                  if (e.target.files) addFiles(e.target.files);
                  e.target.value = '';
                }}
              />
              <button
                type="button"
                onClick={() => inputRef.current?.click()}
                onDragEnter={(e) => {
                  e.preventDefault();
                  setDrag(true);
                }}
                onDragOver={(e) => {
                  e.preventDefault();
                  setDrag(true);
                }}
                onDragLeave={(e) => {
                  e.preventDefault();
                  setDrag(false);
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  setDrag(false);
                  addFiles(e.dataTransfer.files);
                }}
                data-active={drag ? 'true' : undefined}
                className={cn(
                  'flex w-full flex-col items-center justify-center gap-4 rounded-md border border-dashed px-6 py-12 text-center transition-[transform,background-color,border-color] [&_*]:pointer-events-none',
                  drag
                    ? 'scale-[1.005] border-border-strong bg-muted/60'
                    : 'border-border bg-subtle hover:border-border-strong hover:bg-muted/40',
                )}
              >
                <div
                  className={cn(
                    'flex h-12 w-12 items-center justify-center rounded-md border border-border bg-card transition-[transform,border-color,background-color]',
                    drag && 'scale-105 border-border-strong bg-muted',
                  )}
                >
                  <K.MorphIcon
                    swapped={drag}
                    a={I.ImagePlus}
                    b={I.Upload}
                    iconClassName="h-5 w-5 shrink-0"
                  />
                </div>
                <span
                  className={cn(
                    'inline-flex h-9 items-center gap-2 rounded-md px-4 text-caption font-medium transition-[background-color,border-color,color,filter]',
                    queuedN === 0
                      ? 'bg-primary text-primary-foreground shadow-cta'
                      : 'border border-border bg-card text-foreground hover:bg-muted',
                  )}
                >
                  <I.Upload className="h-4 w-4" />
                  {ut('selectFiles')}
                </span>
              </button>
            </>
          ) : (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                const remote_url = remoteUrl.trim();
                if (remote_url)
                  void remoteSub.run(async () => {
                    const photo = await api.post<T.PhotoItem>(
                      '/api/v2/upload',
                      {
                        remote_url,
                        ...opts,
                      },
                      { idempotencyKey: createIdempotencyKey() },
                    );
                    setRemoteUrl('');
                    recordDone(photo, false);
                    K.toast({
                      variant: 'success',
                      title: ut('statusCompleted'),
                      description: photo.original_name || photo.short_key,
                    });
                  });
              }}
              className="space-y-4"
            >
              <K.Field htmlFor="remote-image-url" label={ut('remoteUrlLabel')}>
                <div className="flex flex-col gap-2 sm:flex-row">
                  <K.Input
                    id="remote-image-url"
                    type="url"
                    required
                    disabled={remoteSub.busy}
                    value={remoteUrl}
                    onChange={(e) => setRemoteUrl(e.target.value)}
                    placeholder={ut('remoteUrlPlaceholder')}
                    className="h-10 font-mono text-xs tabular-nums"
                  />
                  <K.Button
                    type="submit"
                    loading={remoteSub.busy}
                    disabled={!remoteUrl.trim()}
                    icon={I.ArrowDownToLine}
                    className="h-10 shrink-0"
                  >
                    {ut(remoteSub.busy ? 'remoteFetching' : 'remoteFetchBtn')}
                  </K.Button>
                </div>
              </K.Field>
              {remoteSub.error && <K.ErrAlert title={ut('statusError')} msg={remoteSub.error} />}
            </form>
          )}
        </div>
      </K.Card>

      {q.queue.length > 0 && (
        <SectionCard
          title={ut('queueTitle')}
          count={q.queue.length}
          actions={
            <div className="flex flex-wrap items-center gap-2 gap-bridge-row">
              {activeN > 0 && (
                <K.Button variant="outline" size="sm" icon={I.X} onClick={q.cancelAll}>
                  {ut('cancelAll')}
                </K.Button>
              )}
              <K.Button
                variant="ghost"
                size="sm"
                onClick={() =>
                  q.drop((it) => it.status === 'completed' || it.status === 'cancelled')
                }
              >
                {ut('clearCompleted')}
              </K.Button>
              <K.Button
                size="sm"
                icon={I.Upload}
                disabled={!queuedN}
                onClick={() => q.start(editId)}
              >
                {ut('startUpload', { count: queuedN })}
              </K.Button>
            </div>
          }
        >
          {q.queue.map((it) => (
            <QueueRow
              key={it.id}
              it={it}
              ut={ut}
              onEdit={setEditId}
              onCancel={cancel}
              onRemove={handleRemove}
            />
          ))}
        </SectionCard>
      )}

      {done.length > 0 && (
        <SectionCard
          title={ut('completedTitle')}
          icon={<I.CheckCircle2 className="h-4 w-4 text-success" />}
          count={done.length}
          actions={
            <>
              <K.SegSwitch value={fmt} onChange={setFmt} items={COPY_FMT} />
              <div className="flex flex-wrap items-center gap-2 gap-bridge-row">
                <K.CopyButton
                  variant="outline"
                  size="sm"
                  value={done.map((d) => buildPhotoCopySnippets(d.photo)[fmt]).join('\n')}
                  description={`${done.length} × ${fmt.toUpperCase()}`}
                  className="data-[copied=true]:border-success data-[copied=true]:text-success"
                >
                  {ut('copyAll')}
                </K.CopyButton>
                <K.Button variant="ghost" size="sm" onClick={() => setDone([])}>
                  {t('common.clear')}
                </K.Button>
              </div>
            </>
          }
        >
          {done.map(({ photo, hit, at }) => (
            <CompletedRow
              key={`${photo.id}-${photo.short_key}-${at}`}
              photo={photo}
              hit={hit}
              fmt={fmt}
              instantHitLabel={ut('instantHit')}
              onSelect={p.onSelectPhoto}
            />
          ))}
        </SectionCard>
      )}

      {editItem && (
        <React.Suspense
          fallback={
            <div className="fixed inset-0 z-50 flex items-center justify-center bg-overlay">
              <I.Loader2 className="h-6 w-6 animate-spin text-foreground" />
            </div>
          }
        >
          <LazyEditor
            key={editItem.id}
            file={editItem.file}
            onClose={() => setEditId(null)}
            onApply={(f) => q.replaceFile(editItem.id, f)}
          />
        </React.Suspense>
      )}
    </div>
  );
}
