import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type * as React from 'react';
import { I18nextProvider } from 'react-i18next';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  parseSafeBackgroundMedia,
  parseSafeHref,
  resolveHomeIcon,
  SafeMarkdown,
} from '@/components/home-blocks';
import { PortalFooter } from '@/components/portal-footer';
import { encodeQrMatrix, QrCodeCanvas } from '@/components/qr/QrCodeCanvas';
import { CONFIGS_QUERY_KEY } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { Tooltip } from '@/components/ui/kit-overlay';
import { measureMonoTickPx, niceAxisMax } from '@/features/admin/AdminDashboard';
import { HomePage } from '@/features/portal/HomePage';
import type { SiteConfigs } from '@/lib/api';
import { formatBytes, formatCurrency, formatNumber } from '@/lib/format';
import { i18n } from '@/lib/i18n';
import enAdmin from '@/locales/en-US/admin.json';
import enCore from '@/locales/en-US/core.json';
import enDrivers from '@/locales/en-US/drivers.json';
import enInstaller from '@/locales/en-US/installer.json';
import zhAdmin from '@/locales/zh-CN/admin.json';
import zhCore from '@/locales/zh-CN/core.json';
import zhDrivers from '@/locales/zh-CN/drivers.json';
import zhInstaller from '@/locales/zh-CN/installer.json';

const enUS: Record<string, unknown> = { ...enCore, ...enAdmin, ...enDrivers, ...enInstaller };
const zhCN: Record<string, unknown> = { ...zhCore, ...zhAdmin, ...zhDrivers, ...zhInstaller };

function renderHomeWithConfigs(configs: SiteConfigs) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  qc.setQueryData(CONFIGS_QUERY_KEY, configs);
  return render(
    <I18nextProvider i18n={i18n}>
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          <HomePage />
        </MemoryRouter>
      </QueryClientProvider>
    </I18nextProvider>,
  );
}

