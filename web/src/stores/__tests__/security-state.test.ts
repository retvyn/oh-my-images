import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, render, waitFor } from '@testing-library/react';
import * as React from 'react';
import { MemoryRouter } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { i18n } from '@/lib/i18n';

import { applyThemeTokens, useUiStore } from '@/stores/ui-store';

const leaves = (obj: unknown, p = ''): Array<[string, string]> =>
  !obj || typeof obj !== 'object' || Array.isArray(obj)
    ? [[p, typeof obj === 'string' ? obj : String(obj ?? '')]]
    : Object.entries(obj as Record<string, unknown>)
        .flatMap(([k, v]) => leaves(v, p ? `${p}.${k}` : k))
        .sort(([a], [b]) => a.localeCompare(b));

describe('Theme safety, i18n parity, and Wave-1 behavioral contracts', () => {
  const origFetch = globalThis.fetch;
  beforeEach(() => {
    window.localStorage.clear();
    document.documentElement.classList.remove('dark');
    applyThemeTokens(undefined);
  });
  afterEach(() => {
    cleanup();
    globalThis.fetch = origFetch;
    vi.restoreAllMocks();
  });

  it('enforces light default, explicit user-preference precedence, and CSS-injection blocking', () => {
    const store = useUiStore.getState();
    expect([
      store.themeMode,
      store.resolvedTheme,
      document.documentElement.classList.contains('dark'),
    ]).toEqual(['light', 'light', false]);
    store.applyServerDefaultTheme('dark');
    expect([
      useUiStore.getState().resolvedTheme,
      document.documentElement.classList.contains('dark'),
    ]).toEqual(['dark', true]);
    store.setThemeMode('light');
    store.applyServerDefaultTheme('dark');
    expect([
      useUiStore.getState().resolvedTheme,
      document.documentElement.classList.contains('dark'),
    ]).toEqual(['light', false]);
    store.toggleTheme();
    expect(document.documentElement.classList.contains('dark')).toBe(true);

    const badVals =
      'url(javascript:alert(1))|URL("JavaScript:alert(1)")|@import url(https://evil.com/x.css)|expression(alert(1))|<script>alert(1)</script>|data:text/html,<svg onload=1>|#fff; background:url(x)|#fff} body{display:none|#fff{color:red}'.split(
        '|',
      );
    const badKeys =
      '--evil-var|color|--omi_bad|--omi-x;color:red|--omi-x y|--omi-!@#|background'.split('|');
    const payload: Record<string, string> = {
      '--omi-primary': '#2563eb',
      '--omi-ring': 'oklch(0.6 0.2 240)',
      '--omi-radius': '0.5rem',
    };
    for (const [i, v] of badVals.entries()) payload[`--omi-bad-${i}`] = v;
    for (const k of badKeys) payload[k] = '#111111';
    applyThemeTokens(payload);
    const st = document.documentElement.style;
    expect(
      ['--omi-primary', '--omi-ring', '--omi-radius'].map((k) => st.getPropertyValue(k)),
    ).toEqual(['#2563eb', 'oklch(0.6 0.2 240)', '0.5rem']);
    for (let i = 0; i < badVals.length; i++) expect(st.getPropertyValue(`--omi-bad-${i}`)).toBe('');
    for (const k of badKeys) expect(st.getPropertyValue(k)).toBe('');
    applyThemeTokens(undefined);
    expect([st.getPropertyValue('--omi-primary'), st.getPropertyValue('--omi-radius')]).toEqual([
      '',
      '',
    ]);

    applyThemeTokens({
      '--omi-primary-dark': '#f4f5f6',
      '--omi-primary-foreground-dark': '#08090a',
      '--omi-primary-bad': '#ff0000',
      '--omi-accent': 'url(javascript:alert(1))',
    });
    expect([
      st.getPropertyValue('--omi-primary-dark'),
      st.getPropertyValue('--omi-primary-foreground-dark'),
      st.getPropertyValue('--omi-primary-bad'),
      st.getPropertyValue('--omi-accent'),
    ]).toEqual(['#f4f5f6', '#08090a', '', '']);
    applyThemeTokens(undefined);
    expect([
      st.getPropertyValue('--omi-primary-dark'),
      st.getPropertyValue('--omi-primary-foreground-dark'),
    ]).toEqual(['', '']);
  });

  it('enforces strict recursive en-US == zh-CN keyset parity with zero empty strings', () => {
    const en = leaves(i18n.getResourceBundle('en-US', 'translation'));
    const zh = leaves(i18n.getResourceBundle('zh-CN', 'translation'));
    const ui = (xs: Array<[string, string]>) => xs.filter(([k]) => !k.startsWith('drivers.'));
    expect(ui(en).length).toBeGreaterThan(500);
    expect(ui(en).map(([k]) => k)).toEqual(ui(zh).map(([k]) => k));
    expect([en.filter(([, v]) => !v.trim()), zh.filter(([, v]) => !v.trim())]).toEqual([[], []]);
    const zhKeys = new Set(zh.map(([k]) => k));
    expect(en.map(([k]) => k).filter((k) => !zhKeys.has(k))).toEqual([]);
  });

  it('verifies Wave-1 menu renames, tiering 15 table localizations, and epoch watermark sentinel', async () => {
    const { isInitialEpochWatermark, TIERING_TABLE_KEYS } = await import(
      '@/features/admin/TieringPage'
    );
    const b = (l: string) =>
      i18n.getResourceBundle(l, 'translation') as Record<
        string,
        Record<string, Record<string, string>>
      >;
    const [zh, en] = [b('zh-CN'), b('en-US')];
    const [zhA, enA] = [zh.admin ?? {}, en.admin ?? {}];
    expect([
      zhA.groups?.storageDrivers,
      zhA.nav?.pages,
      zhA.pagesAdmin?.title,
      zhA.nav?.driverScan,
      zhA.driversPage?.scanTitle,
      zhA.nav?.driverAi,
      zhA.driversPage?.aiTitle,
    ]).toEqual([
      '储存与驱动',
      '页面管理',
      '页面管理',
      '内容审核',
      '内容审核',
      '视觉润色',
      '视觉润色',
    ]);
    for (const k of 'storages driverHandle driverProcess driverScan driverAi driverPayment driverMail driverSms driverOauth'.split(
      ' ',
    ))
      expect([Boolean(zhA.nav?.[k]), zhA.nav?.[k]?.endsWith('驱动')]).toEqual([true, false]);
    for (const k of 'handleTitle processTitle scanTitle aiTitle oauthTitle mailTitle smsTitle'.split(
      ' ',
    ))
      expect([Boolean(zhA.driversPage?.[k]), zhA.driversPage?.[k]?.includes('驱动管理')]).toEqual([
        true,
        false,
      ]);
    expect(zhA.paymentAdmin?.title).not.toContain('驱动管理');
    expect([
      zh.installer?.db?.probeSuccess?.includes('PG 19'),
      en.installer?.db?.probeSuccess?.includes('PG 19'),
    ]).toEqual([false, false]);

    const tbls = Object.entries(TIERING_TABLE_KEYS);
    expect(tbls).toHaveLength(15);
    expect([
      Boolean(zhA.tieringAdmin?.allHotNoArchive),
      Boolean(enA.tieringAdmin?.allHotNoArchive),
    ]).toEqual([true, true]);
    for (const [table, k] of tbls)
      expect([Boolean(zhA.tieringAdmin?.[k]), Boolean(enA.tieringAdmin?.[k])], table).toEqual([
        true,
        true,
      ]);
    for (const [cb, cnt, want] of [
      ['', 0, true],
      ['1970-01-01T00:00:00Z', 0, true],
      ['1970-01-01T12:00:00Z', 0, true],
      ['1970-01-01T00:00:00Z', 42, false],
      ['2026-06-01T00:00:00Z', 0, false],
    ] as const)
      expect(isInitialEpochWatermark({ cold_before: cb, cold_row_count: cnt })).toBe(want);
  });

  it('renders the 4-step installer contract without an Environment step', async () => {
    const { InstallerPage } = await import('@/features/portal/InstallerPage');
    globalThis.fetch = vi.fn().mockResolvedValue(
      new Response(
        JSON.stringify({
          status: 'success',
          message: 'ok',
          data: {
            installed: false,
            install_token_required: false,
            data_dir_writable: true,
            media_engine_healthy: true,
            checks: [],
          },
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      ),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const { container } = render(
      React.createElement(
        QueryClientProvider,
        { client: qc },
        React.createElement(
          MemoryRouter,
          { initialEntries: ['/install'] },
          React.createElement(InstallerPage),
        ),
      ),
    );
    await waitFor(() =>
      expect(
        container.querySelectorAll('nav[aria-label="Installation steps"] ol > li'),
      ).toHaveLength(4),
    );
    const navText =
      container.querySelector('nav[aria-label="Installation steps"]')?.textContent ?? '';
    expect([navText.includes('环境检测'), navText.includes('Environment')]).toEqual([false, false]);
  });

  it('normalizes BI Dashboard daily series to exactly 7 ascending dates ending today', async () => {
    const { buildPast7DaysSeries } = await import('@/features/admin/AdminDashboard');
    const pt = (
      date: string,
      uploads: number,
      requests: number,
      bytes_in: number,
      bytes_out: number,
      revenue_cents: number,
    ) => ({ date, uploads, requests, bytes_in, bytes_out, revenue_cents });
    const series = buildPast7DaysSeries(
      [
        pt('2026-12-01', 99, 99, 99, 99, 99),
        pt('2026-12-10', 5, 42, 1024, 4096, 1990),
        pt('2026-12-12', 8, 100, 2048, 8192, 0),
      ],
      new Date(2026, 11, 12, 9, 30, 0),
    );
    expect(series.map((d) => d.date)).toEqual(
      '2026-12-06 2026-12-07 2026-12-08 2026-12-09 2026-12-10 2026-12-11 2026-12-12'.split(' '),
    );
    expect([series[4], series[6]?.uploads, series[0]?.uploads, series[0]?.bytes_out]).toEqual([
      pt('2026-12-10', 5, 42, 1024, 4096, 1990),
      8,
      0,
      0,
    ]);
  });
});
