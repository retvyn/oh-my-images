import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { StatBar } from '@/components/media';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import { useApiMutation, useApiQuery, useOptimisticMutation } from '@/components/shell/queries';
import { enumBadge, ORDER_STATUS, TICKET_STATUS } from '@/components/shell/status';
import { OrderDetailSheet, TicketMessages, TicketReplyForm } from '@/components/support-blocks';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  arr,
  idempOpt,
  numOr,
  patchPagedItem,
  useAdminT,
  useOptimisticPagedDelete,
} from '@/features/admin/admin-helpers';
import {
  act,
  DANGER,
  delAct,
  editAct,
  fEn,
  mkCols,
  mono,
  Repeater,
  str,
  sub,
  toIsoOrNull,
  useAdminGroupsPicker,
  when,
} from '@/features/admin/crud';
import { api, fetchList } from '@/lib/api';
import { formatBytes, formatCurrency } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn, toggleArrayItem, toLocalDateTimeInput } from '@/lib/utils';

type Tier = {
  id?: string;
  name: string;
  durationDays: string;
  priceMajor: string;
  currency: string;
};
const CURR_OPTS: K.OptInput[] = ['CNY', 'USD', 'EUR'].map((c) => [c, c]);
const tier = (name: string, durationDays: string, priceMajor: string): Tier => ({
  name,
  durationDays,
  priceMajor,
  currency: 'CNY',
});

type PlanDraft = {
  type: 'group' | 'capacity';
  name: string;
  intro: string;
  features: string[];
  sort_order: number;
  is_renewable: boolean;
  is_enabled: boolean;
  capacity_bytes: number;
  group_ids: string[];
  prices: Tier[];
};

const planToDraft = (p: T.PlanItem | null, defaultTierName = 'Monthly'): PlanDraft => ({
  type: p?.type ?? 'group',
  name: p?.name ?? '',
  intro: p?.intro ?? '',
  features: Array.isArray(p?.features) ? p.features.map(String) : [],
  sort_order: p?.sort_order ?? 0,
  is_renewable: p ? Boolean(p.is_renewable) : true,
  is_enabled: p ? Boolean(p.is_enabled) : true,
  capacity_bytes: p?.capacity_bytes ?? 10 * 1024 ** 3,
  group_ids: arr(p?.group_ids),
  prices: p?.prices?.length
    ? p.prices.map((x) => ({
        ...tier(
          x.name,
          x.duration_days ? String(x.duration_days) : '',
          (x.price_cents / 100).toFixed(2),
        ),
        id: x.id,
        currency: x.currency || 'CNY',
      }))
    : [tier(defaultTierName, '30', '19.90')],
});

