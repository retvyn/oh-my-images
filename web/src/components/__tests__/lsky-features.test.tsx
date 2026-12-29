import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { I18nextProvider } from 'react-i18next';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BlockPageRenderer } from '@/components/BlockPageRenderer';
import { i18n } from '@/lib/i18n';
import type * as T from '@/lib/types';
import enAdmin from '@/locales/en-US/admin.json';
import enCore from '@/locales/en-US/core.json';
import zhAdmin from '@/locales/zh-CN/admin.json';
import zhCore from '@/locales/zh-CN/core.json';
import { applyModularAppearance } from '@/stores/ui-store';

function flattenKeys(obj: Record<string, unknown>, prefix = ''): string[] {
  const out: string[] = [];
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      out.push(...flattenKeys(v as Record<string, unknown>, key));
    } else {
      out.push(key);
    }
  }
  return out.sort();
}

afterEach(() => {
  cleanup();
  applyModularAppearance(undefined, 'light');
});

describe('Modular appearance studio & page blocks', () => {
  it('maintains 100% zh-CN and en-US key parity across core.json and admin.json', () => {
    expect(flattenKeys(zhCore as Record<string, unknown>)).toEqual(
      flattenKeys(enCore as Record<string, unknown>),
    );
    expect(flattenKeys(zhAdmin as Record<string, unknown>)).toEqual(
      flattenKeys(enAdmin as Record<string, unknown>),
    );
  });

  it('renders visible modular page blocks, skips hidden blocks, and selects blocks in preview mode', () => {
    const onSelect = vi.fn();
    const blocks: T.PageBlockItem[] = [
      {
        id: 'blk-notice',
        type: 'notice_banner',
        visible: true,
        props: { text: 'Welcome Banner' },
      },
      {
        id: 'blk-hidden',
        type: 'notice_banner',
        visible: false,
        props: { text: 'Hidden Secret Banner' },
      },
      {
        id: 'blk-hero',
        type: 'hero',
        visible: true,
        props: { title: 'Cloud Gallery Hero', subtitle: 'Fast & Reliable', showUploadCard: false },
      },
      {
        id: 'blk-cta',
        type: 'cta_banner',
        visible: true,
        props: { title: 'Start Today', buttonLabel: 'Sign Up', buttonHref: '/register' },
      },
    ];

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <I18nextProvider i18n={i18n}>
        <QueryClientProvider client={qc}>
          <MemoryRouter>
            <BlockPageRenderer
              blocks={blocks}
              previewMode
              selectedId="blk-hero"
              onSelectBlock={onSelect}
            />
          </MemoryRouter>
        </QueryClientProvider>
      </I18nextProvider>,
    );

    expect(screen.getByText('Welcome Banner')).toBeTruthy();
    expect(screen.queryByText('Hidden Secret Banner')).toBeNull();
    expect(screen.getByText('Cloud Gallery Hero')).toBeTruthy();
    expect(screen.getByText('Start Today')).toBeTruthy();

    const heroBtn = screen.getByRole('button', { name: 'hero' });
    fireEvent.click(heroBtn);
    expect(onSelect).toHaveBeenCalledWith('blk-hero');
  });

  it('applies safe modular appearance tokens and rejects unsafe CSS payloads', () => {
    const cfg: T.SiteAppearanceConfig = {
      color_schemes: [
        { name: 'Light', background: '#fafafa', text: '#171717', accent: '#0a6c90' },
        { name: 'Dark', background: '#0a0a0a', text: '#ededed', accent: '#5fb4d9' },
      ],
      derived_schemes: [
        {
          name: 'Light',
          is_dark: false,
          text_contrast: 16.5,
          accent_contrast: 5.8,
          css_vars: {
            '--omi-primary-light': '#0a6c90',
            '--omi-bg-light': '#fafafa',
            '--evil': 'url(javascript:alert(1))',
            'not-a-var': '#ff0000',
          },
        },
      ],
      typography: {
        heading_font: 'Inter',
        body_font: 'Inter',
        radius: 'large',
        button_style: 'outline',
        shadow: 'elevated',
        border_scope: 'overlays',
        density: 'compact',
      },
      auth_page: {
        layout: 'split',
        background_images: [],
        background_video: '',
        effect_layer: true,
      },
      active_scheme_index: 0,
    };

    applyModularAppearance(cfg, 'light');
    const root = document.documentElement;
    expect(root.getAttribute('data-omi-radius')).toBe('large');
    expect(root.getAttribute('data-omi-shadow')).toBe('elevated');
    expect(root.getAttribute('data-omi-btn')).toBe('outline');
    expect(root.getAttribute('data-omi-density')).toBe('compact');
    expect(root.style.getPropertyValue('--omi-primary-light')).toBe('#0a6c90');
    expect(root.style.getPropertyValue('--omi-bg-light')).toBe('#fafafa');
    expect(root.style.getPropertyValue('--evil')).toBe('');

    applyModularAppearance(undefined, 'light');
    expect(root.getAttribute('data-omi-radius')).toBeNull();
    expect(root.getAttribute('data-omi-shadow')).toBeNull();
    expect(root.style.getPropertyValue('--omi-primary-light')).toBe('');
  });

  it('renders interactive carousel, real active authors, and per-block modular styling safely', () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    qc.setQueryData(['configs'], { installed: true, user: null });
    qc.setQueryData(
      ['public', 'explore', 'featured-blocks'],
      [
        {
          id: 'ph-1',
          short_key: 'k1',
          url: '/i/k1',
          thumbnail_url: '/i/k1?thumb=1',
          original_name: 'sunrise.png',
          title: 'Alpine Sunrise',
          mime_type: 'image/png',
          ext: 'png',
          size_bytes: 1024,
          width: 800,
          height: 600,
          visibility: 'public',
          created_at: '2026-12-20T00:00:00Z',
        },
        {
          id: 'ph-2',
          short_key: 'k2',
          url: '/i/k2',
          thumbnail_url: '/i/k2?thumb=1',
          original_name: 'glacier.png',
          title: 'Blue Glacier',
          mime_type: 'image/png',
          ext: 'png',
          size_bytes: 2048,
          width: 800,
          height: 600,
          visibility: 'public',
          created_at: '2026-12-21T00:00:00Z',
        },
      ],
    );
    qc.setQueryData(
      ['public', 'explore', 'active-authors', 8],
      [
        {
          id: 'u-1',
          username: 'alice',
          nickname: 'Alice Photo',
          avatar_url: '',
          bio: 'Landscape photographer',
          photo_count: 14,
          likes_count: 42,
        },
      ],
    );

    const blocks: T.PageBlockItem[] = [
      {
        id: 'blk-car',
        type: 'carousel',
        visible: true,
        props: {
          title: 'Featured Slides',
          autoplay: false,
          limit: 4,
          style: {
            bgMode: 'color',
            bgColor: '#f4f8f5',
            containerWidth: 'standard',
            paddingY: 'lg',
          },
        },
      },
      {
        id: 'blk-authors',
        type: 'active_authors',
        visible: true,
        props: {
          title: 'Top Contributors',
          limit: 8,
          style: {
            bgMode: 'gradient',
            bgGradient: 'linear-gradient(135deg, #e0f2fe 0%, #ecfeff 100%)',
            containerWidth: 'narrow',
            paddingY: 'sm',
          },
        },
      },
      {
        id: 'blk-unsafe',
        type: 'notice_banner',
        visible: true,
        props: {
          text: 'Sanitized Block',
          style: {
            bgMode: 'gradient',
            bgGradient: 'url(javascript:alert(1))',
            hideOnMobile: true,
          },
        },
      },
    ];

    const { rerender, container } = render(
      <I18nextProvider i18n={i18n}>
        <QueryClientProvider client={qc}>
          <MemoryRouter>
            <BlockPageRenderer blocks={blocks} />
          </MemoryRouter>
        </QueryClientProvider>
      </I18nextProvider>,
    );

    // Carousel starts on slide 1, advances to slide 2 via Next button and back via dot tab
    expect(screen.getByText('Alpine Sunrise')).toBeTruthy();
    expect(screen.getByText('1 / 2')).toBeTruthy();
    const tabs = screen.getAllByRole('tab');
    expect(tabs).toHaveLength(2);
    const secondTab = tabs[1];
    expect(secondTab).toBeDefined();
    if (secondTab) fireEvent.click(secondTab);
    expect(screen.getByText('Blue Glacier')).toBeTruthy();
    expect(screen.getByText('2 / 2')).toBeTruthy();

    // Active authors renders real contributor link and metrics
    expect(screen.getByText('Alice Photo')).toBeTruthy();
    const authorLink = screen.getByRole('link', { name: /Alice Photo/ });
    expect(authorLink.getAttribute('href')).toBe('/u/alice');

    // Per-block style classes & safe sanitization
    const carEl = container.querySelector('[data-block-id="blk-car"]');
    expect(carEl?.getAttribute('data-block-width')).toBe('standard');
    expect(carEl?.className).toContain('py-12');
    const carBox = carEl?.firstElementChild?.firstElementChild as HTMLElement | null;
    expect(carBox?.style.backgroundColor).toBeTruthy();

    const unsafeEl = container.querySelector('[data-block-id="blk-unsafe"]');
    expect(unsafeEl?.className).toContain('hidden md:block');
    const unsafeBox = unsafeEl?.firstElementChild?.firstElementChild as HTMLElement | null;
    expect(unsafeBox?.style.backgroundImage).toBe('');

    // Studio preview viewport simulation hides hideOnMobile block in mobile preview
    rerender(
      <I18nextProvider i18n={i18n}>
        <QueryClientProvider client={qc}>
          <MemoryRouter>
            <BlockPageRenderer blocks={blocks} previewMode previewViewport="mobile" />
          </MemoryRouter>
        </QueryClientProvider>
      </I18nextProvider>,
    );
    expect(screen.queryByText('Sanitized Block')).toBeNull();
  });

  it('supports carousel keyboard arrows, prev/next wrap, autoplay pause on hover, and sanitizes cta_banner hrefs', () => {
    vi.useFakeTimers();
    try {
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      qc.setQueryData(['configs'], { installed: true, user: null });
      qc.setQueryData(
        ['public', 'explore', 'featured-blocks'],
        [
          {
            id: 'ph-a',
            short_key: 'ka',
            url: '/i/ka',
            thumbnail_url: '/i/ka?thumb=1',
            original_name: 'one.png',
            title: 'Slide One',
            mime_type: 'image/png',
            ext: 'png',
            size_bytes: 512,
            width: 800,
            height: 600,
            visibility: 'public',
            created_at: '2026-12-20T00:00:00Z',
          },
          {
            id: 'ph-b',
            short_key: 'kb',
            url: '/i/kb',
            thumbnail_url: '/i/kb?thumb=1',
            original_name: 'two.png',
            title: 'Slide Two',
            mime_type: 'image/png',
            ext: 'png',
            size_bytes: 512,
            width: 800,
            height: 600,
            visibility: 'public',
            created_at: '2026-12-21T00:00:00Z',
          },
        ],
      );

      const blocks: T.PageBlockItem[] = [
        {
          id: 'car-auto',
          type: 'carousel',
          visible: true,
          props: { title: 'Auto Carousel', autoplay: true, limit: 4 },
        },
        {
          id: 'cta-xss',
          type: 'cta_banner',
          visible: true,
          props: {
            title: 'XSS Guard',
            buttonLabel: 'Blocked Action',
            buttonHref: 'javascript:alert(1)',
          },
        },
        {
          id: 'cta-ext',
          type: 'cta_banner',
          visible: true,
          props: {
            title: 'External Docs',
            buttonLabel: 'Open Docs',
            buttonHref: 'https://example.com/docs',
          },
        },
      ];

      render(
        <I18nextProvider i18n={i18n}>
          <QueryClientProvider client={qc}>
            <MemoryRouter>
              <BlockPageRenderer blocks={blocks} />
            </MemoryRouter>
          </QueryClientProvider>
        </I18nextProvider>,
      );

      const carousel = screen.getByRole('region', { name: 'Auto Carousel' });
      expect(screen.getByText('Slide One')).toBeTruthy();

      // Autoplay advances after 5s
      act(() => {
        vi.advanceTimersByTime(5000);
      });
      expect(screen.getByText('Slide Two')).toBeTruthy();

      // Hover pauses autoplay
      fireEvent.mouseEnter(carousel);
      act(() => {
        vi.advanceTimersByTime(10_000);
      });
      expect(screen.getByText('Slide Two')).toBeTruthy();

      // Keyboard ArrowLeft wraps back to Slide One, ArrowLeft again wraps to Slide Two
      fireEvent.keyDown(carousel, { key: 'ArrowLeft' });
      expect(screen.getByText('Slide One')).toBeTruthy();
      fireEvent.keyDown(carousel, { key: 'ArrowLeft' });
      expect(screen.getByText('Slide Two')).toBeTruthy();
      fireEvent.keyDown(carousel, { key: 'ArrowRight' });
      expect(screen.getByText('Slide One')).toBeTruthy();

      // CTA XSS sanitization & safe external link
      const blockedLink = screen.getByRole('link', { name: 'Blocked Action' });
      expect(blockedLink.getAttribute('href')).toBe('/register');
      const extLink = screen.getByRole('link', { name: 'Open Docs' });
      expect(extLink.getAttribute('href')).toBe('https://example.com/docs');
      expect(extLink.getAttribute('rel')).toContain('noopener');
    } finally {
      vi.useRealTimers();
    }
  });
});
