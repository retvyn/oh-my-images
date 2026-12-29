import { useIsFetching, useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { type ColumnDef, ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { PageHeader } from '@/components/shell/chrome';
import { useApiMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { mkCols, mono } from '@/features/admin/crud';
import { api } from '@/lib/api';
import { formatNumber } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

const QUEUES = ['critical', 'default', 'media', 'photo_export_upload'] as const;
const QUEUE_STATS_KEY = ['admin', 'queues', 'stats'] as const;
const fetchQueueStats = ({ signal }: { signal?: AbortSignal }) =>
  api.get<T.QueueStatsResponse>('/api/v1/admin/queues/stats', undefined, { signal });

function QueueRefreshBtn({ onRefresh }: { onRefresh: () => void }) {
  const fetching = useIsFetching({ queryKey: QUEUE_STATS_KEY }) > 0;
  return <K.RefreshBtn text loading={fetching} onClick={onRefresh} />;
}

const QueueStatsGrid = React.memo(function QueueStatsGrid({
  autoRefresh,
  isPending,
  onClearFailed,
}: {
  autoRefresh: boolean;
  isPending: boolean;
  onClearFailed: (queue: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const qx = (k: string) => t(`admin.queuesAdmin.${k}`);
  const statsQ = useQuery({
    queryKey: QUEUE_STATS_KEY,
    queryFn: fetchQueueStats,
    refetchInterval: autoRefresh ? 5000 : false,
  });

  return (
    <K.AsyncBlock
      q={statsQ}
      sk={[4, 'h-28 rounded-card', 'grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4']}
    >
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
        {(statsQ.data?.queues ?? []).map((q) => (
          <K.Card key={q.queue} className="vercel-card stagger-item p-4">
            <div className="flex min-h-8 items-center justify-between gap-2">
              <span className="truncate font-mono text-xs font-medium text-foreground text-box-trim">
                {q.queue}
              </span>
              <div className="flex items-center gap-1">
                {q.failed > 0 && (
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={<I.Trash2 className="h-3 w-3" />}
                    label={qx('clearFailed')}
                    disabled={isPending}
                    className="hit-target shrink-0 text-destructive"
                    onClick={() => onClearFailed(q.queue)}
                  />
                )}
                <K.MorphIcon
                  swapped={q.failed > 0}
                  a={<I.Activity className="h-4 w-4 text-muted-foreground" />}
                  b={<I.Activity className="h-4 w-4 text-destructive" />}
                />
              </div>
            </div>
            <div className="mt-4 grid grid-cols-3 gap-2">
              {(
                [
                  ['pending', q.pending, 'text-foreground'],
                  [
                    'reserved',
                    q.reserved,
                    q.reserved > 0 ? 'text-terminal-green' : 'text-muted-foreground',
                  ],
                  ['failed', q.failed, q.failed > 0 ? 'text-destructive' : 'text-muted-foreground'],
                ] as const
              ).map(([k, val, cls]) => (
                <div key={k} className="rounded-inset-2 bg-subtle px-2 py-2 text-center">
                  <p className="type-vercel-mono text-muted-foreground text-box-trim">{qx(k)}</p>
                  <p className={cn('mt-2 text-xl font-w450 tabular-nums text-box-trim', cls)}>
                    {formatNumber(val, i18n.language)}
                  </p>
                </div>
              ))}
            </div>
          </K.Card>
        ))}
      </div>
    </K.AsyncBlock>
  );
});

function QueueBulkActions({
  isPending,
  onRetryAll,
  onClearFailed,
}: {
  isPending: boolean;
  onRetryAll: () => void;
  onClearFailed: () => void;
}) {
  const { t } = useTranslation();
  const qx = (k: string) => t(`admin.queuesAdmin.${k}`);
  const { data: noFailed = true } = useQuery({
    queryKey: QUEUE_STATS_KEY,
    queryFn: fetchQueueStats,
    enabled: false,
    select: (d) => !d.total_failed,
  });

  return (
    <div className="gap-bridge-row flex flex-wrap items-center gap-2">
      <K.Button
        variant="outline"
        size="sm"
        icon={I.RotateCcw}
        loading={isPending}
        disabled={noFailed}
        onClick={onRetryAll}
      >
        {qx('retryAll')}
      </K.Button>
      <K.Button
        variant="destructive"
        size="sm"
        icon={I.Trash2}
        loading={isPending}
        disabled={noFailed}
        onClick={onClearFailed}
      >
        {qx('clearFailed')}
      </K.Button>
    </div>
  );
}

export function QueuesPage() {
  const { t, i18n } = useTranslation();
  const qx = React.useCallback((k: string) => t(`admin.queuesAdmin.${k}`), [t]);
  const m = useApiMutation(QUEUE_STATS_KEY, ['admin', 'queues', 'failed']);
  const { del: delMut, inv: invMut } = m;
  const C = mkCols<T.FailedJobItem>(t, i18n.language);
  const [autoRefresh, setAutoRefresh] = React.useState(true);
  const [queueFilter, setQueueFilter] = React.useState('');
  const [inspectJob, setInspectJob] = React.useState<T.FailedJobItem | null>(null);

  const retryOne = (j: T.FailedJobItem) =>
    m.fire(
      () => api.post(`/api/v1/admin/queues/failed/${encodeURIComponent(String(j.id))}/retry`),
      qx('retrySingleSuccess'),
    );
  const clearFailed = React.useCallback(
    (q?: string) =>
      delMut(
        q
          ? `/api/v1/admin/queues/failed?queue=${encodeURIComponent(q)}`
          : '/api/v1/admin/queues/failed',
        qx('clearFailedConfirm'),
        undefined,
        qx('clearFailedSuccess'),
      ),
    [delMut, qx],
  );
  const handleRefresh = React.useCallback(() => void invMut(), [invMut]);

  const columns: ColumnDef<T.FailedJobItem>[] = [
    C.col('queue', qx('queueFilter'), (r) => (
      <K.Badge variant="outline" className="font-mono text-box-trim">
        {r.queue}
      </K.Badge>
    )),
    C.col('job_type', qx('jobType'), (r) =>
      mono(r.job_type || String(r.id).slice(0, 8), 'font-medium'),
    ),
    C.custom('exception', qx('exceptionPreview'), (r) => {
      const txt = r.exception || '—';
      return (
        <p className="max-w-md truncate font-mono text-xs text-destructive" title={txt}>
          {txt}
        </p>
      );
    }),
    C.dt('failed_at', qx('failedAt')),
    C.right((r) => (
      <>
        <K.Button
          variant="ghost"
          size="icon-sm"
          icon={I.Eye}
          label={qx('viewStack')}
          className="hit-target"
          onClick={() => setInspectJob(r)}
        />
        <K.Button
          variant="ghost"
          size="icon-sm"
          icon={I.RotateCcw}
          label={qx('retrySingle')}
          disabled={m.isPending}
          className="hit-target"
          onClick={() => retryOne(r)}
        />
        <K.Button
          variant="ghost"
          size="icon-sm"
          icon={I.Trash2}
          label={qx('deleteSingle')}
          disabled={m.isPending}
          className="hit-target text-destructive"
          onClick={() =>
            m.del(
              `/api/v1/admin/queues/failed/${encodeURIComponent(String(r.id))}`,
              qx('deleteSingleConfirm'),
            )
          }
        />
      </>
    )),
  ];

  return (
    <PageHeader
      title={qx('title')}
      actions={
        <>
          <div className="flex items-center gap-2">
            <K.Switch
              id="queues-auto-refresh"
              checked={autoRefresh}
              onCheckedChange={setAutoRefresh}
            />
            <K.Label
              htmlFor="queues-auto-refresh"
              className="cursor-pointer text-xs font-normal text-box-trim"
            >
              {qx('autoRefresh')}
            </K.Label>
          </div>
          <QueueRefreshBtn onRefresh={handleRefresh} />
        </>
      }
    >
      <QueueStatsGrid
        autoRefresh={autoRefresh}
        isPending={m.isPending}
        onClearFailed={clearFailed}
      />
      <ResourceDataTable<T.FailedJobItem>
        queryKey={['admin', 'queues', 'failed']}
        endpoint="/api/v1/admin/queues/failed"
        columns={columns}
        getRowId={(r) => String(r.id)}
        emptyTitle={qx('noFailedJobs')}
        filters={[
          {
            key: 'queue',
            label: qx('queueFilter'),
            type: 'select',
            options: QUEUES.map((q) => ({ label: q, value: q })),
          },
        ]}
        onFilterChange={(f) => setQueueFilter(f.queue || '')}
        toolbarActions={
          <QueueBulkActions
            isPending={m.isPending}
            onRetryAll={() =>
              m.confirm(
                qx('retryAllConfirm'),
                () => api.post('/api/v1/admin/queues/failed/retry-all'),
                qx('retryAllSuccess'),
              )
            }
            onClearFailed={() => clearFailed(queueFilter || undefined)}
          />
        }
      />
      <K.Modal
        {...K.bindOpen(inspectJob, setInspectJob)}
        className="w-[calc(100%-1.5rem)] max-w-2xl sm:w-[calc(100%-2rem)]"
        title={qx('stackDialogTitle')}
        description={mono(
          `${inspectJob?.queue ?? ''} · ${inspectJob?.job_type || inspectJob?.id || ''}`,
        )}
        footer={
          <>
            {inspectJob && (
              <K.Button
                variant="outline"
                icon={I.RotateCcw}
                onClick={() => {
                  const j = inspectJob;
                  setInspectJob(null);
                  retryOne(j);
                }}
              >
                {qx('retrySingle')}
              </K.Button>
            )}
            <K.Button variant="neutral" onClick={() => setInspectJob(null)}>
              {t('common.close')}
            </K.Button>
          </>
        }
      >
        {inspectJob &&
          (() => {
            const sections: Array<readonly [string, string, string]> = [
              [
                qx('jobException'),
                inspectJob.exception || '—',
                'border-border bg-muted text-destructive',
              ],
              ...(inspectJob.payload !== undefined
                ? [
                    [
                      qx('jobPayload'),
                      typeof inspectJob.payload === 'string'
                        ? inspectJob.payload
                        : JSON.stringify(inspectJob.payload, null, 2),
                      'border-border bg-muted',
                    ] as const,
                  ]
                : []),
            ];
            return (
              <div className="space-y-4">
                {sections.map(([lbl, content, cls]) => (
                  <div key={lbl} className="space-y-2">
                    <K.Label className="type-vercel-mono text-muted-foreground text-box-trim">
                      {lbl}
                    </K.Label>
                    <div
                      className={cn(
                        'max-h-48 overflow-y-auto overscroll-contain rounded-card border p-3',
                        cls,
                      )}
                    >
                      <pre className="type-vercel-code whitespace-pre-wrap break-all">
                        {content}
                      </pre>
                    </div>
                  </div>
                ))}
              </div>
            );
          })()}
      </K.Modal>
    </PageHeader>
  );
}