export function PlansPage() {
  const { t, tx, i18n } = useAdminT('admin.plansAdmin');
  const m = useApiMutation(['admin', 'plans']);
  const delMut = useOptimisticPagedDelete<T.PlanItem>(['admin', 'plans'], '/api/v1/admin/plans', {
    successMessage: t('common.deletedSuccess'),
  });
  const C = mkCols<T.PlanItem>(t, i18n.language);
  const mod = useEntityModal<T.PlanItem, PlanDraft>((p) =>
    planToDraft(p, tx('defaultTierMonthly')),
  );
  const groupsQ = useAdminGroupsPicker(mod.open, (gs) =>
    gs.map((g) => ({ id: g.id, label: g.name })),
  );
  const f = mod.draft.v;

  const fields: FormFieldSpec[] = [
    {
      name: 'type',
      label: tx('type'),
      type: 'select',
      disabled: Boolean(mod.editing),
      options: [
        ['group', tx('typeGroup')],
        ['capacity', tx('typeCapacity')],
      ],
    },
    { name: 'name', label: tx('name'), type: 'text', required: true },
    { name: 'intro', label: tx('intro'), type: 'text' },
    { name: 'sort_order', label: tx('sortOrder'), type: 'number' },
    { name: 'is_renewable', label: tx('isRenewable'), type: 'switch' },
    { name: 'is_enabled', label: t('common.enabled'), type: 'switch' },
    { name: 'features', label: tx('features'), type: 'tags', span: true },
    ...when<FormFieldSpec>(f.type === 'capacity', {
      name: 'capacity_bytes',
      label: tx('grantCapacity'),
      type: 'capacity',
      span: true,
    }),
  ];

  const save = () => {
    const name = str(f.name);
    const prices = f.prices ?? [];
    if (!name || !prices.length) return;
    const body = {
      type: f.type || 'group',
      name,
      intro: str(f.intro),
      features: arr(f.features).map(str).filter(Boolean),
      sort_order: numOr(f.sort_order, 0),
      is_renewable: Boolean(f.is_renewable),
      is_enabled: Boolean(f.is_enabled),
      group_ids: f.type === 'group' ? arr(f.group_ids) : [],
      capacity_bytes: f.type === 'capacity' ? numOr(f.capacity_bytes, 10 * 1024 ** 3) : undefined,
      prices: prices.map((tr) => ({
        id: tr.id,
        name: tr.name.trim() || tx('defaultTierStandard'),
        duration_days: tr.durationDays.trim()
          ? Math.max(1, Number.parseInt(tr.durationDays, 10) || 1)
          : null,
        price_cents: Math.max(0, Math.round((Number.parseFloat(tr.priceMajor) || 0) * 100)),
        currency: tr.currency || 'CNY',
      })),
    };
    const editing = mod.editing;
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(`/api/v1/admin/plans/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v1/admin/plans', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  const groupItems = groupsQ.data ?? [];

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.PlanItem>
        queryKey={['admin', 'plans']}
        endpoint="/api/v1/admin/plans"
        getRowId={(r) => r.id}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createPlan')}
          </K.Button>
        }
        columns={[
          C.sub('name', tx('name'), 'intro'),
          C.col('type', tx('type'), (p) =>
            p.type === 'group' ? (
              <K.Badge variant="default" className="text-box-trim">
                {tx('typeGroup')}
              </K.Badge>
            ) : (
              <K.Badge variant="info" className="tabular-nums text-box-trim">
                {`${tx('typeCapacity')} (${formatBytes(p.capacity_bytes ?? 0)})`}
              </K.Badge>
            ),
          ),
          C.custom('prices', tx('priceTiers'), (p) => (
            <div className="flex flex-wrap gap-1">
              {(p.prices ?? []).map((pr) => (
                <K.Badge
                  key={
                    pr.id ||
                    `${pr.name}-${pr.duration_days ?? 'perm'}-${pr.price_cents}-${pr.currency}`
                  }
                  variant="secondary"
                  className="tabular-nums text-box-trim"
                >
                  {pr.name}: {formatCurrency(pr.price_cents, pr.currency, i18n.language)}
                </K.Badge>
              ))}
            </div>
          )),
          C.on(),
          C.col('sort_order', tx('sortOrder'), (p) => (
            <span className="text-xs tabular-nums text-muted-foreground">{p.sort_order}</span>
          )),
          C.acts((p) => [
            editAct(t, () => mod.openFor(p)),
            delAct(t, () => delMut.confirmOne(p.id, tx('deleteConfirm', { name: p.name }))),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-2xl sm:w-[calc(100%-2rem)]"
        title={tx(mod.editing ? 'editPlan' : 'createPlan')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid idPrefix="plan-" cols={2} fields={fields} {...mod.draft.bind} />
        {f.type === 'group' && groupItems.length > 0 && (
          <K.Field label={tx('boundGroups')}>
            <K.CheckGrid
              prefix="pg"
              selected={arr(f.group_ids)}
              items={groupItems}
              onToggle={(id) => mod.draft.set('group_ids', toggleArrayItem(arr(f.group_ids), id))}
            />
          </K.Field>
        )}
        <Repeater<Tier>
          label={tx('priceTiers')}
          add={tx('addTier')}
          items={f.prices ?? []}
          set={(prices) => mod.draft.set('prices', prices)}
          blank={tier('', '365', '99.00')}
          min={1}
          className="pt-2"
          rowCls="stagger-item grid grid-cols-1 gap-2 rounded-card border border-border bg-subtle p-3 sm:grid-cols-12 sm:items-center"
          delCls="hit-target justify-self-end sm:justify-self-auto"
          row={(tr, patch) => (
            <>
              {(
                [
                  ['name', tx('tierName'), 'sm:col-span-4', { required: true }],
                  [
                    'durationDays',
                    tx('durationDays'),
                    'tabular-nums sm:col-span-3',
                    { type: 'number', min: 1 },
                  ],
                  [
                    'priceMajor',
                    tx('priceAmount'),
                    'tabular-nums sm:col-span-2',
                    { type: 'number', min: 0, step: '0.01', required: true },
                  ],
                ] as const
              ).map(([k, ph, cls, x]) => (
                <K.Input
                  key={k}
                  {...x}
                  placeholder={ph}
                  value={tr[k]}
                  onChange={(e) => patch({ [k]: e.target.value })}
                  className={cn('h-10 text-xs sm:h-8', cls)}
                />
              ))}
              <div className="sm:col-span-2">
                <K.SelectField
                  value={tr.currency}
                  onChange={(v) => patch({ currency: v })}
                  options={CURR_OPTS}
                  aria-label={tx('currency')}
                  className="h-10 text-xs sm:h-8"
                />
              </div>
            </>
          )}
        />
      </K.Modal>
    </PageHeader>
  );
}

type CouponDraft = {
  code: string;
  discount_type: 'fixed' | 'percent';
  val: string;
  max_uses: string | number;
  valid_from: string;
  valid_until: string;
  is_enabled: boolean;
  applicable_plans: string[];
};

const couponToDraft = (c: T.CouponItem | null): CouponDraft => ({
  code: c?.code ?? '',
  discount_type: c?.discount_type ?? 'percent',
  val: !c
    ? '10'
    : c.discount_type === 'fixed'
      ? (c.discount_value / 100).toFixed(2)
      : String(c.discount_value),
  max_uses: c?.max_uses ?? '',
  valid_from: toLocalDateTimeInput(c?.valid_from),
  valid_until: toLocalDateTimeInput(c?.valid_until),
  is_enabled: c ? Boolean(c.is_enabled) : true,
  applicable_plans: arr(c?.applicable_plans),
});

export function CouponsPage() {
  const { t, tx, i18n } = useAdminT('admin.couponsAdmin');
  const m = useApiMutation(['admin', 'coupons']);
  const delMut = useOptimisticPagedDelete<T.CouponItem>(
    ['admin', 'coupons'],
    '/api/v1/admin/coupons',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.CouponItem>(t, i18n.language);
  const mod = useEntityModal<T.CouponItem, CouponDraft>(couponToDraft);
  const plansQ = useQuery({
    queryKey: ['admin', 'plans', 'all'],
    enabled: mod.open,
    staleTime: 60_000,
    queryFn: ({ signal }) =>
      fetchList<T.PlanItem>('/api/v1/admin/plans', { per_page: 100 }, signal),
    select: (ps) => ps.map((pl) => ({ id: pl.id, label: pl.name })),
  });
  const f = mod.draft.v;
  const pct = f.discount_type === 'percent';

  const fields: FormFieldSpec[] = [
    { name: 'code', label: tx('code'), type: 'text', required: true, mono: true },
    {
      name: 'discount_type',
      label: tx('discountType'),
      type: 'select',
      options: [
        ['percent', tx('typePercent')],
        ['fixed', tx('typeFixed')],
      ],
    },
    {
      name: 'val',
      label: tx('discountValue'),
      type: 'number',
      required: true,
      min: pct ? 1 : 0.01,
      max: pct ? 99 : undefined,
      step: pct ? 1 : 0.01,
    },
    { name: 'max_uses', label: tx('maxUses'), type: 'number', min: 1 },
    { name: 'valid_from', label: tx('validFrom'), type: 'datetime-local' },
    { name: 'valid_until', label: tx('validUntil'), type: 'datetime-local' },
    { name: 'is_enabled', label: t('common.enabled'), type: 'switch', span: true },
  ];

  const save = () => {
    const code = str(f.code).toUpperCase();
    if (!code) return;
    const discount_type = f.discount_type === 'fixed' ? 'fixed' : 'percent';
    const num = Number.parseFloat(String(f.val ?? '0')) || 0;
    const discount_value = Math.max(
      1,
      discount_type === 'fixed' ? Math.round(num * 100) : Math.min(99, Math.round(num)),
    );
    const rawMax = f.max_uses;
    const parsedMax = rawMax === '' || rawMax == null ? null : Number(rawMax);
    const max_uses =
      parsedMax !== null && Number.isFinite(parsedMax) ? Math.max(1, Math.round(parsedMax)) : null;
    const body = {
      code,
      discount_type,
      discount_value,
      max_uses,
      valid_from: toIsoOrNull(f.valid_from),
      valid_until: toIsoOrNull(f.valid_until),
      is_enabled: Boolean(f.is_enabled),
      applicable_plans: arr(f.applicable_plans),
    };
    const editing = mod.editing;
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(`/api/v1/admin/coupons/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v1/admin/coupons', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  const planItems = plansQ.data ?? [];

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.CouponItem>
        queryKey={['admin', 'coupons']}
        endpoint="/api/v1/admin/coupons"
        getRowId={(r) => r.id}
        exportResourceType="coupons"
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createCoupon')}
          </K.Button>
        }
        columns={[
          C.col('code', tx('code'), (c) => (
            <div className="flex items-center gap-2">
              <code className="rounded-inset-1 border border-border bg-muted px-2 py-1 font-mono text-xs font-medium tabular-nums text-box-trim">
                {c.code}
              </code>
              <K.CopyButton
                value={c.code}
                label={t('common.copy')}
                iconClassName="h-3 w-3 shrink-0"
                className="hit-target shrink-0"
              />
            </div>
          )),
          C.col('discount_value', tx('discountType'), (c) => (
            <K.Badge variant="info" className="tabular-nums text-box-trim">
              {c.discount_type === 'percent'
                ? `-${c.discount_value}%`
                : `-${formatCurrency(c.discount_value, 'CNY', i18n.language)}`}
            </K.Badge>
          )),
          C.col('used_count', tx('usage'), (c) => (
            <StatBar
              className="w-28"
              left={`${c.used_count} / ${c.max_uses ?? '∞'}`}
              pct={c.max_uses ? Math.round((c.used_count / c.max_uses) * 100) : null}
            />
          )),
          C.perm('valid_until', tx('validUntil')),
          C.on(),
          C.acts((c) => [
            editAct(t, () => mod.openFor(c)),
            delAct(t, () => delMut.confirmOne(c.id, tx('deleteConfirm', { code: c.code }))),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-lg sm:w-[calc(100%-2rem)]"
        title={tx(mod.editing ? 'editCoupon' : 'createCoupon')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid idPrefix="cpn-" cols={2} fields={fields} {...mod.draft.bind} />
        {planItems.length > 0 && (
          <K.Field label={tx('applicablePlans')}>
            <K.CheckGrid
              prefix="cp"
              selected={arr(f.applicable_plans)}
              items={planItems}
              onToggle={(id) =>
                mod.draft.set('applicable_plans', toggleArrayItem(arr(f.applicable_plans), id))
              }
            />
          </K.Field>
        )}
      </K.Modal>
    </PageHeader>
  );
}

export function OrdersPage() {
  const { t, tx, i18n } = useAdminT('admin.ordersAdmin');
  const m = useApiMutation(['admin', 'orders']);
  const C = mkCols<T.OrderItem>(t, i18n.language);
  const [inspectId, setInspectId] = React.useState<string | null>(null);
  const detailQ = useApiQuery<T.OrderItem>(
    ['admin', 'order', inspectId],
    `/api/v1/admin/orders/${inspectId}`,
    { enabled: Boolean(inspectId) },
  );

  const upd = (o: T.OrderItem, status: 'refunded' | 'cancelled') => {
    const req = ({ idempotencyKey }: { idempotencyKey?: string }) =>
      api.put(`/api/v1/admin/orders/${o.id}`, { status }, idempOpt(idempotencyKey));
    const invOrder = () => void m.qc.invalidateQueries({ queryKey: ['admin', 'order', o.id] });
    if (status === 'refunded') {
      m.confirm(
        tx('confirmRefund', { tradeNo: o.trade_no }),
        req,
        t('common.savedSuccess'),
        invOrder,
        { idempotencyKey: true },
      );
      return;
    }
    m.fire(req, t('common.savedSuccess'), invOrder, { idempotencyKey: true });
  };

  const money = (c: number, o: T.OrderItem) => formatCurrency(c, o.currency, i18n.language);
  const d = detailQ.data;

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.OrderItem>
        queryKey={['admin', 'orders']}
        endpoint="/api/v1/admin/orders"
        getRowId={(r) => r.id}
        exportResourceType="orders"
        filters={[fEn('status', t('common.status'), ORDER_STATUS, t)]}
        columns={[
          C.col('trade_no', t('billing.tradeNo'), (o) => (
            <button
              type="button"
              onClick={() => setInspectId(o.id)}
              className="hit-target text-box-trim inline-flex items-center font-mono text-xs font-medium tabular-nums transition-[color,transform] duration-150 ease-snappy hover:underline active:scale-[0.98]"
            >
              {o.trade_no}
            </button>
          )),
          C.col('username', tx('user'), (o) =>
            o.username ? (
              <span className="text-xs">{o.username}</span>
            ) : (
              mono(o.user_id.slice(0, 8), 'text-muted-foreground')
            ),
          ),
          C.col('plan_name', t('billing.plan'), (o) =>
            sub(
              o.plan_name || mono(o.plan_id.slice(0, 8), 'text-muted-foreground'),
              o.price_name,
              'text-xs',
            ),
          ),
          C.col('payable_cents', t('billing.payable'), (o) => (
            <div className="tabular-nums [&_p+p]:text-success">
              {sub(
                money(o.payable_cents, o),
                o.discount_cents > 0 && `-${money(o.discount_cents, o)}`,
              )}
            </div>
          )),
          C.en('status', ORDER_STATUS),
          C.dt('created_at'),
          C.acts((o) => [
            act(t('billing.orderDetail'), I.Eye, () => setInspectId(o.id)),
            ...when(
              o.status === 'pending',
              act(tx('markCancelled'), I.XCircle, () => upd(o, 'cancelled')),
            ),
            ...when(
              o.status === 'paid',
              act(tx('markRefunded'), I.RotateCcw, () => upd(o, 'refunded'), DANGER),
            ),
          ]),
        ]}
      />
      <OrderDetailSheet
        open={Boolean(inspectId)}
        onClose={() => setInspectId(null)}
        titleId={inspectId}
        loading={detailQ.isLoading}
        order={d}
        showGateway
        rows={
          d
            ? [
                [
                  tx('user'),
                  d.username || d.user_id,
                  d.username ? 'font-medium' : 'font-mono tabular-nums',
                ],
                [t('billing.plan'), d.plan_name, 'font-medium'],
                [
                  t('billing.payable'),
                  formatCurrency(d.payable_cents, d.currency, i18n.language),
                  'font-medium tabular-nums',
                ],
                [t('common.status'), enumBadge(ORDER_STATUS, d.status, t)],
              ]
            : []
        }
      />
    </PageHeader>
  );
}

export function TicketsPage() {
  const { t, tx, i18n } = useAdminT('admin.ticketsAdmin');
  const m = useApiMutation(['admin', 'tickets']);
  const closeMut = useOptimisticMutation<unknown, string>({
    queryKey: ['admin', 'tickets'],
    invalidateKeys: [['admin', 'ticket']],
    idempotencyKey: true,
    successMessage: t('common.savedSuccess'),
    mutationFn: (no, { idempotencyKey }) =>
      api.put(`/api/v1/admin/tickets/${no}/close`, undefined, idempOpt(idempotencyKey)),
    update: (prev, no) =>
      patchPagedItem<T.TicketItem>(prev, (it) => it.issue_no === no, { status: 'closed' }),
  });
  const C = mkCols<T.TicketItem>(t, i18n.language);
  const [issueNo, setIssueNo] = React.useState<string | null>(null);
  const [reply, setReply] = React.useState('');
  const threadQ = useApiQuery<T.TicketItem>(
    ['admin', 'ticket', issueNo],
    `/api/v1/admin/tickets/${issueNo}`,
    { enabled: Boolean(issueNo) },
  );

  const active = threadQ.data;
  const url = `/api/v1/admin/tickets/${issueNo}`;

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.TicketItem>
        queryKey={['admin', 'tickets']}
        endpoint="/api/v1/admin/tickets"
        getRowId={(r) => r.id}
        exportResourceType="tickets"
        filters={[fEn('status', t('common.status'), TICKET_STATUS, t)]}
        columns={[
          C.mono('issue_no', t('tickets.issueNo'), 'font-medium'),
          C.col('subject', t('tickets.subject'), (r) => (
            <button
              type="button"
              onClick={() => setIssueNo(r.issue_no)}
              className="hit-target text-box-trim inline-flex items-center text-left font-medium transition-[color,transform] duration-150 ease-snappy hover:underline active:scale-[0.98]"
            >
              {r.subject}
            </button>
          )),
          C.col('username', t('admin.ordersAdmin.user'), (r) =>
            r.username ? (
              <span className="text-xs">{r.username}</span>
            ) : (
              mono(r.user_id.slice(0, 8), 'text-muted-foreground')
            ),
          ),
          C.en('status', TICKET_STATUS),
          C.dt('created_at'),
          C.right((r) => (
            <K.Button
              variant="outline"
              size="sm"
              icon={I.MessageSquare}
              className="hit-target px-2 text-xs text-box-trim"
              onClick={() => setIssueNo(r.issue_no)}
            >
              {tx('openThread')}
            </K.Button>
          )),
        ]}
      />
      <K.Modal
        side="right"
        open={Boolean(issueNo)}
        onOpenChange={(o) => {
          if (!o) {
            setIssueNo(null);
            setReply('');
          }
        }}
        title={active?.subject || issueNo}
        description={mono(issueNo)}
        className="w-full max-w-xl"
        bodyClassName="pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)]"
      >
        {threadQ.isLoading ? (
          <K.Skeleton className="h-56 w-full" />
        ) : (
          active && (
            <>
              <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain pr-2">
                <div className="py-2">
                  <TicketMessages ticket={active} includeRoot />
                </div>
              </div>
              {active.status !== 'closed' && (
                <TicketReplyForm
                  className="border-t border-border pt-4"
                  value={reply}
                  onChange={setReply}
                  busy={m.isPending}
                  onSubmit={() =>
                    m.fire(
                      ({ idempotencyKey }) =>
                        api.post(
                          `${url}/reply`,
                          { content: reply.trim() },
                          idempOpt(idempotencyKey),
                        ),
                      t('common.savedSuccess'),
                      () => setReply(''),
                      { invalidateKeys: [['admin', 'ticket', issueNo]], idempotencyKey: true },
                    )
                  }
                  leftAction={
                    <K.Button
                      variant="outline"
                      size="sm"
                      icon={I.CheckCircle2}
                      loading={closeMut.isPending}
                      onClick={() => {
                        if (issueNo && window.confirm(t('tickets.closeConfirm'))) {
                          closeMut.mutate(issueNo);
                        }
                      }}
                    >
                      {t('tickets.closeTicket')}
                    </K.Button>
                  }
                />
              )}
            </>
          )
        )}
      </K.Modal>
    </PageHeader>
  );
}
