import type * as React from 'react';
import { useTranslation } from 'react-i18next';
import { useDraft } from '@/components/shell/hooks';
import { useApiMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { formatCurrency, formatDateTime } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

type RN = React.ReactNode;

export function ReportDialog(p: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  endpoint: string;
  targetLabel?: string;
}) {
  const { t } = useTranslation();
  const mut = useApiMutation();
  const f = useDraft({ reason: '' });
  const handleOpenChange = (o: boolean) => {
    if (!o) f.reset();
    p.onOpenChange(o);
  };
  const submit = async () => {
    const reason = f.v.reason.trim();
    if (!reason) return;
    try {
      await mut.post(p.endpoint, { reason }, t('social.reportSubmitted'));
      handleOpenChange(false);
    } catch {
      /* error toast already shown */
    }
  };
  return (
    <K.Modal
      open={p.open}
      onOpenChange={handleOpenChange}
      className="max-w-md"
      icon={<I.Flag className="h-4 w-4 text-destructive" />}
      title={t('social.reportTitle')}
      description={p.targetLabel}
      busy={mut.isPending}
      disabled={!f.v.reason.trim()}
      submitLabel={t('common.submit')}
      onSubmit={() => void submit()}
    >
      <K.TextField
        multiline
        id="report-reason"
        label={t('social.reportReason')}
        required
        rows={4}
        value={f.v.reason}
        onValue={(v) => f.set('reason', v)}
      />
    </K.Modal>
  );
}

export function OrderDetailSheet(p: {
  open: boolean;
  onClose: () => void;
  titleId?: string | null;
  loading?: boolean;
  order?: T.OrderItem;
  rows: ReadonlyArray<K.DlRow>;
  showGateway?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const cur = p.order?.currency ?? 'CNY';
  return (
    <K.Modal
      side="right"
      open={p.open}
      onOpenChange={(o) => !o && p.onClose()}
      title={t('billing.orderDetail')}
      description={K.mono(p.order?.trade_no || p.titleId)}
      className="w-full max-w-lg"
    >
      {p.loading ? (
        <K.Skeleton className="h-44 w-full" />
      ) : (
        p.order && (
          <div className="space-y-5 text-xs">
            <K.DlList rows={p.rows} />
            <div className="space-y-2">
              <p className="font-semibold">{t('billing.paymentAttempts')}</p>
              {!(p.order.payments ?? []).length ? (
                <p className="text-muted-foreground">{t('common.noData')}</p>
              ) : (
                <div className="divide-y divide-border rounded-md border border-border bg-subtle/50">
                  {(p.order.payments ?? []).map((a) => (
                    <div key={a.id} className="space-y-1 px-3 py-3">
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-1">
                          <span className="truncate font-mono font-medium">{a.payment_no}</span>
                          <K.CopyButton
                            value={a.payment_no}
                            description={a.payment_no}
                            iconClassName="h-3 w-3 shrink-0"
                            className="h-6 w-6 shrink-0 [&_svg]:size-3"
                          />
                        </div>
                        <K.Badge variant={a.status === 'succeeded' ? 'success' : 'secondary'}>
                          {a.status}
                        </K.Badge>
                      </div>
                      <p className="text-muted-foreground tabular-nums">
                        {a.channel} · {formatCurrency(a.expected_cents, cur, i18n.language)}
                        {p.showGateway && a.actual_cents != null
                          ? ` · ${t('billing.actualAmount', { amount: formatCurrency(a.actual_cents, cur, i18n.language) })}`
                          : ` · ${formatDateTime(a.created_at, i18n.language)}`}
                      </p>
                      {p.showGateway && a.gateway_trade_no && (
                        <div className="flex items-center gap-1 font-mono text-muted-foreground">
                          <span className="truncate">
                            {t('billing.gatewayNo')}: {a.gateway_trade_no}
                          </span>
                          <K.CopyButton
                            value={a.gateway_trade_no}
                            description={a.gateway_trade_no}
                            iconClassName="h-3 w-3 shrink-0"
                            className="h-6 w-6 shrink-0 [&_svg]:size-3"
                          />
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        )
      )}
    </K.Modal>
  );
}

export function TicketMessages({
  ticket,
  includeRoot,
}: {
  ticket: T.TicketItem;
  includeRoot?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const items = [
    ...(includeRoot
      ? [
          {
            id: '__root__',
            is_admin: false,
            tag: ticket.username || t('tickets.userTag'),
            user: '',
            at: ticket.created_at,
            content: ticket.content,
          },
        ]
      : []),
    ...(ticket.replies ?? []).map((r) => ({
      id: r.id,
      is_admin: r.is_admin,
      tag: t(r.is_admin ? 'tickets.adminTag' : 'tickets.userTag'),
      user: r.username || '',
      at: r.created_at,
      content: r.content,
    })),
  ];
  if (!items.length) return null;
  return (
    <div className="divide-y divide-border overflow-hidden rounded-card border border-border bg-card">
      {items.map((m) => (
        <div key={m.id} className={cn('px-4 py-4 text-sm', m.is_admin ? 'bg-subtle' : 'bg-card')}>
          <div className="mb-2 flex items-center justify-between gap-2 text-xs">
            <div className="flex items-center gap-2">
              <K.Badge variant={m.is_admin ? 'default' : 'secondary'}>{m.tag}</K.Badge>
              {m.user && !includeRoot && <span className="font-medium">{m.user}</span>}
            </div>
            <span className="text-muted-foreground tabular-nums">
              {formatDateTime(m.at, i18n.language)}
            </span>
          </div>
          <p className="whitespace-pre-wrap leading-relaxed">{m.content}</p>
        </div>
      ))}
    </div>
  );
}

export function TicketReplyForm(p: {
  value: string;
  onChange: (v: string) => void;
  busy: boolean;
  rows?: number;
  onSubmit: () => void;
  leftAction?: RN;
  className?: string;
}) {
  const { t } = useTranslation();
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (p.value.trim()) p.onSubmit();
      }}
      className={cn('space-y-3', p.className)}
    >
      <K.Textarea
        rows={p.rows ?? 3}
        required
        disabled={p.busy}
        value={p.value}
        onChange={(e) => p.onChange(e.target.value)}
      />
      <div
        className={cn('flex items-center gap-2', p.leftAction ? 'justify-between' : 'justify-end')}
      >
        {p.leftAction}
        <K.Button type="submit" size="sm" icon={I.Send} loading={p.busy} disabled={!p.value.trim()}>
          {t('tickets.sendReply')}
        </K.Button>
      </div>
    </form>
  );
}
