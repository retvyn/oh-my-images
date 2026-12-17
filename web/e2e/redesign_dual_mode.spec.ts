import { expect, test } from '@playwright/test';

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

async function expectPrismHeroBackdrop(hero: import('@playwright/test').Locator) {
  await expect(hero.locator('img[src^="/home-hero-"]')).toHaveCount(0);
  await expect
    .poll(async () =>
      hero.evaluate((el) => {
        const canvas = el.querySelector('canvas[data-ready]') as HTMLCanvasElement | null;
        const fallbackEl =
          el.querySelector('[data-prism-fallback="true"]') ??
          canvas?.parentElement?.querySelector('svg') ??
          el.querySelector(':scope > div[aria-hidden="true"] svg');
        const fillsHero = (node: Element | null | undefined) => {
          if (!node) return false;
          const r = node.getBoundingClientRect();
          return r.width >= 300 && r.height >= 300;
        };
        return (
          (canvas?.dataset.ready === 'true' && fillsHero(canvas)) ||
          (Boolean(fallbackEl) && fillsHero(fallbackEl))
        );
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
    home?: Record<string, unknown>;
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
    page.route('**/api/v2/configs', async (route) => {
      await route.fulfill({
        json: envelope({
          installed: true,
          site: {
            name: 'Oh-My-Images',
            title: 'Oh-My-Images',
            subtitle: 'Curated visual archive',
            url: 'https://img.example.com',
          },
          appearance: opts.footerConfig
            ? {
                admin_style: 'comfortable',
                default_color_mode: 'light',
                footer_config: opts.footerConfig,
              }
            : undefined,
          auth: {
            allow_guest_upload: opts.allowGuestUpload,
            allow_register: true,
            allow_public_explore: true,
            captcha_enabled: false,
          },
          theme:
            opts.cssVars || opts.home
              ? {
                  id: 'ocean-blue',
                  name: 'Ocean Blue',
                  payload: {
                    ...(opts.cssVars ? { css_vars: opts.cssVars } : {}),
                    ...(opts.home ? { home: opts.home } : {}),
                  },
                }
              : undefined,
          user: null,
        }),
      });
    }),
    page.route('**/api/v2/notices', async (route) => {
      await route.fulfill({ json: envelope([]) });
    }),
    page.route('**/api/v2/pages', async (route) => {
      await route.fulfill({ json: envelope(opts.customPages ?? []) });
    }),
    page.route('**/api/v2/pages/*', async (route) => {
      const slug = route.request().url().split('/api/v2/pages/')[1]?.split('?')[0] ?? '';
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
    page.route('**/api/v2/explore/**', async (route) => {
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
    page.route('**/api/v2/stat', async (route) => {
      await route.fulfill({
        json: envelope({
          total_photos: 128,
          total_users: 12,
          total_storage_bytes: 104857600,
          today_uploads: 9,
        }),
      });
    }),
    page.route('**/api/v2/storages**', async (route) => {
      await route.fulfill({
        json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }]),
      });
    }),
  ]);
}

test.describe('Vercel Portal Homepage & Upload Page Architecture', () => {
  test('homepage (/) always renders dedicated product landing page with new logo and zero horizontal overflow', async ({
    page,
  }) => {
    await mockPortalRoutes(page, { allowGuestUpload: false });
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/');

    await expect(page.locator('html')).not.toHaveClass(/\bdark\b/);
    const header = page.locator('header');
    await expect(header).toBeVisible();
    await expect(header).not.toHaveClass(/\bglass-nav\b/);
    // Full-width sticky borderless top bar (no floating boxed pill)
    const headerBox = await header.boundingBox();
    const bodyWidth = await page.evaluate(() => document.body.getBoundingClientRect().width);
    expect(headerBox?.x).toBe(0);
    expect(headerBox?.width).toBe(bodyWidth);
    expect(headerBox?.width ?? 0).toBeGreaterThanOrEqual(1400);
    const headerStyle = await header.evaluate((el) => {
      const cs = getComputedStyle(el);
      return {
        borderRadius: cs.borderRadius,
        borderBottomWidth: cs.borderBottomWidth,
        position: cs.position,
      };
    });
    expect(headerStyle).toEqual({
      borderRadius: '0px',
      borderBottomWidth: '0px',
      position: 'sticky',
    });
    // Nav Sign Up CTA is a filled monochrome pill (never loud yellow)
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
    expect(pillStyle.bg).toBe('rgb(23, 23, 23)');
    expect(pillStyle.bg).not.toBe('rgb(228, 242, 34)');
    expect(pillStyle.fg).toBe('rgb(255, 255, 255)');
    // Top navigation bar displays Features (#home-features) and Pricing (/plans) even when logged out
    await expect(header.getByRole('link', { name: 'Features', exact: true })).toHaveAttribute(
      'href',
      '/#home-features',
    );
    await expect(header.getByRole('link', { name: 'Pricing', exact: true })).toHaveAttribute(
      'href',
      '/plans',
    );
    const hero = page.locator('.hero-atmosphere').first();
    await expect(hero).toBeVisible();
    // Drafting hero renders VercelPrismCanvas (WebGL2 canvas or SVG fallback) instead of static hero photo
    await expectPrismHeroBackdrop(hero);
    const h1 = page.getByRole('heading', { level: 1, name: 'Oh-My-Images' });
    await expect(h1).toBeVisible();
    const h1Type = await h1.evaluate((el) => {
      const cs = getComputedStyle(el);
      return {
        fontFamily: cs.fontFamily,
        fontWeight: Number(cs.fontWeight),
        fontSize: Number.parseFloat(cs.fontSize),
        features: cs.fontFeatureSettings,
      };
    });
    expect(h1Type.fontFamily).toContain('Geist');
    expect(h1Type.fontWeight).toBeLessThanOrEqual(590);
    expect(h1Type.fontSize).toBeGreaterThanOrEqual(80);
    expect(h1Type.features).toMatch(/"calt" 0/);
    expect(h1Type.features).toMatch(/"rlig"/);
    expect(h1Type.features).toMatch(/"ss11"/);
    await expect(hero.getByText('Curated visual archive')).toBeVisible();
    const heroStartCta = page.getByRole('link', { name: /Start Upload/i }).first();
    await expect(heroStartCta).toBeVisible();
    // Default light primary CTA uses Geist ink (#171717) + pure white (#ffffff) — never Acid Lime
    const ctaColors = await heroStartCta.evaluate((el) => ({
      bg: getComputedStyle(el).backgroundColor,
      fg: getComputedStyle(el).color,
    }));
    expect(ctaColors.bg).toBe('rgb(23, 23, 23)');
    expect(ctaColors.fg).toBe('rgb(255, 255, 255)');
    await expect(page.getByRole('link', { name: /Explore Gallery/i }).first()).toBeVisible();
    await expect(page.locator('a[href="#home-intro"]')).toBeVisible();

    // First viewport spans min(780px, 100dvh - 4rem) cleanly
    const heroBox = await hero.boundingBox();
    expect(heroBox).not.toBeNull();
    expect(heroBox?.height ?? 0).toBeGreaterThanOrEqual(740);

    // HeroCliTerminal interactive tabs (CLI -> cURL -> V2)
    const cliTabs = hero.getByRole('tablist', { name: 'CLI' });
    await cliTabs.getByRole('tab', { name: 'cURL', exact: true }).click();
    await expect(cliTabs.getByRole('tab', { name: 'cURL', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(hero.getByRole('tabpanel', { name: 'cURL' })).toContainText(
      'curl -X POST https://img.example.com/api/v2/upload',
    );
    await cliTabs.getByRole('tab', { name: 'V2', exact: true }).click();
    await expect(hero.getByRole('tabpanel', { name: 'V2' })).toContainText('"format": "avif"');

    // Below the fold renders hairline 8-capability bento (with 1 inverted card) + interactive showcases
    const bento = page.locator('[data-home-bento="default"]');
    await expect(bento).toBeVisible();
    await expect(bento.locator('.key-card')).toHaveCount(0);
    await expect(bento.locator('.vercel-card-inverted')).toHaveCount(1);
    await expect(bento.locator('h3')).toHaveCount(8);
    await expect(bento.locator('a[href="/upload"]')).toBeVisible();
    await expect(bento.locator('a[href="/photos"]')).toBeVisible();
    await expect(bento.locator('a[href="/explore"]')).toBeVisible();
    await expect(bento.locator('a[href="/tokens"]')).toBeVisible();
    await expect(
      page.getByRole('heading', { level: 2, name: 'Multi-Device Access & Instant Links' }),
    ).toBeVisible();
    await expect(
      page.getByRole('heading', { level: 2, name: 'Cloud Albums & Protected Sharing' }),
    ).toBeVisible();

    // AI-slop phrase permanently removed; homepage stays a pure landing page
    await expect(page.getByText(/What Oh-My-Images Can Do/i)).toHaveCount(0);
    await expect(page.locator('#login-account')).toHaveCount(0);
    await expect(page.locator('input[type="file"]')).toHaveCount(0);

    // Interactive showcase widgets (SyncLinkShowcaseWidget & AlbumShareShowcaseWidget)
    const syncTabs = page.getByRole('tablist', { name: 'URL' });
    await expect(page.getByRole('tabpanel', { name: 'URL' })).toContainText(
      'https://img.example.com/9f2c.avif',
    );
    await syncTabs.getByRole('tab', { name: 'MD', exact: true }).click();
    await expect(syncTabs.getByRole('tab', { name: 'MD', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(page.getByRole('tabpanel', { name: 'MD' })).toContainText(
      '![alpine](https://img.example.com/9f2c.avif)',
    );

    const albumSwitch = page.locator('#home-intro').getByRole('switch');
    const albumStatusRow = albumSwitch.locator('..');
    await expect(albumSwitch).toHaveAttribute('aria-checked', 'true');
    await expect(albumSwitch).toHaveAccessibleName('Private');
    await expect(albumStatusRow).toContainText('••••');
    await albumSwitch.click();
    await expect(albumSwitch).toHaveAttribute('aria-checked', 'false');
    await expect(albumSwitch).toHaveAccessibleName('Public');
    await expect(albumStatusRow).toContainText('200 OK');

    // Inline circular aperture BrandLogo SVG and all 7 programmatic optical specimen canvases render without legacy /home-* rasters
    await expect(header.locator('svg[data-brand-logo="true"]')).toBeVisible();
    await expect(header.locator('svg[data-brand-logo="true"] polygon')).toHaveCount(0);
    await expect(header.locator('svg[data-brand-logo="true"] path')).toHaveCount(1);
    await expect(header.locator('img[data-brand-logo="true"]')).toHaveCount(0);
    await expect(page.locator('img[src^="/home-"]')).toHaveCount(0);
    await expect(page.locator('canvas[data-specimen]')).toHaveCount(7);

    // Clicking top-nav "Features" jumps smoothly to #home-features
    await header.getByRole('link', { name: 'Features', exact: true }).click();
    await expect(page).toHaveURL(/#home-features$/);
    await expect
      .poll(async () => {
        const box = await page.locator('#home-features').boundingBox();
        return box?.y ?? 9999;
      })
      .toBeLessThan(350);

    // Process capability widget interactive format toggle (AVIF -> PNG -> AVIF)
    const processTabs = bento.getByRole('tablist', { name: 'AVIF' });
    const processHeader = processTabs.locator('..');
    await expect(processHeader).toContainText('180 KB');
    await processTabs.getByRole('tab', { name: 'PNG', exact: true }).click();
    await expect(processTabs.getByRole('tab', { name: 'PNG', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(processHeader).toContainText('4.2 MB');
    await processTabs.getByRole('tab', { name: 'AVIF', exact: true }).click();
    await expect(processTabs.getByRole('tab', { name: 'AVIF', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(processHeader).toContainText('180 KB');
    await expect(processHeader).toContainText('-95.7%');

    // ApiInvertedWidget exposes native /api/v2 POST/GET tabs with no legacy V1 or /api/v1
    const apiCard = bento.locator('.vercel-card-inverted');
    const apiTabs = apiCard.getByRole('tablist', { name: 'V2' });
    await expect(apiTabs.getByRole('tab', { name: 'V1', exact: true })).toHaveCount(0);
    await expect(apiCard).not.toContainText('/api/v1');
    await expect(apiCard).not.toContainText(/\bV1\b/);
    await apiTabs.getByRole('tab', { name: 'GET', exact: true }).click();
    await expect(apiTabs.getByRole('tab', { name: 'GET', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(apiCard.getByRole('tabpanel', { name: 'GET' })).toContainText(
      '/api/v2/user/photos',
    );
    await apiTabs.getByRole('tab', { name: 'POST', exact: true }).click();
    await expect(apiTabs.getByRole('tab', { name: 'POST', exact: true })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(apiCard.getByRole('tabpanel', { name: 'POST' })).toContainText('/api/v2/upload');

    // Light canvas background (#fafafa -> rgb(250, 250, 250)), zero horizontal overflow, and zero localhost/IP leaks
    const desktopMetrics = await page.evaluate(() => ({
      bg: getComputedStyle(document.body).backgroundColor,
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      bodyText: document.body.textContent ?? '',
    }));
    expect(desktopMetrics.bg).toBe('rgb(250, 250, 250)');
    expect(desktopMetrics.scrollWidth).toBeLessThanOrEqual(desktopMetrics.innerWidth);
    expect(desktopMetrics.bodyText).not.toMatch(/127\.0\.0\.1|localhost/i);
    expect(desktopMetrics.bodyText).not.toMatch(
      /Optical Archive|Move cursor to inspect|Selected Plates|ARCHIVE · AVIF/i,
    );

    // Default rich multi-column footer & auto-site QR code render on / even with unset footerConfig
    const defaultFooter = page.locator('footer[data-footer-layout="columns"]');
    await expect(defaultFooter).toBeVisible();
    await expect(defaultFooter.getByText('Curated visual archive')).toBeVisible();
    await expect(
      defaultFooter.getByRole('heading', { name: 'Products', exact: true }),
    ).toBeVisible();
    await expect(
      defaultFooter.getByRole('heading', { name: 'Support', exact: true }),
    ).toBeVisible();
    await expect(
      defaultFooter.locator('canvas[role="img"][aria-label="Scan to Visit"]'),
    ).toBeVisible();
    await expect(defaultFooter.locator('svg[role="img"]')).toHaveCount(0);
    await expect(defaultFooter.getByText('support@example.com')).toHaveCount(0);

    // Mobile viewport check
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

    await expect(page.locator('html')).not.toHaveClass(/\bdark\b/);
    await expect(page.locator('header')).toBeVisible();
    await expect(page.locator('h1')).toBeVisible();
    await expect(page.getByText('Guest Upload Enabled')).toHaveCount(0);
    await expect(page.getByText('Member session')).toHaveCount(0);
    await expect(page.getByText('允许游客上传')).toHaveCount(0);
    await expect(page.getByText('已登录成员')).toHaveCount(0);

    const fileInput = page.locator('input[type="file"]');
    await expect(fileInput).toHaveCount(1);
    const workbenchCard = page.locator('.vercel-card').first();
    await expect(workbenchCard).toBeVisible();

    const box = await workbenchCard.boundingBox();
    expect(box).not.toBeNull();
    expect(box?.y ?? 9999).toBeLessThan(400);

    const desktopMetrics = await page.evaluate(() => ({
      bg: getComputedStyle(document.body).backgroundColor,
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(desktopMetrics.bg).toBe('rgb(250, 250, 250)');
    expect(desktopMetrics.scrollWidth).toBeLessThanOrEqual(desktopMetrics.innerWidth);

    await page.setViewportSize({ width: 390, height: 844 });
    const mobileOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    );
    expect(mobileOverflow).toBe(true);
  });

  test('light/dark mode toggle and --omi-primary theme override work cleanly on portal surfaces', async ({
    page,
  }) => {
    await mockPortalRoutes(page, {
      allowGuestUpload: false,
      themeMode: 'light',
      cssVars: {
        '--omi-primary': '#0284c7',
        '--omi-primary-foreground': '#ffffff',
      },
    });
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/');

    const primaryCta = page.getByRole('link', { name: /Start Upload/i }).first();
    await expect(primaryCta).toBeVisible();

    // Light mode renders Geist canvas background (#fafafa -> rgb(250, 250, 250))
    const lightBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(lightBg).toBe('rgb(250, 250, 250)');

    // Custom --omi-primary overrides default CTA color while preserving foreground contrast
    const primaryOverride = await primaryCta.evaluate((el) => ({
      bg: getComputedStyle(el).backgroundColor,
      fg: getComputedStyle(el).color,
      omiPrimary: document.documentElement.style.getPropertyValue('--omi-primary').trim(),
    }));
    expect(primaryOverride.omiPrimary).toBe('#0284c7');
    expect(primaryOverride.bg).toBe('rgb(2, 132, 199)');
    expect(primaryOverride.fg).toBe('rgb(255, 255, 255)');

    // Toggle dark mode via header button
    await page.getByRole('button', { name: 'Dark', exact: true }).click();
    await expect(page.locator('html')).toHaveClass(/dark/);

    const darkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(darkBg).toBe('rgb(10, 10, 10)');
  });

  test('light mode default tokens (no cssVars override) and footer compact/no-QR opt-outs work cleanly', async ({
    page,
  }) => {
    await mockPortalRoutes(page, {
      allowGuestUpload: false,
      themeMode: 'light',
      footerConfig: { layout: 'compact' },
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/');

    await expect(page.locator('html')).not.toHaveClass(/\bdark\b/);
    const cta = page.getByRole('link', { name: /Start Upload/i }).first();
    await expect(cta).toBeVisible();
    const ctaColors = await cta.evaluate((el) => ({
      bg: getComputedStyle(el).backgroundColor,
      fg: getComputedStyle(el).color,
    }));
    expect(ctaColors).toEqual({ bg: 'rgb(23, 23, 23)', fg: 'rgb(255, 255, 255)' });

    const signUpPill = page.locator('header').getByRole('link', { name: 'Sign Up', exact: true });
    const pillStyle = await signUpPill.evaluate((el) => ({
      bg: getComputedStyle(el).backgroundColor,
      fg: getComputedStyle(el).color,
      radius: getComputedStyle(el).borderRadius,
      borderWidth: getComputedStyle(el).borderTopWidth,
    }));
    expect(pillStyle.radius).toBe('9999px');
    expect(pillStyle.borderWidth).toBe('0px');
    expect(pillStyle.bg).toBe('rgb(23, 23, 23)');
    expect(pillStyle.bg).not.toBe('rgb(228, 242, 34)');
    expect(pillStyle.fg).toBe('rgb(255, 255, 255)');

    await expectPrismHeroBackdrop(page.locator('.hero-atmosphere').first());
    await expect(page.locator('footer[data-footer-layout="columns"]')).toHaveCount(0);
    await expect(page.locator('footer canvas[role="img"]')).toHaveCount(0);

    // Dark mode default tokens (no cssVars override): #0a0a0a canvas, #ededed CTA bg, #0a0a0a CTA fg
    await page.getByRole('button', { name: 'Dark', exact: true }).click();
    await expect(page.locator('html')).toHaveClass(/dark/);
    const darkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(darkBg).toBe('rgb(10, 10, 10)');
    const darkCtaColors = await cta.evaluate((el) => ({
      bg: getComputedStyle(el).backgroundColor,
      fg: getComputedStyle(el).color,
    }));
    expect(darkCtaColors).toEqual({ bg: 'rgb(237, 237, 237)', fg: 'rgb(10, 10, 10)' });

    // Columns layout with explicit qr_mode: 'none' keeps columns and hides QR canvas
    await page.unroute('**/api/v2/configs');
    await page.route('**/api/v2/configs', async (route) => {
      await route.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images', url: 'https://img.example.com' },
          appearance: {
            admin_style: 'comfortable',
            default_color_mode: 'light',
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

  test('homepage supports split layout, recent public photos strip, custom cards, and safe markdown without XSS', async ({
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
          content: '## Privacy',
          is_show: true,
          show_in_nav: false,
          show_in_footer: true,
          footer_group: 'Legal',
          sort_order: 2,
        },
        {
          id: 'pg-hidden',
          slug: 'secret',
          name: 'Hidden Page',
          title: 'Hidden',
          type: 'internal',
          content: 'Hidden',
          is_show: false,
          show_in_nav: true,
          show_in_footer: true,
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
      home: {
        layout: 'split',
        hero_title: 'Studio Visual Vault',
        hero_subtitle: 'Direct delivery for design systems',
        primary_cta_label: 'Upload Assets',
        primary_cta_href: '/upload',
        secondary_cta_label: 'Public Plaza',
        secondary_cta_href: '/explore',
        show_logo: true,
        show_features: true,
        features_title: 'Shortcuts',
        features: [
          { title: 'API Tokens', link: '/tokens', icon: 'key' },
          { title: 'Docs', link: 'https://example.com/docs', icon: 'globe' },
        ],
        custom_markdown:
          '## Release Notes\n- Safe [Explore](/explore)\n- Blocked [XSS](javascript:alert(1))',
      },
      explorePhotos: [
        {
          id: 'p1',
          short_key: 'k1',
          url: '/logo.png',
          thumbnail_url: '/logo.png',
          original_name: 'sunset.png',
          title: 'Alpine Dusk',
          mime_type: 'image/png',
          ext: 'png',
          size_bytes: 2048,
          width: 800,
          height: 600,
          visibility: 'public',
          created_at: '2026-12-12T00:00:00Z',
        },
        {
          id: 'p2',
          short_key: 'k2',
          url: '/logo.png',
          thumbnail_url: '/logo.png',
          original_name: 'studio.png',
          title: 'Minimal Desk',
          mime_type: 'image/png',
          ext: 'png',
          size_bytes: 2048,
          width: 800,
          height: 600,
          visibility: 'public',
          created_at: '2026-12-12T01:00:00Z',
        },
      ],
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/');

    // Independent custom page placements: nav-only vs footer-only vs disabled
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

    // Multi-column portal footer renders columns, contacts, and auto QR Canvas (without SVG, friend links, security badges, or admin link)
    await expect(footerEl.getByText('Fast cloud image hosting for modern teams.')).toBeVisible();
    await expect(footerEl.getByText('support@example.com')).toBeVisible();
    await expect(footerEl.locator('canvas[role="img"][aria-label="Scan to Visit"]')).toBeVisible();
    await expect(footerEl.locator('svg[role="img"]')).toHaveCount(0);
    await expect(footerEl.getByText('Safe Storage')).toHaveCount(0);
    await expect(footerEl.getByText('SSL Encrypted')).toHaveCount(0);
    await expect(footerEl.getByText('Friend Links')).toHaveCount(0);
    await expect(footerEl.getByText('友情链接')).toHaveCount(0);
    await expect(footerEl.getByRole('link', { name: /管理后台|Admin Console/ })).toHaveCount(0);
    await expect(
      page.getByRole('heading', { level: 1, name: 'Studio Visual Vault' }),
    ).toBeVisible();
    await expect(page.getByText('Direct delivery for design systems')).toBeVisible();
    await expect(page.getByRole('link', { name: 'Upload Assets' }).first()).toHaveAttribute(
      'href',
      '/upload',
    );
    await expect(page.getByRole('link', { name: 'Public Plaza' })).toHaveAttribute(
      'href',
      '/explore',
    );
    // Recent public photos must NOT appear in homepage features section
    await expect(page.getByRole('img', { name: 'Alpine Dusk' })).toHaveCount(0);
    await expect(page.getByText('最新公开图片')).toHaveCount(0);
    await expect(
      page.locator('#home-features').getByRole('link', { name: 'API Tokens' }),
    ).toHaveAttribute('href', '/tokens');
    await expect(page.getByRole('link', { name: 'Docs' })).toHaveAttribute(
      'rel',
      'noopener noreferrer',
    );
    await expect(page.getByRole('heading', { level: 3, name: 'Release Notes' })).toBeVisible();
    await expect(page.locator('a[href^="javascript:"]')).toHaveCount(0);
    await expect(page.getByText('Blocked XSS')).toBeVisible();

    // Clicking a footer link while scrolled to bottom jumps cleanly to top of dedicated target page with compact footer only
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    const scrolledY = await page.evaluate(() => window.scrollY);
    expect(scrolledY).toBeGreaterThan(200);
    await footerEl.getByRole('link', { name: 'Privacy Policy', exact: true }).click();
    await expect(page).toHaveURL(/\/p\/privacy$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Privacy Policy' })).toBeVisible();
    await expect(page.locator('footer[data-footer-layout="columns"]')).toHaveCount(0);
    const afterJump = await page.evaluate(() => ({
      scrollY: window.scrollY,
      innerHeight: window.innerHeight,
      footerTop: document.querySelector('footer')?.getBoundingClientRect().top ?? 0,
    }));
    expect(afterJump.scrollY).toBe(0);
    expect(afterJump.footerTop).toBeGreaterThanOrEqual(afterJump.innerHeight - 2);
  });
});