describe('Homepage safe blocks, Markdown XSS safety, chart Y-tick sizing, and i18n parity', () => {
  afterEach(() => {
    cleanup();
  });

  it('validates custom hrefs strictly and resolves allowlisted home icons', () => {
    expect(parseSafeHref('/upload')).toEqual({ kind: 'internal', href: '/upload' });
    expect(parseSafeHref('https://example.com/docs')).toEqual({
      kind: 'external',
      href: 'https://example.com/docs',
    });
    for (const bad of [
      '',
      '   ',
      '//evil.com/phish',
      '/\\evil.com',
      '/a\\b',
      '/upload with space',
      'https://example.com/a b',
      '/ok\u0085next',
      `/${'中'.repeat(171)}`, // 514 UTF-8 bytes (> 512)
      `https://example.com/${'a'.repeat(500)}`, // > 512 UTF-8 bytes
      'javascript:alert(1)',
      'data:text/html,<script>alert(1)</script>',
      'vbscript:msgbox(1)',
    ]) {
      expect(parseSafeHref(bad), bad).toBeNull();
    }
    expect(parseSafeHref(`/${'a'.repeat(511)}`)).toEqual({
      kind: 'internal',
      href: `/${'a'.repeat(511)}`,
    });
    expect(resolveHomeIcon('upload')).toBeTruthy();
    expect(resolveHomeIcon('hard-drive')).toBeTruthy();
    expect(resolveHomeIcon('unknown-icon')).toBe(resolveHomeIcon('sparkles'));
  });

  it('renders structured Markdown React nodes without dangerouslySetInnerHTML and strips unsafe link protocols', () => {
    render(
      <MemoryRouter>
        <SafeMarkdown
          content={[
            '# Overview',
            '',
            'Paragraph with **bold**, *italic*, and `code`.',
            '',
            '- Internal [Upload](/upload)',
            '- External [Site](https://example.com)',
            '- Blocked [Evil](javascript:alert(1))',
            '',
            '> Quoted note',
            '',
            '```',
            'curl /api/v2/upload',
            '```',
          ].join('\n')}
        />
      </MemoryRouter>,
    );

    expect(screen.getByRole('heading', { level: 2, name: 'Overview' })).toBeTruthy();
    const internalLink = screen.getByRole('link', { name: 'Upload' });
    expect(internalLink.getAttribute('href')).toBe('/upload');
    const extLink = screen.getByRole('link', { name: 'Site' });
    expect(extLink.getAttribute('href')).toBe('https://example.com');
    expect(extLink.getAttribute('rel')).toBe('noopener noreferrer');
    expect(screen.queryByRole('link', { name: 'Evil' })).toBeNull();
    expect(screen.getByText(/Blocked Evil/)).toBeTruthy();
    expect(screen.getByText('curl /api/v2/upload')).toBeTruthy();
  });

  it('computes 5 clean distinct Y-axis ticks across count, bytes, and currency scales', () => {
    const fracs = [0, 0.25, 0.5, 0.75, 1];
    for (const raw of [0, 1, 3, 7, 15, 105, 999, 12345]) {
      const maxVal = niceAxisMax(raw, 'count');
      expect(maxVal).toBeGreaterThanOrEqual(Math.max(4, raw));
      const labels = fracs.map((f) => formatNumber(Math.round(maxVal * f), 'en-US'));
      expect(new Set(labels).size, `count raw=${raw} -> ${labels.join(',')}`).toBe(5);
    }

    expect(niceAxisMax(285 * 1024 * 1024, 'bytes')).toBe(320 * 1024 * 1024);
    for (const raw of [0, 1, 512, 1024, 1500, 3_584_000, 128_000_000, 285 * 1024 * 1024, 9e10]) {
      const maxVal = niceAxisMax(raw, 'bytes');
      expect(maxVal).toBeGreaterThanOrEqual(Math.max(4, raw));
      const labels = fracs.map((f) => formatBytes(Math.round(maxVal * f), 0));
      expect(new Set(labels).size, `bytes raw=${raw} -> ${labels.join(',')}`).toBe(5);
    }

    expect(niceAxisMax(0, 'currency')).toBe(400);
    expect(niceAxisMax(14900, 'currency')).toBe(16000);
    for (const raw of [0, 1, 50, 100, 6000, 14900, 250000]) {
      const maxVal = niceAxisMax(raw, 'currency');
      expect(maxVal).toBeGreaterThanOrEqual(raw === 0 ? 400 : raw);
      const labels = fracs.map((f) => formatCurrency(Math.round(maxVal * f), 'CNY', 'zh-CN'));
      expect(new Set(labels).size, `currency raw=${raw} -> ${labels.join(',')}`).toBe(5);
    }
  });

  it('measures monotonic Y-axis tick widths for short and wide formatted labels', () => {
    const w0 = measureMonoTickPx('0');
    const w0b = measureMonoTickPx('0 B');
    const wMb = measureMonoTickPx('285 MB');
    const wCny = measureMonoTickPx('CN¥149.00');
    expect(w0).toBeGreaterThan(0);
    expect(w0b).toBeGreaterThan(w0);
    expect(wMb).toBeGreaterThan(w0b);
    expect(wCny).toBeGreaterThan(wMb);
  });

  it('parses safe background image and video URLs while rejecting unsafe inputs', () => {
    expect(parseSafeBackgroundMedia('/assets/moon.mp4')).toEqual({
      kind: 'video',
      url: '/assets/moon.mp4',
    });
    expect(parseSafeBackgroundMedia('https://cdn.example.com/bg.WEBM?v=2#loop')).toEqual({
      kind: 'video',
      url: 'https://cdn.example.com/bg.WEBM?v=2#loop',
    });
    expect(parseSafeBackgroundMedia('https://cdn.example.com/hero.webp')).toEqual({
      kind: 'image',
      url: 'https://cdn.example.com/hero.webp',
      cssUrl: 'url("https://cdn.example.com/hero.webp")',
    });
    for (const bad of [
      '',
      '   ',
      'javascript:alert(1)',
      '//evil.example/moon.mp4',
      'https://evil.example/a"b.mp4',
      'https://evil.example/a(b).png',
      '/bad\nurl.mp4',
    ]) {
      expect(parseSafeBackgroundMedia(bad), bad).toBeNull();
    }
  });

  it('renders full-screen two-stage homepage by default, supports custom features with desc, and hides intro on hero_only or show_features=false', async () => {
    await i18n.changeLanguage('zh-CN');
    const baseConfigs: SiteConfigs = {
      installed: true,
      site: { name: 'Oh-My-Images Demo', title: 'Oh-My-Images Demo' },
      auth: { allow_guest_upload: true, allow_register: true, allow_public_explore: true },
      user: null,
    };

    const { container } = renderHomeWithConfigs(baseConfigs);
    expect(screen.getByRole('heading', { level: 1, name: 'Oh-My-Images Demo' })).toBeTruthy();
    // Default concise homepage introduction is always shown when hero_subtitle is unset,
    // while redundant auxiliary section subtitles are omitted unless explicitly configured.
    expect(screen.getByText('极速、稳定、安全的云端图片托管与直链分发服务')).toBeTruthy();
    expect(screen.queryByText(/从极速上传、多云存储到私密相册分享/)).toBeNull();
    expect(screen.queryByText(/上传即获高速外链/)).toBeNull();
    expect(container.querySelector('a[href="#home-intro"]')).toBeTruthy();

    const bento = container.querySelector('[data-home-bento="default"]');
    expect(bento).toBeTruthy();
    expect(bento?.querySelectorAll('.key-card').length).toBe(0);
    expect(container.querySelector('.hero-atmosphere')?.classList.contains('key-card')).toBe(false);
    expect(container.querySelectorAll('.vercel-card').length).toBeGreaterThanOrEqual(2);
    expect(container.querySelectorAll('input[type="file"]').length).toBe(0);
    expect(bento?.querySelector('a[href="/upload"]')).toBeTruthy();
    expect(bento?.querySelector('a[href="/photos"]')).toBeTruthy();
    expect(bento?.querySelector('a[href="/explore"]')).toBeTruthy();
    expect(bento?.querySelector('a[href="/tokens"]')).toBeTruthy();
    expect(screen.getByText('多端同步与多格式外链')).toBeTruthy();
    expect(screen.getByText('云端相册与可控分享')).toBeTruthy();
    expect(screen.queryByText('最新公开图片')).toBeNull();

    // Background video URL renders muted looping <video>
    cleanup();
    const videoRender = renderHomeWithConfigs({
      ...baseConfigs,
      theme: {
        payload: {
          background_url: 'https://cdn.example.com/moon.mp4',
        },
      },
    });
    const vid = videoRender.container.querySelector('video');
    expect(vid).toBeTruthy();
    expect(vid?.getAttribute('src')).toBe('https://cdn.example.com/moon.mp4');

    cleanup();
    const customRender = renderHomeWithConfigs({
      ...baseConfigs,
      theme: {
        payload: {
          home: {
            layout: 'minimal',
            show_features: true,
            features_title: '快捷入口',
            features_subtitle: '按需配置首页导航',
            features: [
              {
                title: '自定义文档',
                desc: '查看开放接口与上传指引',
                link: 'https://example.com/docs',
                icon: 'globe',
              },
            ],
            show_showcases: true,
            showcases: [
              {
                title: '专属图文详解',
                desc: '自由编辑图文内容与要点',
                points: ['亮点一', '亮点二'],
              },
            ],
            closing_title: '立即体验全新图床',
          },
        },
      },
    });
    expect(customRender.container.querySelector('[data-home-bento="default"]')).toBeNull();
    expect(screen.getByText('按需配置首页导航')).toBeTruthy();
    expect(screen.getByText('查看开放接口与上传指引')).toBeTruthy();
    expect(screen.getByText('专属图文详解')).toBeTruthy();
    expect(screen.getByText('亮点一')).toBeTruthy();
    expect(screen.getByText('立即体验全新图床')).toBeTruthy();
    expect(screen.getByRole('link', { name: /自定义文档/ }).getAttribute('href')).toBe(
      'https://example.com/docs',
    );

    cleanup();
    const heroOnlyRender = renderHomeWithConfigs({
      ...baseConfigs,
      theme: { payload: { home: { layout: 'hero_only', show_features: true } } },
    });
    expect(heroOnlyRender.container.querySelector('[data-home-bento="default"]')).toBeNull();
    expect(heroOnlyRender.container.querySelector('#home-intro')).toBeNull();

    cleanup();
    const hiddenFeaturesRender = renderHomeWithConfigs({
      ...baseConfigs,
      theme: { payload: { home: { layout: 'minimal', show_features: false } } },
    });
    expect(hiddenFeaturesRender.container.querySelector('[data-home-bento="default"]')).toBeNull();
  });

  it('stacks Field label cleanly above SegSwitch with flex-col, block Label, and w-fit radiogroup', () => {
    const { container } = render(
      <K.Field label="首页布局">
        <K.SegSwitch
          aria-label="首页布局"
          value="minimal"
          onChange={() => {}}
          items={[
            ['minimal', '全屏沉浸'],
            ['split', '双栏展示'],
            ['hero_only', '纯净首屏'],
          ]}
        />
      </K.Field>,
    );
    const field = container.firstElementChild;
    const label = container.querySelector('label');
    const group = screen.getByRole('radiogroup', { name: '首页布局' });
    expect(field?.className).toContain('flex-col');
    expect(label?.className).toContain('block');
    expect(group.className).toContain('w-fit');
  });

  it('encodes valid ISO/IEC 18004 QR matrices with intact finder patterns and renders crisp Canvas without SVG', () => {
    expect(encodeQrMatrix('')).toBeNull();
    expect(encodeQrMatrix('a'.repeat(140))).toBeNull();

    const m1 = encodeQrMatrix('https://omi.dev');
    expect(m1).not.toBeNull();
    expect(m1?.length).toBe(21);
    // Top-left 7x7 finder border & 3x3 dark core
    expect(m1?.[0]?.[0]).toBe(true);
    expect(m1?.[1]?.[1]).toBe(false);
    expect(m1?.[3]?.[3]).toBe(true);
    // Top-right & bottom-left finder centers
    expect(m1?.[3]?.[17]).toBe(true);
    expect(m1?.[17]?.[3]).toBe(true);

    const m2 = encodeQrMatrix('http://127.0.0.1:18080/upload?from=qr');
    expect(m2?.length).toBe(29);

    const { container } = render(
      <QrCodeCanvas value="https://img.example.com" label="Visit Site" />,
    );
    const canvas = container.querySelector('canvas[role="img"]');
    expect(canvas?.getAttribute('aria-label')).toBe('Visit Site');
    expect(Number(canvas?.getAttribute('width'))).toBeGreaterThan(0);
    expect(container.querySelector('svg')).toBeNull();
  });

  it('maintains 100% key parity across zh-CN and en-US for nav, home, footer, themesAdmin, and pagesAdmin and bans AI-slop title key', () => {
    const getKeys = (root: Record<string, unknown>, path: string[]) => {
      let cur: unknown = root;
      for (const seg of path) cur = (cur as Record<string, unknown>)[seg];
      return Object.keys(cur as Record<string, unknown>).sort();
    };
    for (const path of [
      ['portal', 'nav'],
      ['portal', 'home'],
      ['portal', 'footer'],
      ['admin', 'themesAdmin'],
      ['admin', 'pagesAdmin'],
      ['admin', 'settingsAdmin'],
    ]) {
      expect(getKeys(zhCN, path), path.join('.')).toEqual(getKeys(enUS, path));
    }
    const homeKeys = getKeys(zhCN, ['portal', 'home']);
    expect(homeKeys).not.toContain('canDoTitle');
  });

  it('keeps MorphIcon active/inactive layers mutually exclusive (C10) and copies cleanly via CopyButton', async () => {
    const { container, rerender } = render(<K.MorphIcon swapped={false} a={I.Sun} b={I.Moon} />);
    const layers = () =>
      Array.from(container.querySelectorAll('.morph-icon-slot > .morph-icon-layer'));
    expect(
      layers().map((el) => [el.getAttribute('data-active'), el.getAttribute('aria-hidden')]),
    ).toEqual([
      ['true', null],
      ['false', 'true'],
    ]);
    rerender(<K.MorphIcon swapped a={I.Sun} b={I.Moon} />);
    expect(
      layers().map((el) => [el.getAttribute('data-active'), el.getAttribute('aria-hidden')]),
    ).toEqual([
      ['false', 'true'],
      ['true', null],
    ]);
    rerender(
      <K.MorphIcon<'none' | 'asc' | 'desc'>
        states={{ none: I.ArrowUpDown, asc: I.ArrowUp, desc: I.ArrowDown }}
        active="asc"
      />,
    );
    expect(layers().map((el) => el.getAttribute('data-active'))).toEqual([
      'false',
      'true',
      'false',
    ]);

    const writeText = vi.fn().mockResolvedValue(undefined);
    const origClip = navigator.clipboard;
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });
    try {
      cleanup();
      const cb = render(<K.CopyButton value="https://omi.dev/x" label="Copy link" />);
      fireEvent.click(screen.getByRole('button', { name: 'Copy link' }));
      await waitFor(() => expect(writeText).toHaveBeenCalledWith('https://omi.dev/x'));
      await waitFor(() =>
        expect(
          Array.from(cb.container.querySelectorAll('.morph-icon-layer')).map((el) =>
            el.getAttribute('data-active'),
          ),
        ).toEqual(['false', 'true']),
      );
    } finally {
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: origClip });
      vi.restoreAllMocks();
    }
  });

  it('renders rich multi-column PortalFooter with auto QR by default, respects opt-outs, and tints contact icons', async () => {
    await i18n.changeLanguage('en-US');
    const renderFooter = (props: Partial<React.ComponentProps<typeof PortalFooter>> = {}) =>
      render(
        <I18nextProvider i18n={i18n}>
          <MemoryRouter>
            <PortalFooter
              siteName="Oh-My-Images"
              allowExplore
              footerPages={[]}
              onOpenFeedback={vi.fn()}
              {...props}
            />
          </MemoryRouter>
        </I18nextProvider>,
      );

    // 1. Default (configs undefined) -> columns + Products & Support + auto-site QR canvas
    const def = renderFooter();
    const footer = def.container.querySelector('footer[data-footer-layout="columns"]');
    expect(footer).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Products' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Support' })).toBeTruthy();
    expect(await screen.findByRole('img', { name: 'Scan to Visit' })).toBeTruthy();
    expect(def.container.querySelector('footer svg[role="img"]')).toBeNull();
    cleanup();

    // 2. Explicit layout: 'compact'
    const compact = renderFooter({
      configs: { installed: true, appearance: { footer_config: { layout: 'compact' } } },
    });
    expect(compact.container.querySelector('footer[data-footer-layout="columns"]')).toBeNull();
    expect(compact.container.querySelector('canvas')).toBeNull();
    cleanup();

    // 3. Explicit qr_mode: 'none' keeps columns but omits QR canvas
    const noQr = renderFooter({
      configs: {
        installed: true,
        appearance: { footer_config: { layout: 'columns', qr_mode: 'none' } },
      },
    });
    expect(noQr.container.querySelector('footer[data-footer-layout="columns"]')).toBeTruthy();
    expect(noQr.container.querySelector('canvas')).toBeNull();
    cleanup();

    // 4. compactOnly overrides explicit layout: 'columns'
    const subpage = renderFooter({
      compactOnly: true,
      configs: {
        installed: true,
        appearance: { footer_config: { layout: 'columns', qr_mode: 'auto_site' } },
      },
    });
    expect(subpage.container.querySelector('footer[data-footer-layout="columns"]')).toBeNull();
    cleanup();

    // 5. Contact icons carry semantic DESIGN-2.md accent tints
    const withContacts = renderFooter({
      configs: {
        installed: true,
        appearance: {
          footer_config: {
            layout: 'columns',
            qr_mode: 'none',
            contacts: [
              { icon: 'qq', label: 'QQ', value: '123456' },
              { icon: 'wechat', label: 'WeChat', value: 'wx_omi' },
              { icon: 'mail', label: 'Email', value: 'hi@example.com' },
              { icon: 'phone', label: 'Phone', value: '+15550001111' },
              { icon: 'globe', label: 'Web', value: 'example.com' },
            ],
          },
        },
      },
    });
    const iconClasses = Array.from(withContacts.container.querySelectorAll('footer ul svg')).map(
      (svg) => svg.getAttribute('class') ?? '',
    );
    expect(iconClasses).toHaveLength(5);
    expect(iconClasses[0]).toContain('text-info');
    expect(iconClasses[1]).toContain('text-success');
    expect(iconClasses[2]).toContain('text-info');
    expect(iconClasses[3]).toContain('text-success');
    expect(iconClasses[4]).toContain('text-secondary-foreground');
  });

  it('renders BrandLogo inline SVG by default, custom img when src is set, and falls back to SVG on error', () => {
    const { container, rerender } = render(<K.BrandLogo />);
    expect(container.querySelector('svg[data-brand-logo="true"]')).toBeTruthy();
    expect(container.querySelector('img[data-brand-logo="true"]')).toBeNull();

    rerender(<K.BrandLogo src="/custom-logo.png" />);
    const img = container.querySelector('img[data-brand-logo="true"]') as HTMLImageElement | null;
    expect(img).toBeTruthy();
    expect(img?.getAttribute('src')).toBe('/custom-logo.png');
    expect(container.querySelector('svg[data-brand-logo="true"]')).toBeNull();

    fireEvent.error(img as HTMLImageElement);
    expect(container.querySelector('svg[data-brand-logo="true"]')).toBeTruthy();
    expect(container.querySelector('img[data-brand-logo="true"]')).toBeNull();

    rerender(<K.BrandLogo src="/next-logo.png" />);
    expect(container.querySelector('img[data-brand-logo="true"]')?.getAttribute('src')).toBe(
      '/next-logo.png',
    );
  });

  it('enforces Tooltip warm-up delay, instant sequential switch, cooldown reset, and touch/hover-none suppression', () => {
    expect(K.Tooltip).toBe(Tooltip);
    vi.useFakeTimers();
    const origMatchMedia = window.matchMedia;
    let hoverNone = false;
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      value: vi.fn((query: string) => ({
        matches: query === '(hover: none)' ? hoverNone : false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    });

    const firePointer = (
      target: Element,
      type: 'pointerover' | 'pointerout',
      pointerType: 'mouse' | 'touch',
    ) => {
      const evt = new MouseEvent(type, { bubbles: true, cancelable: true });
      Object.defineProperty(evt, 'pointerType', { value: pointerType });
      act(() => {
        target.dispatchEvent(evt);
      });
    };

    try {
      render(
        <div>
          <Tooltip content="First tip">
            <button type="button">First</button>
          </Tooltip>
          <Tooltip content="Second tip">
            <button type="button">Second</button>
          </Tooltip>
        </div>,
      );
      const first = screen.getByRole('button', { name: 'First' });
      const second = screen.getByRole('button', { name: 'Second' });

      // Cold hover stays closed before 300ms and opens at 300ms with duration-150
      firePointer(first, 'pointerover', 'mouse');
      act(() => {
        vi.advanceTimersByTime(299);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();

      act(() => {
        vi.advanceTimersByTime(1);
      });
      const firstTip = screen.getByRole('tooltip');
      expect(firstTip.textContent).toBe('First tip');
      expect(firstTip.className).toContain('duration-150');
      expect(firstTip.style.transitionDuration).toBe('');

      // Moving to sibling within 450ms opens immediately (0ms) with transitionDuration: '0ms'
      firePointer(first, 'pointerout', 'mouse');
      expect(screen.queryByRole('tooltip')).toBeNull();
      act(() => {
        vi.advanceTimersByTime(200);
      });
      firePointer(second, 'pointerover', 'mouse');
      const secondTip = screen.getByRole('tooltip');
      expect(secondTip.textContent).toBe('Second tip');
      expect(secondTip.style.transitionDuration).toBe('0ms');

      // Cooldown resets after 450ms back to 300ms delay
      firePointer(second, 'pointerout', 'mouse');
      act(() => {
        vi.advanceTimersByTime(450);
      });
      firePointer(first, 'pointerover', 'mouse');
      act(() => {
        vi.advanceTimersByTime(299);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();
      act(() => {
        vi.advanceTimersByTime(1);
      });
      expect(screen.getByRole('tooltip').className).toContain('duration-150');
      firePointer(first, 'pointerout', 'mouse');
      act(() => {
        vi.advanceTimersByTime(450);
      });

      // Touch pointer and (hover: none) devices do not open
      firePointer(first, 'pointerover', 'touch');
      act(() => {
        vi.advanceTimersByTime(500);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();

      hoverNone = true;
      firePointer(first, 'pointerover', 'mouse');
      act(() => {
        vi.advanceTimersByTime(500);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();
    } finally {
      cleanup();
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      vi.useRealTimers();
      Object.defineProperty(window, 'matchMedia', { configurable: true, value: origMatchMedia });
    }
  });
});
