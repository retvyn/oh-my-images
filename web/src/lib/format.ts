export type CapacityUnit = 'B' | 'KB' | 'MB' | 'GB' | 'TB';
export const CAPACITY_UNITS: CapacityUnit[] = ['B', 'KB', 'MB', 'GB', 'TB'];
const CAPACITY_UNIT_MULTIPLIERS: Record<CapacityUnit, number> = {
  B: 1,
  KB: 1024,
  MB: 1024 ** 2,
  GB: 1024 ** 3,
  TB: 1024 ** 4,
};

export function formatBytes(bytes: number, decimals = 2): string {
  if (!Number.isFinite(bytes) || bytes === 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  const abs = Math.abs(bytes);
  const idx = Math.min(Math.floor(Math.log(abs) / Math.log(1024)), units.length - 1);
  const val = abs / 1024 ** idx;
  return `${bytes < 0 ? '-' : ''}${idx === 0 ? Math.round(val) : Number(val.toFixed(decimals))} ${units[idx]}`;
}

function decomposeByTable<U extends string>(
  value: number,
  order: U[],
  mults: Record<U, number>,
  precision: number,
): { amount: number; unit: U } | null {
  for (const unit of order) {
    const m = mults[unit];
    if (value >= m && value % m === 0) return { amount: value / m, unit };
  }
  for (const unit of order) {
    const m = mults[unit];
    if (value >= m) return { amount: Number((value / m).toFixed(precision)), unit };
  }
  return null;
}

export function decomposeBytes(bytes: number): { amount: number; unit: CapacityUnit } {
  if (!Number.isFinite(bytes) || bytes <= 0) return { amount: 0, unit: 'MB' };
  return (
    decomposeByTable(bytes, ['TB', 'GB', 'MB', 'KB', 'B'], CAPACITY_UNIT_MULTIPLIERS, 2) ?? {
      amount: bytes,
      unit: 'B',
    }
  );
}

export function composeBytes(amount: number, unit: CapacityUnit): number {
  return !Number.isFinite(amount) || amount <= 0
    ? 0
    : Math.round(amount * CAPACITY_UNIT_MULTIPLIERS[unit]);
}

export type DurationUnit = 'minutes' | 'hours' | 'days' | 'months' | 'permanent';
const DURATION_SECONDS: Record<Exclude<DurationUnit, 'permanent'>, number> = {
  minutes: 60,
  hours: 3600,
  days: 86400,
  months: 86400 * 30,
};

export function decomposeDuration(seconds: number | null | undefined): {
  amount: number;
  unit: DurationUnit;
} {
  if (seconds === null || seconds === undefined || seconds <= 0) {
    return { amount: 0, unit: 'permanent' };
  }
  return (
    decomposeByTable(seconds, ['months', 'days', 'hours', 'minutes'], DURATION_SECONDS, 1) ?? {
      amount: Math.max(1, Math.round(seconds / 60)),
      unit: 'minutes',
    }
  );
}

export function composeDuration(amount: number, unit: DurationUnit): number | null {
  if (unit === 'permanent') return null;
  return !Number.isFinite(amount) || amount <= 0 ? 0 : Math.round(amount * DURATION_SECONDS[unit]);
}

const dtCache = new Map<string, Intl.DateTimeFormat>();
const numCache = new Map<string, Intl.NumberFormat>();
const getDt = (locale: string, full: boolean) => {
  const k = `${locale}:${full ? 1 : 0}`;
  let f = dtCache.get(k);
  if (!f) {
    f = new Intl.DateTimeFormat(
      locale,
      full
        ? {
            year: 'numeric',
            month: '2-digit',
            day: '2-digit',
            hour: '2-digit',
            minute: '2-digit',
            second: '2-digit',
            hour12: false,
          }
        : { year: 'numeric', month: '2-digit', day: '2-digit' },
    );
    dtCache.set(k, f);
  }
  return f;
};
const fmtDate = (
  input: string | number | Date | null | undefined,
  locale: string,
  full: boolean,
) => {
  if (input == null || input === '') return '—';
  const d = input instanceof Date ? input : new Date(input);
  return Number.isNaN(d.getTime()) ? '—' : getDt(locale, full).format(d);
};

export const formatDate = (input: string | number | Date | null | undefined, locale = 'zh-CN') =>
  fmtDate(input, locale, false);
export const formatDateTime = (
  input: string | number | Date | null | undefined,
  locale = 'zh-CN',
) => fmtDate(input, locale, true);

export function formatNumber(value: number, locale = 'zh-CN'): string {
  if (!Number.isFinite(value)) return '0';
  let f = numCache.get(locale);
  if (!f) {
    f = new Intl.NumberFormat(locale);
    numCache.set(locale, f);
  }
  return f.format(value);
}

export function formatCurrency(cents: number, currency = 'CNY', locale = 'zh-CN'): string {
  if (!Number.isFinite(cents)) return '0.00';
  const k = `${locale}:${currency}`;
  try {
    let f = numCache.get(k);
    if (!f) {
      f = new Intl.NumberFormat(locale, { style: 'currency', currency, minimumFractionDigits: 2 });
      numCache.set(k, f);
    }
    return f.format(cents / 100);
  } catch {
    return `${currency} ${(cents / 100).toFixed(2)}`;
  }
}
