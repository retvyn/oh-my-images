import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router';
import { LoginGateCard, PageHeader } from '@/components/shell/chrome';
import {
  createIdempotencyKey,
  PLANS_QUERY_KEY,
  useApiMutation,
  useApiQuery,
  useCurrentUser,
  usePagedList,
} from '@/components/shell/queries';
import { enumBadge, enumOpts, ORDER_STATUS } from '@/components/shell/status';
import { OrderDetailSheet } from '@/components/support-blocks';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { formatBytes, formatCurrency } from '@/lib/format';
import { PayInitResponseSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';
import { dtCell, type ScopedT, scopeT, submitGatewayFormHtml } from './user-helpers';

const selectChannels = (d: T.PlansCatalogResponse) => d.payment_channels;

function withUniqueKeys(prefix: string, items: readonly string[]): Array<[string, string]> {
  const seen = new Map<string, number>();
  return items.map((item) => {
    const n = (seen.get(item) ?? 0) + 1;
    seen.set(item, n);
    return [`${prefix}:${item}:${n}`, item];
  });
}

function usePayFlow(onPaid: () => void) {
  const { t } = useTranslation();
  const [driverId, setDriverId] = React.useState('');
  const [payRes, setPayRes] = React.useState<T.PayInitResponse | null>(null);
  const reset = (defDriver = '') => {
    setPayRes(null);
    setDriverId(defDriver);
  };
  // Callers wrap initPay inside useApiMutation(['user', 'orders'], ...) to invalidate once.
  const initPay = async (tradeNo: string, id = driverId, idempotencyKey?: string) => {
    const r = await api.post<T.PayInitResponse>(
      `/api/v2/user/orders/${tradeNo}/pay`,
      {
        driver_id: id,
        return_url: `${window.location.origin}/user/orders`,
      },
      { schema: PayInitResponseSchema, idempotencyKey: idempotencyKey || createIdempotencyKey() },
    );
    if (r.status === 'paid') {
      K.toast({ variant: 'success', title: t('billing.orderPaidInstant') });
      onPaid();
    } else setPayRes(r);
  };
  return { driverId, setDriverId, payRes, setPayRes, reset, initPay };
}

function priceRows(
  p: { amount_cents: number; discount_cents: number; payable_cents: number },
  currency: string,
  lang: string,
  bx: ScopedT,
  showZero = false,
): K.DlRow[] {
  const f = (c: number) => formatCurrency(c, currency, lang);
  const rows: K.DlRow[] = [[bx('subtotal'), f(p.amount_cents), 'tabular-nums']];
  if (showZero || p.discount_cents > 0) {
    rows.push([bx('discount'), `-${f(p.discount_cents)}`, 'tabular-nums text-success']);
  }
  rows.push([bx('payable'), f(p.payable_cents), 'font-medium tabular-nums']);
  return rows;
}

function OrderPayModal(p: {
  open: boolean;
  onClose: () => void;
  title: string;
  description?: string;
  icon?: K.IconLike;
  pay: ReturnType<typeof usePayFlow>;
  selectedDriverId?: string;
  doneCloseLabel: string;
  onDoneClose: () => void;
  channels: T.PaymentChannelPublic[];
  showChannels?: boolean;
  showProvider?: boolean;
  busy: boolean;
  submitDisabled: boolean;
  submitLabel: string;
  onSubmit: () => void;
  top?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const bx = scopeT(t, 'billing');
  const res = p.pay.payRes;
  const activeDriverId = p.selectedDriverId ?? p.pay.driverId;
  return (
    <K.Modal
      open={p.open}
      onOpenChange={(o) => !o && p.onClose()}
      className="max-w-md"
      icon={p.icon}
      title={p.title}
      description={p.description}
    >
      {res ? (
        <div className="space-y-4">
          <K.DlList
            className="bg-subtle"
            rows={[
              [bx('paymentNo'), res.payment_no, 'font-mono font-medium tabular-nums'],
              [
                bx('paymentChannel'),
                <K.Badge key="ch" variant="outline" className="text-xs">
                  {res.channel}
                </K.Badge>,
              ],
            ]}
          />
          {res.status === 'initiated' && res.action_type === 'qr_code' && (
            <div className="rounded-inset-2 border border-border bg-subtle p-4">
              <K.CopyInput value={res.qr_code} />
            </div>
          )}
          {res.status === 'initiated' &&
            (res.action_type === 'redirect' || res.action_type === 'qr_code') &&
            res.pay_url &&
            isSafeUrl(res.pay_url) && (
              <a
                href={res.pay_url}
                target="_blank"
                rel="noopener noreferrer"
                className={K.btnClass('default', 'default', 'w-full')}
              >
                <I.ExternalLink className="h-4 w-4 shrink-0" />
                {bx('proceedGateway')}
              </a>
            )}
          {res.status === 'initiated' && res.action_type === 'form_html' && (
            <K.Button
              icon={I.ExternalLink}
              className="w-full"
              onClick={() => submitGatewayFormHtml(res.form_html)}
            >
              {bx('proceedGateway')}
            </K.Button>
          )}
          <div className="flex justify-end">
            <K.Button variant="outline" onClick={p.onDoneClose}>
              {p.doneCloseLabel}
            </K.Button>
          </div>
        </div>
      ) : (
        <div className="space-y-4">
          {p.top}
          {(p.showChannels ?? true) && (
            <K.Field label={p.showProvider ? bx('paymentChannel') : undefined}>
              {!p.channels.length ? (
                <p className="text-xs text-destructive">{bx('noPaymentChannels')}</p>
              ) : (
                <div className="grid grid-cols-2 gap-2 gap-bridge-row">
                  {p.channels.map((ch) => (
                    <button
                      key={ch.driver_id}
                      type="button"
                      onClick={() => p.pay.setDriverId(ch.driver_id)}
                      className={cn(
                        'hit-target text-box-trim flex min-h-10 items-center justify-between rounded-md border px-3 py-2 text-left text-xs font-medium transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98]',
                        activeDriverId === ch.driver_id
                          ? 'border-border-strong bg-muted text-foreground'
                          : 'border-border bg-transparent text-muted-foreground hover:border-border-strong hover:text-foreground',
                      )}
                    >
                      <span className="truncate">{ch.name}</span>
                      {p.showProvider && (
                        <K.Badge variant="outline" className="ml-1 text-xs">
                          {ch.provider}
                        </K.Badge>
                      )}
                    </button>
                  ))}
                </div>
              )}
            </K.Field>
          )}
          <div className="flex justify-end gap-2 gap-bridge-row">
            <K.Button variant="outline" onClick={p.onClose}>
              {t('common.cancel')}
            </K.Button>
            <K.Button loading={p.busy} disabled={p.submitDisabled} onClick={p.onSubmit}>
              {p.submitLabel}
            </K.Button>
          </div>
        </div>
      )}
    </K.Modal>
  );
}

export function PlansPage() {
  const { t, i18n } = useTranslation();
  const bx = scopeT(t, 'billing');
  const navigate = useNavigate();
  const user = useCurrentUser();
  const m = useApiMutation(['user', 'orders'], ['user', 'profile']);
  const prevMut = useApiMutation();
  const catQ = useApiQuery<T.PlansCatalogResponse>(PLANS_QUERY_KEY, '/api/v2/plans', {
    enabled: Boolean(user),
  });
  const [plans, channels] = [catQ.data?.plans ?? [], catQ.data?.payment_channels ?? []];
  const [tierByPlan, setTierByPlan] = React.useState<Record<string, string>>({});
  const [target, setTarget] = React.useState<{ plan: T.PlanItem; price: T.PlanPriceItem } | null>(
    null,
  );
  const [coupon, setCoupon] = React.useState('');
  const [preview, setPreview] = React.useState<T.OrderPreviewResponse | null>(null);
  const pay = usePayFlow(() => {
    setTarget(null);
    void navigate('/user/orders');
  });

  if (!user)
    return (
      <div className="space-y-6">
        <PageHeader title={bx('plansTitle')} />
        <LoginGateCard
          title={bx('loginToViewTitle')}
          btnLabel={bx('loginToViewBtn')}
          from="/plans"
          btnIcon={I.LogIn}
        />
      </div>
    );

  const openCheckout = (plan: T.PlanItem, price: T.PlanPriceItem) => {
    setTarget({ plan, price });
    setCoupon('');
    pay.reset(channels[0]?.driver_id ?? '');
    setPreview({
      amount_cents: price.price_cents,
      discount_cents: 0,
      payable_cents: price.price_cents,
      currency: price.currency || 'CNY',
    });
  };
  const [groupPlans, capPlans] = [
    plans.filter((p) => p.type === 'group'),
    plans.filter((p) => p.type === 'capacity'),
  ];
  const payable = preview?.payable_cents ?? target?.price.price_cents ?? 0;
  const currency = preview?.currency ?? target?.price.currency ?? 'CNY';
  const activeDriverId = pay.driverId || channels[0]?.driver_id || '';

  const renderGrid = (list: T.PlanItem[]) =>
    !list.length ? (
      <K.EmptyState title={t('common.noData')} />
    ) : (
      <div className="grid grid-cols-1 gap-5 md:grid-cols-2 lg:grid-cols-3">
        {list.map((pl) => {
          const tiers = pl.prices ?? [];
          const active =
            tiers.find((x) => x.id === (tierByPlan[pl.id] ?? tiers[0]?.id)) ?? tiers[0];
          return (
            <K.Box
              key={pl.id}
              className="stagger-item flex flex-col"
              title={pl.name}
              desc={pl.intro}
              right={
                <K.Badge variant="outline" className="tabular-nums">
                  {pl.type === 'capacity' && pl.capacity_bytes
                    ? `+${formatBytes(pl.capacity_bytes)}`
                    : bx('groupPlans')}
                </K.Badge>
              }
              bodyCls="flex-1 space-y-5"
              footer={
                <K.Button
                  variant="neutral"
                  icon={I.CreditCard}
                  disabled={!active}
                  className="w-full"
                  onClick={() => active && openCheckout(pl, active)}
                >
                  {bx('buyNow')}
                </K.Button>
              }
            >
              {active && (
                <div className="flex items-baseline gap-2">
                  <span className="text-xl font-medium text-foreground tabular-nums">
                    {formatCurrency(active.price_cents, active.currency, i18n.language)}
                  </span>
                  <span className="text-xs text-muted-foreground tabular-nums">
                    /{' '}
                    {active.duration_days
                      ? bx('daysDuration', { days: active.duration_days })
                      : bx('permanentDuration')}
                  </span>
                </div>
              )}
              {tiers.length > 1 && (
                <K.SegSwitch
                  pill
                  aria-label={pl.name}
                  value={active?.id ?? ''}
                  onChange={(id) => setTierByPlan((p) => ({ ...p, [pl.id]: id }))}
                  items={tiers.map((tr): [string, string] => [tr.id || tr.name, tr.name])}
                />
              )}
              {(pl.features ?? []).length > 0 && (
                <ul className="space-y-2 border-t border-border pt-4 text-xs">
                  {withUniqueKeys(pl.id, pl.features).map(([key, ft]) => (
                    <li key={key} className="flex items-start gap-2">
                      <I.Check className="text-terminal-green mt-1 h-4 w-4 shrink-0" />
                      <span>{ft}</span>
                    </li>
                  ))}
                </ul>
              )}
            </K.Box>
          );
        })}
      </div>
    );

  const applyCoupon = () => {
    if (!target?.price.id) return;
    prevMut.fire(
      () =>
        api.post<T.OrderPreviewResponse>('/api/v2/user/orders/preview', {
          plan_id: target.plan.id,
          plan_price_id: target.price.id,
          coupon_code: coupon.trim() || undefined,
        }),
      false,
      (r) => {
        setPreview(r);
        if (coupon.trim() && r.coupon_valid === false && r.message)
          K.toast({ variant: 'destructive', title: r.message });
      },
    );
  };

  return (
    <div className="space-y-6">
      <PageHeader title={bx('plansTitle')} />
      <K.AsyncBlock q={catQ} sk={[3, 'h-72 rounded-card', 'grid grid-cols-1 gap-5 md:grid-cols-3']}>
        <K.TabBar
          defaultValue={groupPlans.length > 0 ? 'group' : 'capacity'}
          items={[
            {
              value: 'group',
              label: (
                <span className="tabular-nums">{`${bx('groupPlans')} (${groupPlans.length})`}</span>
              ),
              icon: I.ShieldCheck,
              body: renderGrid(groupPlans),
            },
            {
              value: 'capacity',
              label: (
                <span className="tabular-nums">
                  {`${bx('capacityPlans')} (${capPlans.length})`}
                </span>
              ),
              icon: I.HardDrive,
              body: renderGrid(capPlans),
            },
          ]}
        />
      </K.AsyncBlock>
      <OrderPayModal
        open={Boolean(target)}
        onClose={() => {
          setTarget(null);
          pay.setPayRes(null);
        }}
        icon={I.Package}
        title={bx('checkoutTitle')}
        description={target ? `${target.plan.name} — ${target.price.name}` : undefined}
        pay={pay}
        selectedDriverId={activeDriverId}
        doneCloseLabel={bx('ordersTitle')}
        onDoneClose={() => {
          setTarget(null);
          void navigate('/user/orders');
        }}
        channels={channels}
        showChannels={payable > 0}
        showProvider
        busy={m.isPending}
        submitDisabled={payable > 0 && !activeDriverId}
        submitLabel={bx(payable === 0 ? 'freeInstant' : 'submitPay')}
        onSubmit={() => {
          if (!target?.price.id) return;
          m.fire(
            async ({ idempotencyKey }) => {
              const key = idempotencyKey || createIdempotencyKey();
              const order = await api.post<T.OrderItem>(
                '/api/v2/user/orders',
                {
                  plan_id: target.plan.id,
                  plan_price_id: target.price.id,
                  coupon_code: coupon.trim() || undefined,
                },
                { idempotencyKey: key },
              );
              if (order.status === 'paid' || order.payable_cents === 0) {
                K.toast({ variant: 'success', title: bx('orderPaidInstant') });
                setTarget(null);
                void navigate('/user/orders');
                return;
              }
              if (!activeDriverId) {
                K.toast({ variant: 'destructive', title: bx('noPaymentChannels') });
                void navigate('/user/orders');
                return;
              }
              await pay.initPay(order.trade_no, activeDriverId, `${key}-pay`);
            },
            false,
            undefined,
            { idempotencyKey: true },
          );
        }}
        top={
          <>
            <K.Field htmlFor="checkout-coupon" label={bx('couponCode')}>
              <div className="flex gap-2 gap-bridge-row">
                <K.Input
                  id="checkout-coupon"
                  value={coupon}
                  onChange={(e) => setCoupon(e.target.value)}
                  placeholder="SAVE20"
                  className="font-mono uppercase"
                />
                <K.Button
                  variant="outline"
                  icon={I.Tag}
                  loading={prevMut.isPending}
                  onClick={applyCoupon}
                >
                  {bx('applyCoupon')}
                </K.Button>
              </div>
            </K.Field>
            {preview && (
              <K.DlList
                className="bg-subtle"
                rows={priceRows(
                  { ...preview, payable_cents: payable },
                  currency,
                  i18n.language,
                  bx,
                )}
              />
            )}
          </>
        }
      />
    </div>
  );
}

export function OrdersPage() {
  const { t, i18n } = useTranslation();
  const bx = scopeT(t, 'billing');
  const m = useApiMutation(['user', 'orders']);
  const [status, setStatus] = React.useState('all');
  const [detailNo, setDetailNo] = React.useState<string | null>(null);
  const [payOrd, setPayOrd] = React.useState<T.OrderItem | null>(null);
  const pay = usePayFlow(() => setPayOrd(null));
  const chQ = useApiQuery<T.PlansCatalogResponse, T.PaymentChannelPublic[]>(
    PLANS_QUERY_KEY,
    '/api/v2/plans',
    { enabled: Boolean(payOrd), select: selectChannels },
  );
  const list = usePagedList<T.OrderItem>(['user', 'orders'], '/api/v2/user/orders', 20, {
    status: status !== 'all' ? status : undefined,
  });
  const detQ = useApiQuery<T.OrderItem>(
    ['user', 'order-detail', detailNo],
    `/api/v2/user/orders/${detailNo}`,
    { enabled: Boolean(detailNo) },
  );
  const channels = chQ.data ?? [];
  const activeDriverId = pay.driverId || channels[0]?.driver_id || '';
  const det = detQ.data;

  return (
    <div className="space-y-5">
      <PageHeader
        title={bx('ordersTitle')}
        actions={
          <K.SelectField
            value={status}
            onChange={(v) => {
              setStatus(v);
              list.setPage(1);
            }}
            options={enumOpts(ORDER_STATUS, t, t('common.all'))}
            aria-label={t('common.status')}
            className="w-40"
          />
        }
      />
      <K.DataCardTable
        list={list}
        rowKey={(o) => o.id}
        empty={bx('noOrders')}
        headers={[
          bx('tradeNo'),
          bx('plan'),
          bx('payable'),
          t('common.status'),
          t('common.createdAt'),
          [t('common.actions'), 'text-right'],
        ]}
        cells={(o) => [
          [o.trade_no, 'font-mono text-xs font-medium tabular-nums'],
          [K.sub(o.plan_name || o.plan_id.slice(0, 8), o.price_name), 'text-xs'],
          [
            formatCurrency(o.payable_cents, o.currency, i18n.language),
            'text-xs font-medium tabular-nums',
          ],
          enumBadge(ORDER_STATUS, o.status, t, 'pending'),
          dtCell(o.created_at, i18n.language),
          [
            <div key="a" className="flex items-center justify-end gap-2 gap-bridge-row">
              {o.status === 'pending' && (
                <>
                  <K.Button
                    variant="outline"
                    size="sm"
                    icon={I.CreditCard}
                    className="hit-target h-8 px-2 text-xs"
                    onClick={() => {
                      setPayOrd(o);
                      pay.reset();
                    }}
                  >
                    {bx('payOrSwitch')}
                  </K.Button>
                  <K.Button
                    variant="ghost"
                    size="sm"
                    icon={I.XCircle}
                    className="hit-target h-8 px-2 text-xs text-destructive"
                    onClick={() =>
                      m.confirm(
                        bx('cancelOrderConfirm', { tradeNo: o.trade_no }),
                        () => api.put(`/api/v2/user/orders/${o.trade_no}/cancel`),
                        t('common.savedSuccess'),
                      )
                    }
                  >
                    {bx('cancelOrder')}
                  </K.Button>
                </>
              )}
              <K.Button
                variant="ghost"
                size="icon-sm"
                icon={I.Eye}
                label={bx('orderDetail')}
                onClick={() => setDetailNo(o.trade_no)}
              />
            </div>,
            'text-right',
          ],
        ]}
      />
      <OrderPayModal
        open={Boolean(payOrd)}
        onClose={() => {
          setPayOrd(null);
          pay.setPayRes(null);
        }}
        title={bx('payOrSwitch')}
        pay={pay}
        selectedDriverId={activeDriverId}
        doneCloseLabel={t('common.close')}
        onDoneClose={() => setPayOrd(null)}
        channels={channels}
        busy={m.isPending}
        submitDisabled={!activeDriverId}
        submitLabel={bx('proceedGateway')}
        onSubmit={() => {
          if (!payOrd || !activeDriverId) return;
          m.fire(
            ({ idempotencyKey }) => pay.initPay(payOrd.trade_no, activeDriverId, idempotencyKey),
            false,
            undefined,
            { idempotencyKey: true },
          );
        }}
      />
      <OrderDetailSheet
        open={Boolean(detailNo)}
        onClose={() => setDetailNo(null)}
        titleId={detailNo}
        loading={detQ.isLoading}
        order={det}
        rows={
          det
            ? [
                [bx('plan'), det.plan_name || det.plan_id, 'font-medium'],
                ...priceRows(det, det.currency, i18n.language, bx, true),
              ]
            : []
        }
      />
    </div>
  );
}
