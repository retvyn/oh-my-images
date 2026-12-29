import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useLocation, useNavigate } from 'react-router';
import { BlockPageRenderer, readSsrSiteAppearance } from '@/components/BlockPageRenderer';
import { ConstellationCanvas } from '@/components/dala/ConstellationCanvas';
import { LoginGateCard, PageHeader } from '@/components/shell/chrome';
import {
  createIdempotencyKey,
  PLANS_QUERY_KEY,
  useApiMutation,
  useApiQuery,
  useConfigs,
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

const channelKey = (ch: T.PaymentChannelPublic) => `${ch.driver_id}::${ch.sub_channel ?? ''}`;

function usePayFlow(onPaid: () => void) {
  const { t } = useTranslation();
  const [channelId, setChannelId] = React.useState('');
  const [payRes, setPayRes] = React.useState<T.PayInitResponse | null>(null);
  const reset = (defChannel = '') => {
    setPayRes(null);
    setChannelId(defChannel);
  };
  // Callers wrap initPay inside useApiMutation(['user', 'orders'], ...) to invalidate once.
  const initPay = async (tradeNo: string, key = channelId, idempotencyKey?: string) => {
    const [driverId = '', subChannel = ''] = key.split('::');
    const r = await api.post<T.PayInitResponse>(
      `/api/v1/user/orders/${tradeNo}/pay`,
      {
        driver_id: driverId,
        sub_channel: subChannel || undefined,
        return_url: `${window.location.origin}/user/orders`,
      },
      { schema: PayInitResponseSchema, idempotencyKey: idempotencyKey || createIdempotencyKey() },
    );
    if (r.status === 'paid') {
      K.toast({ variant: 'success', title: t('billing.orderPaidInstant') });
      onPaid();
    } else setPayRes(r);
  };
  return { driverId: channelId, setDriverId: setChannelId, payRes, setPayRes, reset, initPay };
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
      className="w-[calc(100%-1.5rem)] max-w-md"
      icon={p.icon}
      title={p.title}
      description={p.description}
    >
      {res ? (
        <div className="space-y-4">
          <K.DlList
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
            <K.CopyInput value={res.qr_code} />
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
                <div className="gap-bridge-grid grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {p.channels.map((ch) => {
                    const key = channelKey(ch);
                    return (
                      <button
                        key={key}
                        type="button"
                        onClick={() => p.pay.setDriverId(key)}
                        className={cn(
                          'hit-target text-box-trim flex min-h-11 items-center justify-between rounded-md border px-3 py-2 text-left text-xs font-medium transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.98] sm:min-h-10',
                          activeDriverId === key
                            ? 'border-border-strong bg-muted text-foreground'
                            : 'border-border bg-transparent text-muted-foreground hover:border-border-strong hover:text-foreground',
                        )}
                      >
                        <span className="truncate">{ch.name}</span>
                        {p.showProvider && (
                          <K.Badge variant="outline" className="ml-2 shrink-0 text-xs">
                            {ch.sub_channel || ch.provider}
                          </K.Badge>
                        )}
                      </button>
                    );
                  })}
                </div>
              )}
            </K.Field>
          )}
          <div className="gap-bridge-row flex flex-wrap justify-end gap-2">
            <K.Button variant="outline" className="min-h-10" onClick={p.onClose}>
              {t('common.cancel')}
            </K.Button>
            <K.Button
              loading={p.busy}
              disabled={p.submitDisabled}
              className="min-h-10"
              onClick={p.onSubmit}
            >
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
  const { pathname } = useLocation();
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const m = useApiMutation(['user', 'orders'], ['user', 'profile']);
  const prevMut = useApiMutation();
  const catQ = useApiQuery<T.PlansCatalogResponse>(PLANS_QUERY_KEY, '/api/v1/plans', {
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

  const publishedPricingBlocks = React.useMemo(() => {
    const fromCfg = configs?.appearance?.published_pricing_blocks;
    if (Array.isArray(fromCfg)) return fromCfg;
    const fromSsr = readSsrSiteAppearance().published_pricing_blocks;
    return Array.isArray(fromSsr) ? fromSsr : [];
  }, [configs?.appearance?.published_pricing_blocks]);

  const pricingBlocksSection =
    publishedPricingBlocks.length > 0 ? (
      <BlockPageRenderer
        blocks={publishedPricingBlocks}
        schemes={configs?.appearance?.modular_config?.color_schemes}
      />
    ) : null;

  const pricingHeroBand = !pricingBlocksSection ? (
    <section className="relative overflow-hidden border-b border-stage-hairline bg-stage-bg py-14 text-stage-fg sm:py-20">
      <div aria-hidden="true" className="pointer-events-none absolute inset-0 z-0 opacity-75">
        <ConstellationCanvas variant="pricing" className="absolute inset-0" />
        <div className="absolute inset-0 bg-gradient-to-r from-stage-bg/90 via-stage-bg/55 to-stage-bg/25" />
      </div>
      <div className="relative z-10 mx-auto flex max-w-[1280px] flex-col gap-6 px-page-x sm:px-page-x-lg lg:flex-row lg:items-end lg:justify-between">
        <div className="max-w-2xl">
          <h1 className="type-dala-heading-lg text-balance text-stage-fg">{bx('plansTitle')}</h1>
        </div>
        {user && (
          <Link to="/settings/rewards" className="dala-btn-ghost hit-target h-10 rounded-full px-5">
            <I.Ticket className="h-4 w-4 shrink-0" />
            <span>{bx('redeemAndReferrals')}</span>
          </Link>
        )}
      </div>
    </section>
  ) : null;

  if (!user)
    return (
      <div className="bg-stage-bg text-stage-fg">
        {pricingBlocksSection}
        {pricingHeroBand}
        <div className="mx-auto max-w-[1280px] px-page-x py-10 sm:px-page-x-lg">
          <LoginGateCard
            title={bx('loginToViewTitle')}
            btnLabel={bx('loginToViewBtn')}
            from={pathname === '/pricing' ? '/pricing' : '/plans'}
            btnIcon={I.LogIn}
          />
        </div>
      </div>
    );

  const openCheckout = (plan: T.PlanItem, price: T.PlanPriceItem) => {
    setTarget({ plan, price });
    setCoupon('');
    pay.reset(channels[0] ? channelKey(channels[0]) : '');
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
  const activeDriverId = pay.driverId || (channels[0] ? channelKey(channels[0]) : '');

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
            <div
              key={pl.id}
              className="stage-card stagger-item flex flex-col justify-between gap-6 bg-stage-surface/90 p-6 sm:p-8"
            >
              <div className="space-y-5">
                <div className="flex items-start justify-between gap-3">
                  <div className="space-y-1">
                    <h3 className="type-dala-heading-2xs text-stage-fg">{pl.name}</h3>
                    {pl.intro && <p className="text-sm text-stage-fg-subtle">{pl.intro}</p>}
                  </div>
                  <K.Badge
                    variant="outline"
                    className="shrink-0 rounded-full border-stage-hairline text-stage-fg-muted tabular-nums"
                  >
                    {pl.type === 'capacity' && pl.capacity_bytes
                      ? `+${formatBytes(pl.capacity_bytes)}`
                      : bx('groupPlans')}
                  </K.Badge>
                </div>
                {active && (
                  <div className="flex items-baseline gap-2 border-y border-stage-hairline py-4">
                    <span className="type-dala-subheading text-stage-fg tabular-nums">
                      {formatCurrency(active.price_cents, active.currency, i18n.language)}
                    </span>
                    <span className="text-xs text-stage-fg-subtle tabular-nums">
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
                  <ul className="space-y-2 text-sm text-stage-fg-muted">
                    {withUniqueKeys(pl.id, pl.features).map(([key, ft]) => (
                      <li key={key} className="flex items-start gap-2">
                        <I.Check className="mt-1 h-4 w-4 shrink-0 text-deep-verdant" />
                        <span>{ft}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
              <button
                type="button"
                disabled={!active}
                onClick={() => active && openCheckout(pl, active)}
                className="dala-btn-primary hit-target h-11 w-full rounded-full"
              >
                <I.CreditCard className="h-4 w-4 shrink-0" />
                <span>{bx('buyNow')}</span>
              </button>
            </div>
          );
        })}
      </div>
    );

  const applyCoupon = () => {
    if (!target?.price.id) return;
    prevMut.fire(
      () =>
        api.post<T.OrderPreviewResponse>('/api/v1/user/orders/preview', {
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
    <div className="bg-stage-bg text-stage-fg">
      {pricingBlocksSection}
      {pricingHeroBand}
      <div className="mx-auto max-w-[1280px] space-y-6 px-page-x py-10 sm:px-page-x-lg">
        {pricingBlocksSection && (
          <PageHeader
            title={bx('plansTitle')}
            actions={
              <Link to="/settings/rewards" className={K.btnClass('outline', 'sm')}>
                <I.Ticket className="h-4 w-4 shrink-0" />
                {bx('redeemAndReferrals')}
              </Link>
            }
          />
        )}
        <K.AsyncBlock
          q={catQ}
          sk={[3, 'h-72 rounded-stage', 'grid grid-cols-1 gap-5 md:grid-cols-3']}
        >
          <K.TabBar
            defaultValue={groupPlans.length > 0 ? 'group' : 'capacity'}
            listCls="max-w-full overflow-x-auto"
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
      </div>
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
                '/api/v1/user/orders',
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
              <div className="gap-bridge-row flex flex-col gap-2 sm:flex-row">
                <K.Input
                  id="checkout-coupon"
                  value={coupon}
                  onChange={(e) => setCoupon(e.target.value)}
                  placeholder="SAVE20"
                  className="min-w-0 flex-1 font-mono uppercase"
                />
                <K.Button
                  variant="outline"
                  icon={I.Tag}
                  loading={prevMut.isPending}
                  className="min-h-10 shrink-0"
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
    '/api/v1/plans',
    { enabled: Boolean(payOrd), select: selectChannels },
  );
  const list = usePagedList<T.OrderItem>(['user', 'orders'], '/api/v1/user/orders', 20, {
    status: status !== 'all' ? status : undefined,
  });
  const detQ = useApiQuery<T.OrderItem>(
    ['user', 'order-detail', detailNo],
    `/api/v1/user/orders/${detailNo}`,
    { enabled: Boolean(detailNo) },
  );
  const channels = chQ.data ?? [];
  const activeDriverId = pay.driverId || (channels[0] ? channelKey(channels[0]) : '');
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
            className="w-full sm:w-40"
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
            <div key="a" className="gap-bridge-row flex flex-wrap items-center justify-end gap-2">
              {o.status === 'pending' && (
                <>
                  <K.Button
                    variant="outline"
                    size="sm"
                    icon={I.CreditCard}
                    className="hit-target h-10 px-3 text-xs sm:h-8 sm:px-2"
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
                    className="hit-target h-10 px-3 text-xs text-destructive sm:h-8 sm:px-2"
                    onClick={() =>
                      m.confirm(
                        bx('cancelOrderConfirm', { tradeNo: o.trade_no }),
                        () => api.put(`/api/v1/user/orders/${o.trade_no}/cancel`),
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
                className="h-10 w-10 sm:h-8 sm:w-8"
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
