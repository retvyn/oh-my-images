import * as React from 'react';
import { FormDialog, type FormFieldSpec } from '@/components/forms';
import { PageHeader } from '@/components/shell/chrome';
import { useDraft } from '@/components/shell/hooks';
import { useApiMutation, useApiQuery, useOptimisticMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { useAdminT } from '@/features/admin/admin-helpers';
import { mono, sub } from '@/features/admin/crud';
import { api } from '@/lib/api';
import { formatBytes, formatDateTime, formatNumber } from '@/lib/format';
import type * as T from '@/lib/types';

type RN = React.ReactNode;

const TIERING_TABLES =
  'photo_details orders order_payments tickets ticket_replies violations reports feedbacks ai_tasks photo_exports admin_exports notifications photo_access_logs audit_logs billing_usage_rollups';
const pascal = (s: string) => s.replace(/(^|_)([a-z])/g, (_, __, c: string) => c.toUpperCase());
export const TIERING_TABLE_KEYS: Record<string, string> = Object.fromEntries(
  TIERING_TABLES.split(' ').map((name) => [name, `table${pascal(name)}`]),
);
export const isInitialEpochWatermark = (
  wm: Pick<T.TieringWatermarkItem, 'cold_before' | 'cold_row_count'>,
) => {
  if (!wm.cold_before) return true;
  const ts = new Date(wm.cold_before).getTime();
  return !Number.isNaN(ts) && ts <= 86_400_000 && wm.cold_row_count === 0;
};

const NUM_CELL = 'text-right text-xs tabular-nums';

export function TieringPage() {
  const { t, tx, i18n } = useAdminT('admin.tieringAdmin');
  const lang = i18n.language;
  const m = useApiMutation(['admin', 'tiering', 'watermarks']);
  const [editing, setEditing] = React.useState<T.TieringWatermarkItem | null>(null);
  const df = useDraft({ days: 90 });
  const [lastRun, setLastRun] = React.useState<T.TieringRunResponse | null>(null);
  const label = (name: string) => (TIERING_TABLE_KEYS[name] ? tx(TIERING_TABLE_KEYS[name]) : name);
  const wmQ = useApiQuery<T.TieringWatermarksResponse>(
    ['admin', 'tiering', 'watermarks'],
    '/api/v1/admin/tiering/watermarks',
  );
  const retMut = useOptimisticMutation<
    T.TieringWatermarksResponse,
    { tableName: string; retentionDays: number }
  >({
    queryKey: ['admin', 'tiering', 'watermarks'],
    successMessage: t('common.savedSuccess'),
    mutationFn: ({ tableName, retentionDays }) =>
      api.put(`/api/v1/admin/tiering/watermarks/${encodeURIComponent(tableName)}`, {
        retention_days: retentionDays,
      }),
    update: (prev, { tableName, retentionDays }) => ({
      ...prev,
      watermarks: prev.watermarks.map((wm) =>
        wm.table_name === tableName ? { ...wm, retention_days: retentionDays } : wm,
      ),
    }),
    onSuccess: () => setEditing(null),
  });
  const data = wmQ.data;
  const flag = (on: boolean | undefined, yes: string, no: string) => (
    <K.Badge variant={on ? 'success' : 'secondary'} className="text-box-trim">
      {tx(on ? yes : no)}
    </K.Badge>
  );
  const muted = (v: RN, cls = 'tabular-nums') =>
    [
      <span key="m" className={cls}>
        {v}
      </span>,
      'text-xs text-muted-foreground',
    ] as const;

  const tierFields: FormFieldSpec[] = [
    {
      name: 'days',
      label: tx('retentionDaysLabel'),
      type: 'number',
      id: 'tiering-days',
      min: 1,
      max: 3650,
      required: true,
    },
  ];

  return (
    <PageHeader
      title={tx('title')}
      actions={
        <>
          <K.RefreshBtn text loading={wmQ.isFetching} onClick={() => void wmQ.refetch()} />
          <K.Button
            size="sm"
            icon={I.Play}
            loading={m.isPending}
            onClick={() =>
              m.fire(
                () => api.post<T.TieringRunResponse>('/api/v1/admin/tiering/run'),
                tx('archiveComplete'),
                (res) => setLastRun(res),
              )
            }
          >
            {tx(m.isPending ? 'runningArchive' : 'runArchiveNow')}
          </K.Button>
        </>
      }
    >
      <K.AsyncBlock q={wmQ} empty={!data} sk={[3, 'h-24 rounded-card']}>
        <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
          {(data
            ? ([
                [
                  tx('pgDuckdbStatus'),
                  I.Database,
                  flag(data.pg_duckdb_available, 'available', 'unavailable'),
                ],
                [
                  tx('ducklakeStatus'),
                  I.Layers,
                  flag(data.ducklake_enabled, 'enabled', 'disabled'),
                ],
                [
                  tx('lakehousePath'),
                  I.Archive,
                  <p key="lp" className="type-vercel-code truncate font-medium text-foreground">
                    {data.lakehouse_path || '—'}
                  </p>,
                ],
              ] as const)
            : []
          ).map(([lbl, Icon, body]) => (
            <K.Card
              key={lbl}
              className="vercel-card stagger-item flex items-center justify-between gap-4 p-4"
            >
              <div className="min-w-0 space-y-2">
                <p className="type-vercel-mono text-muted-foreground text-box-trim">{lbl}</p>
                {body}
              </div>
              <Icon className="h-5 w-5 shrink-0 text-muted-foreground" />
            </K.Card>
          ))}
        </div>
      </K.AsyncBlock>
      {lastRun && (
        <K.AlertBox variant="success" icon={I.CheckCircle2} title={tx('archiveComplete')}>
          <div className="space-y-2">
            <p className="tabular-nums">
              {lastRun.message ||
                tx('runResultSummary', {
                  ensured: lastRun.ensured_partitions ?? 0,
                  archived: lastRun.archived_partitions ?? 0,
                  rows: formatNumber(lastRun.archived_rows ?? 0, lang),
                })}
            </p>
            <div className="flex flex-wrap gap-2 empty:hidden">
              {lastRun.tables?.map((tb) => (
                <K.Badge
                  key={tb.table_name}
                  variant="outline"
                  className="gap-1 tabular-nums text-box-trim"
                >
                  <span className="font-medium">{label(tb.table_name)}</span>
                  {mono(
                    `(${tb.table_name}) : ${tb.archived_partitions ?? 0}p / ${tb.archived_rows ?? 0}r`,
                  )}
                </K.Badge>
              ))}
            </div>
          </div>
        </K.AlertBox>
      )}
      <K.DataCardTable
        loading={wmQ.isLoading}
        rows={data?.watermarks ?? []}
        rowKey={(wm) => wm.table_name}
        empty={t('common.noData')}
        headers={[
          tx('tableName'),
          tx('retentionDays'),
          tx('coldBefore'),
          [tx('coldRowCount'), 'text-right'],
          [tx('coldBytes'), 'text-right'],
          tx('lastArchivedAt'),
          [t('common.actions'), 'text-right'],
        ]}
        cells={(wm) => [
          sub(
            <span className="flex flex-wrap items-center gap-2 text-xs">
              {label(wm.table_name)}
              {flag(wm.ducklake_enabled, 'enabled', 'disabled')}
            </span>,
            <span className="font-mono">{wm.table_name}</span>,
          ),
          [tx('daysUnit', { days: wm.retention_days }), 'text-xs font-medium tabular-nums'],
          isInitialEpochWatermark(wm)
            ? muted(tx('allHotNoArchive'), '')
            : muted(formatDateTime(wm.cold_before, lang)),
          [formatNumber(wm.cold_row_count, lang), NUM_CELL],
          [formatBytes(wm.cold_bytes), NUM_CELL],
          wm.last_archived_at
            ? muted(formatDateTime(wm.last_archived_at, lang))
            : muted(tx('neverArchived'), ''),
          [
            <K.Button
              key="ed"
              variant="outline"
              size="sm"
              icon={I.Settings}
              className="hit-target px-2 text-xs text-box-trim"
              onClick={() => {
                setEditing(wm);
                df.set('days', wm.retention_days);
              }}
            >
              {tx('editRetention')}
            </K.Button>,
            'text-right',
          ],
        ]}
      />
      <FormDialog
        {...K.bindOpen(editing, setEditing)}
        className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
        title={tx('editRetention')}
        description={editing && `${label(editing.table_name)} (${editing.table_name})`}
        busy={retMut.isPending}
        {...df.bind}
        fields={tierFields}
        onSubmit={() => {
          if (!editing) return;
          retMut.mutate({
            tableName: editing.table_name,
            retentionDays: Math.max(1, Math.min(3650, Number(df.v.days) || 1)),
          });
        }}
      />
    </PageHeader>
  );
}
