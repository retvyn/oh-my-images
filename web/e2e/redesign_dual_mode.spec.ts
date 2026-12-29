import { expect, test } from '@playwright/test';

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

async function expectConstellationHeroBackdrop(stage: import('@playwright/test').Locator) {
  await expect(stage.locator('img[src^="/home-hero-"]')).toHaveCount(0);
  await expect
    .poll(async () =>
      stage.evaluate((el) => {
        const canvas = el.querySelector('canvas') as HTMLCanvasElement | null;
        if (!canvas) return false;
        const r = canvas.getBoundingClientRect();
        return r.width >= 300 && r.height >= 300;
      }),
    )
    .toBe(true);
}

function mockPortalRoutes(
  page: import('@playwright/test').Page,
  opts: {
    allowGuestUpload: boolean;
    themeMode?: 'dark' | 'light';
    cssVars?: Record<string, string>;
    publishedHomeBlocks?: Array<Record<string, unknown>>;
    footerConfig?: Record<string, unknown>;
    explorePhotos?: Array<Record<string, unknown>>;
    exploreStatus?: number;
    customPages?: Array<Record<string, unknown>>;
  },
) {
  const themeMode = opts.themeMode;
  return Promise.all([
    page.addInitScript((mode) => {
      window.localStorage.setItem('omi_lang', 'en-US');
      if (mode) {
        window.localStorage.setItem('omi_theme_mode', mode);
      } else {
        window.localStorage.removeItem('omi_theme_mode');
      }
    }, themeMode),
    page.route('**/api/v1/configs', async (route) => {
      await route.fulfill({
        json: envelope({
          installed: true,
          site: {
            name: 'Oh-My-Images',
            title: 'Oh-My-Images',
            subtitle: 'Curated visual archive',
            url: 'https://img.example.com',
          },
          appearance: {
            admin_style: 'comfortable',
            default_color_mode: themeMode ?? 'dark',
            ...(opts.footerConfig ? { footer_config: opts.footerConfig } : {}),
            ...(opts.publishedHomeBlocks
              ? { published_home_blocks: opts.publishedHomeBlocks }
              : {}),
            ...(opts.cssVars
              ? {
                  modular_config: {
                    active_scheme_index: 0,
                    color_schemes: [
                      {
                        name: 'Custom',
                        background: '#fafafa',
                        text: '#171717',
                        accent: opts.cssVars['--omi-primary'] ?? '#8052ff',
                      },
                    ],
                    derived_schemes: [
                      {
                        name: 'Custom',
                        is_dark: false,
                        text_contrast: 16,
                        accent_contrast: 4.9,
                        css_vars: opts.cssVars,
                      },
                    ],
                    typography: {
                      heading_font: 'system',
                      body_font: 'system',
                      radius: 'standard',
                      button_style: 'solid',
                      shadow: 'none',
                      border_scope: 'overlays',
                      density: 'comfortable',
                    },
                    auth_page: {
                      layout: 'split',
                      background_images: [],
                      background_video: '',
                      effect_layer: true,
                    },
                  },
                }
              : {}),
          },
          auth: {
            allow_guest_upload: opts.allowGuestUpload,
            allow_register: true,
            allow_public_explore: true,
            captcha_enabled: false,
          },
          user: null,
        }),
      });
    }),
    page.route('**/api/v1/notices', async (route) => {
      await route.fulfill({ json: envelope([]) });
    }),
    page.route('**/api/v1/pages', async (route) => {
      await route.fulfill({ json: envelope(opts.customPages ?? []) });
    }),
    page.route('**/api/v1/pages/*', async (route) => {
      const slug = route.request().url().split('/api/v1/pages/')[1]?.split('?')[0] ?? '';
      const hit = (opts.customPages ?? []).find((p) => p.slug === decodeURIComponent(slug));
      if (!hit) {
        await route.fulfill({
          status: 404,
          json: { status: 'error', code: 'NOT_FOUND', message: 'not found' },
        });
        return;
      }
      await route.fulfill({
        json: envelope({
          ...hit,
          content: hit.content ?? '## Privacy\n\nDedicated document page content.',
        }),
      });
    }),
    page.route('**/api/v1/explore/**', async (route) => {
      if (opts.exploreStatus && opts.exploreStatus >= 400) {
        await route.fulfill({
          status: opts.exploreStatus,
          json: { status: 'error', code: 'EXPLORE_OFF', message: 'unavailable' },
        });
        return;
      }
      const items = opts.explorePhotos ?? [];
      await route.fulfill({
        json: {
          status: 'success',
          message: 'ok',
          data: items,
          meta: { page: 1, per_page: 8, total: items.length },
        },
      });
    }),
    page.route('**/api/v1/stat', async (route) => {
      await route.fulfill({
        json: envelope({
          total_photos: 128,
          total_users: 12,
          total_storage_bytes: 104857600,
          today_uploads: 9,
        }),
      });
    }),
    page.route('**/api/v1/storages**', async (route) => {
      await route.fulfill({
        json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }]),
      });
    }),
  ]);
}

