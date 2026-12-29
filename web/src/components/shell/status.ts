import * as React from 'react';
import * as K from '@/components/ui/kit';
import type * as T from '@/lib/types';

export const toOpts = <TItem extends { id: string }>(
  list: readonly TItem[] | undefined,
  label: (x: TItem) => string,
  head?: readonly [string, string],
): K.OptInput[] => [
  ...(head ? [head] : []),
  ...(list ?? []).map((x): [string, string] => [x.id, label(x)]),
];

export type StatusMap<Key extends string = string> = Record<
  Key,
  readonly [K.BadgeProps['variant'], string]
>;

export const enumOpts = (map: StatusMap, t: (k: string) => string, allLabel?: string) => [
  ...(allLabel ? [{ value: 'all', label: allLabel }] : []),
  ...Object.entries(map).map(([value, [, key]]) => ({ value, label: t(key) })),
];

export const enumBadge = (
  map: StatusMap,
  value: string,
  t: (k: string) => string,
  fallback?: string,
) => {
  const hit = map[value] ?? (fallback ? map[fallback] : undefined);
  return React.createElement(
    K.Badge,
    { variant: hit?.[0] ?? 'secondary' },
    hit ? t(hit[1]) : value,
  );
};

export const VIS_MAP: StatusMap<'public' | 'private'> = {
  public: ['success', 'common.public'],
  private: ['secondary', 'common.private'],
};

export const ORDER_STATUS: StatusMap<T.OrderItem['status']> = {
  pending: ['warning', 'billing.statusPending'],
  paid: ['success', 'billing.statusPaid'],
  cancelled: ['secondary', 'billing.statusCancelled'],
  expired: ['secondary', 'billing.statusExpired'],
  refunded: ['destructive', 'billing.statusRefunded'],
};

export const TICKET_STATUS: StatusMap<T.TicketItem['status']> = {
  open: ['info', 'tickets.statusOpen'],
  replied: ['success', 'tickets.statusReplied'],
  closed: ['secondary', 'tickets.statusClosed'],
};