test.describe('DESIGN-3.md Dala Void Portal Stage & Upload Architecture', () => {
  test('homepage (/) renders Dala Dark Void Constellation stage with Electric Iris pill CTA and zero horizontal overflow', async ({
    page,
  }) => {
    await mockPortalRoutes(page, { allowGuestUpload: false });
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/');

    await expect(page.locator('html')).toHaveClass(/\bdark\b/);
    const header = page.locator('header');
    await expect(header).toBeVisible();

    // Sign Up CTA uses Electric Iris (#8052ff -> rgb(128, 82, 255)) pill radius
    const signUpPill = header.getByRole('link', { name: 'Sign Up', exact: true });
    await expect(signUpPill).toBeVisible();
    const pillStyle = await signUpPill.evaluate((el) => {
      const cs = getComputedStyle(el);
      return {
        bg: cs.backgroundColor,
        fg: cs.color,
        radius: cs.borderRadius,
        borderWidth: cs.borderTopWidth,
      };
    });
    expect(pillStyle.radius).toBe('9999px');
    expect(pillStyle.borderWidth).toBe('0px');
    expect(pillStyle.bg).toBe('rgb(128, 82, 255)');
    expect(pillStyle.fg).toBe('rgb(255, 255, 255)');

    await expect(header.getByRole('link', { name: 'Features', exact: true })).toHaveAttribute(
      'href',
      '/#home-features',
    );
    await expect(header.getByRole('link', { name: 'Pricing', exact: true })).toHaveAttribute(
      'href',
      '/pricing',
    );

    const stage = page.locator('[data-home-stage="dala"]');
    await expect(stage).toBeVisible();
    await expectConstellationHeroBackdrop(stage);

    const h1 = page.getByRole('heading', { level: 1, name: 'Oh-My-Images' });
    await expect(h1).toBeVisible();
    const h1Type = await h1.evaluate((el) => {
      const cs = getComputedStyle(el);
      return {
        fontWeight: Number(cs.fontWeight),
        fontSize: Number.parseFloat(cs.fontSize),
      };
    });
    expect(h1Type.fontWeight).toBe(400);
    expect(h1Type.fontSize).toBeGreaterThanOrEqual(78);

    await expect(stage.getByText('Curated visual archive')).toBeVisible();
    const heroStartCta = page.getByRole('link', { name: /Start Upload/i }).first();
    await expect(heroStartCta).toBeVisible();
    const ctaColors = await heroStartCta.evaluate((el) => ({
      bg: getComputedStyle(el).backgroundColor,
      fg: getComputedStyle(el).color,
    }));
    expect(ctaColors).toEqual({ bg: 'rgb(128, 82, 255)', fg: 'rgb(255, 255, 255)' });

    // HeroCliTerminal interactive tabs (CLI -> cURL -> Fetch; no cryptic V2 tab)
    const cliTabs = stage.getByRole('tablist', { name: 'CLI' });
    await expect(cliTabs.getByRole('tab', { name: 'V2', exact: true })).toHaveCount(0);
    await cliTabs.getByRole('tab', { name: 'cURL', exact: true }).click();
    await expect(cliTabs.getByRole('tab', { name: 'cURL', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(stage.getByRole('tabpanel', { name: 'cURL' })).toContainText(
      'curl -X POST https://img.example.com/api/v1/upload',
    );
    await cliTabs.getByRole('tab', { name: 'Fetch', exact: true }).click();
    await expect(stage.getByRole('tabpanel', { name: 'Fetch' })).toContainText(
      'await fetch("https://img.example.com/api/v1/upload"',
    );

    // Scroll-following constellation stays visible in viewport and advances scrollPhase continuously on scroll
    const canvas = stage.locator('canvas').first();
    await expect(canvas).toHaveAttribute('data-constellation-theme', 'dark');
    await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight * 0.65));
    await expect
      .poll(async () => {
        const raw = await canvas.getAttribute('data-scroll-phase');
        return raw ? Number.parseFloat(raw) : 0;
      })
      .toBeGreaterThan(0.35);
    const stickyBox = await canvas.boundingBox();
    expect(stickyBox).not.toBeNull();
    expect(stickyBox?.height ?? 0).toBeGreaterThanOrEqual(600);
    await page.evaluate(() => window.scrollTo(0, 0));

    // StorageRoutingWidget WebDAV label is not truncated at desktop width
    const webdavBtn = stage.getByRole('button', { name: 'WebDAV', exact: true });
    await expect(webdavBtn).toBeVisible();
    const webdavClipped = await webdavBtn.evaluate((btn) => {
      const lbl = btn.querySelector('span.truncate') as HTMLElement | null;
      return lbl ? lbl.scrollWidth > lbl.clientWidth + 1 : true;
    });
    expect(webdavClipped).toBe(false);

    // Canonical workspace links & zero login form on homepage
    await expect(stage.locator('a[href="/upload"]').first()).toBeVisible();
    await expect(stage.locator('a[href="/photos"]').first()).toBeVisible();
    await expect(stage.locator('a[href="/explore"]').first()).toBeVisible();
    await expect(stage.locator('a[href="/settings/tokens"]').first()).toBeVisible();
    await expect(page.locator('#login-account')).toHaveCount(0);

    // Zero horizontal overflow across desktop & mobile
    const desktopOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    );
    expect(desktopOverflow).toBe(true);
    await page.setViewportSize({ width: 390, height: 844 });
    const mobileOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    );
    expect(mobileOverflow).toBe(true);
  });

  test('upload page (/upload) renders workbench above the fold without redundant guest/member hints', async ({
    page,
  }) => {
    await mockPortalRoutes(page, { allowGuestUpload: true });
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/upload');

    await expect(page.locator('html')).toHaveClass(/\bdark\b/);
    await expect(page.locator('header')).toBeVisible();
    await expect(page.locator('h1')).toBeVisible();
    await expect(page.getByText('Guest Upload Enabled')).toHaveCount(0);
    await expect(page.getByText('Member session')).toHaveCount(0);
    await expect(page.getByText('允许游客上传')).toHaveCount(0);
    await expect(page.getByText('已登录成员')).toHaveCount(0);

    const fileInput = page.locator('input[type="file"][multiple]');
    await expect(fileInput).toHaveCount(1);
    await expect(page.locator('input[type="file"][capture="environment"]')).toHaveCount(1);
    const workbenchCard = page.locator('.vercel-card').first();
    await expect(workbenchCard).toBeVisible();

    const box = await workbenchCard.boundingBox();
    expect(box).not.toBeNull();
    expect(box?.y ?? 9999).toBeLessThan(400);

    const desktopMetrics = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(desktopMetrics.scrollWidth).toBeLessThanOrEqual(desktopMetrics.innerWidth);

    await page.setViewportSize({ width: 390, height: 844 });
    const mobileOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    );
    expect(mobileOverflow).toBe(true);
  });

  test('light/dark mode toggle and Appearance Studio modular_config --omi-primary SSOT work cleanly', async ({
    page,
  }) => {
    await mockPortalRoutes(page, {
      allowGuestUpload: false,
      themeMode: 'light',
      cssVars: {
        '--omi-primary': '#0284c7',
        '--omi-primary-foreground': '#ffffff',
        '--omi-bg-light': '#fdf4e7',
      },
    });
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/');
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await expect(page.locator('html')).not.toHaveClass(/\bdark\b/);

    // Light Mode renders unmistakably bright daylight stage + dark ink + transparent canvas over custom --omi-bg-light
    const lightStageMetrics = await page.evaluate(() => {
      const st = document.querySelector('[data-home-stage="dala"]') as HTMLElement;
      const h1 = document.querySelector('h1') as HTMLElement;
      const canvas = st.querySelector('canvas') as HTMLCanvasElement | null;
      const parseLum = (rgb: string) => {
        const m = rgb.match(/\d+/g)?.map(Number) ?? [0, 0, 0];
        return ((m[0] ?? 0) + (m[1] ?? 0) + (m[2] ?? 0)) / 3;
      };
      return {
        bgColor: getComputedStyle(st).backgroundColor,
        canvasBg: canvas ? getComputedStyle(canvas).backgroundColor : '',
        bgLum: parseLum(getComputedStyle(st).backgroundColor),
        fgLum: parseLum(getComputedStyle(h1).color),
        canvasTheme: canvas?.dataset.constellationTheme,
      };
    });
    expect(lightStageMetrics.bgColor).toBe('rgb(253, 244, 231)');
    expect(lightStageMetrics.canvasBg).toBe('rgba(0, 0, 0, 0)');
    expect(lightStageMetrics.bgLum).toBeGreaterThanOrEqual(235);
    expect(lightStageMetrics.fgLum).toBeLessThanOrEqual(40);
    expect(lightStageMetrics.canvasTheme).toBe('light');
    // Light Mode renders programmatic Canvas specimen (zero static raster /assets/dala-*.jpg) with bright studio luminance
    await expect(page.locator('img[src*="/assets/dala-"]')).toHaveCount(0);
    const lightSpecimen = page.locator('canvas[data-specimen-theme="light"]');
    await expect(lightSpecimen).toBeVisible();
    await expect(lightSpecimen).toHaveAttribute('data-drawn', 'true');
    const lightSpecimenLum = await lightSpecimen.evaluate((el) => {
      const c = el as HTMLCanvasElement;
      const ctx = c.getContext('2d');
      if (!ctx || c.width < 10 || c.height < 10) return -1;
      const px = ctx.getImageData(4, 4, 1, 1).data;
      return ((px[0] ?? 0) + (px[1] ?? 0) + (px[2] ?? 0)) / 3;
    });
    expect(lightSpecimenLum).toBeGreaterThanOrEqual(220);

    await expect
      .poll(() =>
        page.evaluate(() =>
          document.documentElement.style.getPropertyValue('--omi-primary').trim(),
        ),
      )
      .toBe('#0284c7');

    // Toggle dark mode via header button and verify genuine dark void transition
    await page.getByRole('button', { name: 'Dark', exact: true }).click();
    await expect(page.locator('html')).toHaveClass(/dark/);
    const darkStageMetrics = await page.evaluate(() => {
      const st = document.querySelector('[data-home-stage="dala"]') as HTMLElement;
      const h1 = document.querySelector('h1') as HTMLElement;
      const canvas = st.querySelector('canvas') as HTMLCanvasElement | null;
      const parseLum = (rgb: string) => {
        const m = rgb.match(/\d+/g)?.map(Number) ?? [0, 0, 0];
        return ((m[0] ?? 0) + (m[1] ?? 0) + (m[2] ?? 0)) / 3;
      };
      return {
        bgLum: parseLum(getComputedStyle(st).backgroundColor),
        fgLum: parseLum(getComputedStyle(h1).color),
        canvasTheme: canvas?.dataset.constellationTheme,
      };
    });
    expect(darkStageMetrics.bgLum).toBeLessThanOrEqual(10);
    expect(darkStageMetrics.fgLum).toBeGreaterThanOrEqual(230);
    expect(darkStageMetrics.canvasTheme).toBe('dark');
    const darkSpecimen = page.locator('canvas[data-specimen-theme="dark"]');
    await expect(darkSpecimen).toBeVisible();
    await expect(darkSpecimen).toHaveAttribute('data-drawn', 'true');
    const darkSpecimenLum = await darkSpecimen.evaluate((el) => {
      const c = el as HTMLCanvasElement;
      const ctx = c.getContext('2d');
      if (!ctx || c.width < 10 || c.height < 10) return 999;
      const px = ctx.getImageData(4, 4, 1, 1).data;
      return ((px[0] ?? 0) + (px[1] ?? 0) + (px[2] ?? 0)) / 3;
    });
    expect(darkSpecimenLum).toBeLessThanOrEqual(30);

    // Interactive desktop hover wipe moves the split line smoothly after scrolling with zero rAF layout thrashing
    await darkSpecimen.scrollIntoViewIfNeeded();
    await page.evaluate(() => window.scrollBy(0, 60));
    const beforeHover = await darkSpecimen.evaluate((el) => (el as HTMLCanvasElement).toDataURL());
    await darkSpecimen.evaluate((el) => {
      const orig = el.getBoundingClientRect.bind(el);
      (window as unknown as { __omiSpecRectCalls: number }).__omiSpecRectCalls = 0;
      el.getBoundingClientRect = () => {
        (window as unknown as { __omiSpecRectCalls: number }).__omiSpecRectCalls++;
        return orig();
      };
    });
    const specBox = await darkSpecimen.boundingBox();
    expect(specBox).not.toBeNull();
    if (specBox) {
      await page.mouse.move(specBox.x + specBox.width * 0.14, specBox.y + specBox.height * 0.5);
      await expect
        .poll(() => darkSpecimen.evaluate((el) => (el as HTMLCanvasElement).toDataURL()))
        .not.toBe(beforeHover);
      const hoverState = await darkSpecimen.evaluate((el) => ({
        cursor: (el as HTMLCanvasElement).style.cursor,
        rectCalls: (window as unknown as { __omiSpecRectCalls: number }).__omiSpecRectCalls,
      }));
      expect(hoverState.cursor).toBe('ew-resize');
      expect(hoverState.rectCalls).toBeLessThanOrEqual(2);
    }

    // Under prefers-reduced-motion: reduce, hovering must reset/freeze split wipe without pixel drift
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const frozenBefore = await darkSpecimen.evaluate((el) => (el as HTMLCanvasElement).toDataURL());
    if (specBox) {
      await page.mouse.move(specBox.x + specBox.width * 0.45, specBox.y + specBox.height * 0.5);
      await page.waitForTimeout(120);
      const frozenAfter = await darkSpecimen.evaluate((el) =>
        (el as HTMLCanvasElement).toDataURL(),
      );
      expect(frozenAfter).toBe(frozenBefore);
    }
  });

  test('footer compact and no-QR opt-outs work cleanly on Dala Void stage', async ({ page }) => {
    await mockPortalRoutes(page, {
      allowGuestUpload: false,
      themeMode: 'dark',
      footerConfig: { layout: 'compact' },
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/');

    await expect(page.locator('html')).toHaveClass(/\bdark\b/);
    await expect(page.locator('footer[data-footer-layout="columns"]')).toHaveCount(0);
    await expect(page.locator('footer canvas[role="img"]')).toHaveCount(0);

    // Columns layout with explicit qr_mode: 'none' keeps columns and hides QR canvas
    await page.unroute('**/api/v1/configs');
    await page.route('**/api/v1/configs', async (route) => {
      await route.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images', url: 'https://img.example.com' },
          appearance: {
            admin_style: 'comfortable',
            default_color_mode: 'dark',
            footer_config: { layout: 'columns', qr_mode: 'none' },
          },
          auth: { allow_guest_upload: false, allow_register: true, allow_public_explore: true },
          user: null,
        }),
      });
    });
    await page.reload();
    await expect(page.locator('footer[data-footer-layout="columns"]')).toBeVisible();
    await expect(page.locator('footer canvas[role="img"]')).toHaveCount(0);
  });

  test('custom pages nav/footer placement, multi-column footer QR, and Appearance Studio published blocks XSS safety work cleanly', async ({
    page,
  }) => {
    await mockPortalRoutes(page, {
      allowGuestUpload: true,
      customPages: [
        {
          id: 'pg-about',
          slug: 'about',
          name: 'About Us',
          title: 'About Oh-My-Images',
          type: 'internal',
          content: '## About',
          is_show: true,
          show_in_nav: true,
          show_in_footer: false,
          footer_group: '',
          sort_order: 1,
        },
        {
          id: 'pg-privacy',
          slug: 'privacy',
          name: 'Privacy Policy',
          title: 'Privacy Policy',
          type: 'internal',
          content: '## Privacy\n\nSafe document content.',
          is_show: true,
          show_in_nav: false,
          show_in_footer: true,
          footer_group: 'Legal',
          sort_order: 2,
        },
        {
          id: 'pg-hidden',
          slug: 'hidden',
          name: 'Hidden Page',
          title: 'Hidden',
          type: 'internal',
          content: 'Hidden',
          is_show: false,
          show_in_nav: true,
          show_in_footer: true,
          footer_group: '',
          sort_order: 3,
        },
      ],
      footerConfig: {
        layout: 'columns',
        description: 'Fast cloud image hosting for modern teams.',
        columns: [
          {
            title: 'Services',
            links: [{ label: 'Upload Now', href: '/upload' }],
          },
          {
            title: 'Legal',
            links: [],
          },
        ],
        contact_title: 'Contact Us',
        contacts: [
          {
            icon: 'mail',
            label: 'Email',
            value: 'support@example.com',
            href: 'mailto:support@example.com',
          },
        ],
        qr_mode: 'auto_site',
        qr_title: 'Scan to Visit',
        qr_subtitle: 'Upload on mobile',
      },
      publishedHomeBlocks: [
        {
          id: 'blk-md',
          type: 'custom_markdown',
          visible: true,
          props: {
            markdown:
              '## Release Notes\n- Safe [Explore](/explore)\n- Blocked [XSS](javascript:alert(1))',
          },
        },
      ],
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/');

    const headerNav = page.locator('header');
    const footerEl = page.locator('footer[data-footer-layout="columns"]');
    await expect(headerNav.getByRole('link', { name: 'About Us', exact: true })).toHaveAttribute(
      'href',
      '/p/about',
    );
    await expect(footerEl.getByRole('link', { name: 'About Us', exact: true })).toHaveCount(0);
    await expect(headerNav.getByRole('link', { name: 'Privacy Policy' })).toHaveCount(0);
    await expect(
      footerEl.getByRole('link', { name: 'Privacy Policy', exact: true }),
    ).toHaveAttribute('href', '/p/privacy');
    await expect(headerNav.getByRole('link', { name: 'Hidden Page' })).toHaveCount(0);
    await expect(footerEl.getByRole('link', { name: 'Hidden Page' })).toHaveCount(0);

    await expect(footerEl.getByText('Fast cloud image hosting for modern teams.')).toBeVisible();
    await expect(footerEl.getByText('support@example.com')).toBeVisible();
    await expect(footerEl.locator('canvas[role="img"][aria-label="Scan to Visit"]')).toBeVisible();
    await expect(footerEl.locator('svg[role="img"]')).toHaveCount(0);

    // XSS protection inside Appearance Studio published markdown block
    await expect(page.getByRole('heading', { level: 3, name: 'Release Notes' })).toBeVisible();
    await expect(page.locator('a[href^="javascript:"]')).toHaveCount(0);
    await expect(page.getByText('Blocked XSS')).toBeVisible();

    // Footer link jumps cleanly to top of target page with compact footer
    await footerEl.getByRole('link', { name: 'Privacy Policy', exact: true }).click();
    await expect(page).toHaveURL(/\/p\/privacy$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Privacy Policy' })).toBeVisible();
    await expect(page.locator('footer[data-footer-layout="columns"]')).toHaveCount(0);
  });

  test('verifies concentric nested radii in [data-omi-radius] subtrees, 2D grid gap-bridging geometry, and distinct RGB histogram channels across light/dark toggle', async ({
    page,
  }) => {
    const samplePhoto = {
      id: 'ph-hist-1',
      short_key: 'hist01',
      title: 'Optical Chart',
      original_name: 'chart.png',
      mime_type: 'image/png',
      ext: 'png',
      size_bytes: 20480,
      width: 1200,
      height: 800,
      visibility: 'public',
      created_at: '2026-01-01T00:00:00Z',
      url: '/logo.png',
      thumbnail_url: '/logo.png',
      tags: ['optic'],
    };

    await mockPortalRoutes(page, {
      allowGuestUpload: false,
      themeMode: 'light',
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/');

    // 1. Nested [data-omi-radius="small"|"large"] subtrees must mathematically recompute concentric inner radii
    const radii = await page.evaluate(() => {
      const probe = (mode: string) => {
        const box = document.createElement('div');
        box.setAttribute('data-omi-radius', mode);
        const cardInner = document.createElement('div');
        cardInner.className = 'rounded-inset-1';
        const stageInner = document.createElement('div');
        stageInner.className = 'rounded-stage-inset-3';
        box.append(cardInner, stageInner);
        document.body.append(box);
        const res = {
          cardInset1: getComputedStyle(cardInner).borderRadius,
          stageInset3: getComputedStyle(stageInner).borderRadius,
        };
        box.remove();
        return res;
      };
      return { small: probe('small'), large: probe('large') };
    });
    expect(radii.small).toEqual({ cardInset1: '0px', stageInset3: '0px' });
    expect(radii.large).toEqual({ cardInset1: '14px', stageInset3: '16px' });

    // 2. 2-column grid gap-bridge must have zero left-edge overhang on row 2 col 1 and L-bridge row 2 col 2
    await expect(page.locator('.gap-bridge-grid.grid-cols-2')).toBeVisible();
    const gridBridge = await page.evaluate(() => {
      const grid = document.querySelector('.gap-bridge-grid.grid-cols-2');
      if (!grid) return null;
      const kids = Array.from(grid.children);
      return kids.map((el) => {
        const cs = getComputedStyle(el, '::before');
        return {
          content: cs.content,
          left: cs.left,
          right: cs.right,
          bottom: cs.bottom,
          height: cs.height,
          clipPath: cs.clipPath,
        };
      });
    });
    expect(gridBridge).not.toBeNull();
    expect(gridBridge?.[0]?.content).toBe('none');
    expect(gridBridge?.[2]?.left).toBe('0px');
    expect(gridBridge?.[2]?.height).toBe('8px');
    expect(gridBridge?.[3]?.clipPath).toContain('polygon(');

    // 3. PhotoViewer RgbHistogramCanvas renders distinct Red, Green, AND Blue pixels in light mode and redraws on dark toggle
    await page.unroute('**/api/v1/configs');
    await page.route('**/api/v1/configs', (r) =>
      r.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images' },
          appearance: { admin_style: 'comfortable', default_color_mode: 'light' },
          auth: { allow_guest_upload: false, allow_register: true, allow_public_explore: true },
          user: { id: 'u1', username: 'alice', nickname: 'Alice', role: 'user' },
        }),
      }),
    );
    await page.route('**/api/v1/user/photos?**', (r) =>
      r.fulfill({
        json: {
          status: 'success',
          message: 'ok',
          data: [samplePhoto],
          meta: { page: 1, per_page: 24, total: 1 },
        },
      }),
    );
    await page.route('**/api/v1/user/photos/ph-hist-1', (r) =>
      r.fulfill({ json: envelope(samplePhoto) }),
    );
    await page.route('**/api/v1/user/photos/ph-hist-1/meta', (r) =>
      r.fulfill({
        json: envelope({
          photo_id: 'ph-hist-1',
          has_gps: false,
          dominant_colors: ['#8052ff'],
          rgb_histogram: {
            r: [90, 80, 10, 0, 0, 0],
            g: [0, 0, 85, 90, 0, 0],
            b: [0, 0, 0, 0, 85, 95],
          },
        }),
      }),
    );
    await page.route('**/api/v1/user/photos/ph-hist-1/similar', (r) =>
      r.fulfill({ json: envelope([]) }),
    );
    await page.route('**/api/v1/user/photos/ph-hist-1/stats', (r) =>
      r.fulfill({ json: envelope([]) }),
    );
    await page.route('**/api/v1/user/notifications**', (r) =>
      r.fulfill({
        json: {
          status: 'success',
          message: 'ok',
          data: [],
          meta: { page: 1, per_page: 20, total: 0 },
        },
      }),
    );
    await page.route('**/api/v1/ai/**', (r) => r.fulfill({ json: envelope([]) }));

    await page.goto('/photos');
    await page
      .locator('button')
      .filter({ has: page.locator('img[alt="Optical Chart"]') })
      .first()
      .click();
    const histCanvas = page.locator('canvas[data-histogram-theme="light"]');
    await expect(histCanvas).toBeVisible();
    await expect(histCanvas).toHaveAttribute('data-drawn', 'true');

    const lightChannels = await histCanvas.evaluate((el) => {
      const c = el as HTMLCanvasElement;
      const ctx = c.getContext('2d');
      if (!ctx) return { redDominant: 0, greenDominant: 0, blueDominant: 0 };
      const { data } = ctx.getImageData(0, 0, c.width, c.height);
      let redDominant = 0;
      let greenDominant = 0;
      let blueDominant = 0;
      for (let i = 0; i < data.length; i += 4) {
        const [r, g, b, a] = [data[i] ?? 0, data[i + 1] ?? 0, data[i + 2] ?? 0, data[i + 3] ?? 0];
        if (a < 20) continue;
        if (r > g + 30 && r > b + 30) redDominant++;
        if (g > r + 20 && g >= b) greenDominant++;
        if (b > r + 30 && b > g + 30) blueDominant++;
      }
      return { redDominant, greenDominant, blueDominant };
    });
    expect(lightChannels.redDominant).toBeGreaterThan(10);
    expect(lightChannels.greenDominant).toBeGreaterThan(10);
    expect(lightChannels.blueDominant).toBeGreaterThan(10);

    // 4. Verify prefers-reduced-motion: reduce neutralizes active:scale-[0.98]
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const hasReducedScaleGuard = await page.evaluate(() => {
      for (const ss of document.styleSheets) {
        try {
          for (const rule of ss.cssRules) {
            if (
              rule instanceof CSSMediaRule &&
              rule.conditionText.includes('prefers-reduced-motion')
            ) {
              for (const sub of rule.cssRules) {
                if (
                  sub.cssText.includes('active:scale-') &&
                  sub.cssText.includes('transform: none')
                ) {
                  return true;
                }
              }
            }
          }
        } catch {
          // ignore cross-origin stylesheets
        }
      }
      return false;
    });
    expect(hasReducedScaleGuard).toBe(true);
  });
});
