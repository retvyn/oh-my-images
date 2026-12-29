import { readFile } from 'node:fs/promises';
import { expect, type Page, test } from '@playwright/test';

function envelope(data: unknown, meta?: Record<string, unknown>) {
  return meta
    ? { status: 'success', message: 'ok', data, meta }
    : { status: 'success', message: 'ok', data };
}

function attachErrorCollector(page: Page) {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
  });
  return errors;
}

const DEFAULT_APPEARANCE = {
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
      css_vars: { '--omi-primary-light': '#0a6c90', '--omi-bg-light': '#fafafa' },
    },
    {
      name: 'Dark',
      is_dark: true,
      text_contrast: 16.5,
      accent_contrast: 8.5,
      css_vars: { '--omi-primary-dark': '#5fb4d9', '--omi-bg-dark': '#0a0a0a' },
    },
  ],
  typography: {
    heading_font: '',
    body_font: '',
    radius: 'standard',
    button_style: 'solid',
    shadow: 'soft',
    border_scope: 'overlays',
    density: 'standard',
  },
  auth_page: {
    layout: 'centered',
    background_images: [],
    background_video: '',
    effect_layer: false,
  },
  active_scheme_index: 0,
};

async function mockStudioAndAdmin(
  page: Page,
  opts: {
    loggedInAsAdmin?: boolean;
    publishedPricingBlocks?: Array<Record<string, unknown>>;
    customLayout?: {
      slug: string;
      title: string;
      published_blocks: Array<Record<string, unknown>>;
    };
  } = {},
) {
  const layouts = new Map<string, Record<string, unknown>>([
    [
      'home',
      {
        id: 'lay-home',
        slug: 'home',
        page_kind: 'home',
        title: 'Home',
        seo_title: 'Oh-My-Images',
        seo_description: '',
        seo_keywords: '',
        og_image: '',
        draft_blocks: [
          {
            id: 'b-car',
            type: 'carousel',
            visible: true,
            props: { title: 'Hero Gallery Carousel', autoplay: false, limit: 4 },
          },
          {
            id: 'b-auth',
            type: 'active_authors',
            visible: true,
            props: { title: 'Featured Creators', limit: 4 },
          },
        ],
        published_blocks: [],
        draft_version: 1,
        published_version: 1,
        theme_tokens: {},
        updated_at: '2026-12-28T00:00:00Z',
        published_at: null,
      },
    ],
    [
      'pricing',
      {
        id: 'lay-pricing',
        slug: 'pricing',
        page_kind: 'pricing',
        title: 'Pricing',
        seo_title: 'Plans & Pricing',
        seo_description: '',
        seo_keywords: '',
        og_image: '',
        draft_blocks: opts.publishedPricingBlocks ?? [],
        published_blocks: opts.publishedPricingBlocks ?? [],
        draft_version: 1,
        published_version: 1,
        theme_tokens: {},
        updated_at: '2026-12-28T00:00:00Z',
        published_at: null,
      },
    ],
  ]);

  if (opts.customLayout) {
    layouts.set(opts.customLayout.slug, {
      id: `lay-${opts.customLayout.slug}`,
      slug: opts.customLayout.slug,
      page_kind: 'custom',
      title: opts.customLayout.title,
      seo_title: opts.customLayout.title,
      seo_description: '',
      seo_keywords: '',
      og_image: '',
      draft_blocks: opts.customLayout.published_blocks,
      published_blocks: opts.customLayout.published_blocks,
      draft_version: 1,
      published_version: 1,
      theme_tokens: {},
      updated_at: '2026-12-28T00:00:00Z',
      published_at: '2026-12-28T00:00:00Z',
    });
  }

  await page.addInitScript(() => {
    window.localStorage.setItem('omi_lang', 'en-US');
    window.localStorage.setItem('omi_theme_mode', 'light');
  });

  await page.route('**/api/v1/configs', (r) =>
    r.fulfill({
      json: envelope({
        installed: true,
        site: { name: 'Oh-My-Images', title: 'Oh-My-Images', url: 'http://127.0.0.1:4173' },
        appearance: {
          admin_style: 'comfortable',
          default_color_mode: 'light',
          modular_config: DEFAULT_APPEARANCE,
          published_pricing_blocks: opts.publishedPricingBlocks ?? [],
          published_custom_layout_slugs: opts.customLayout ? [opts.customLayout.slug] : [],
        },
        auth: {
          allow_guest_upload: true,
          allow_register: true,
          allow_public_explore: true,
          captcha_enabled: false,
        },
        user:
          opts.loggedInAsAdmin !== false
            ? {
                id: 'admin-1',
                username: 'admin',
                email: 'admin@example.com',
                role: 'admin',
                used_capacity: 1024,
                total_capacity: 1048576,
              }
            : null,
      }),
    }),
  );

  await page.route('**/api/v1/notices', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/pages', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/pages/*', (r) => {
    const slug = r.request().url().split('/api/v1/pages/')[1]?.split('?')[0] ?? '';
    if (slug === 'legacy-terms') {
      return r.fulfill({
        json: envelope({
          id: 'pg-terms',
          name: 'Legacy Terms',
          slug: 'legacy-terms',
          type: 'markdown',
          title: 'Legacy Terms of Service',
          content: '## Terms\n\nClassic Markdown content works cleanly.',
        }),
      });
    }
    return r.fulfill({ status: 404, json: { status: 'error', code: 'NOT_FOUND', message: 'nf' } });
  });

  await page.route('**/api/v1/layouts/*', (r) => {
    const slug = r.request().url().split('/api/v1/layouts/')[1]?.split('?')[0] ?? '';
    const hit = layouts.get(decodeURIComponent(slug));
    if (!hit) {
      return r.fulfill({
        status: 404,
        json: { status: 'error', code: 'NOT_FOUND', message: 'nf' },
      });
    }
    return r.fulfill({ json: envelope({ ...hit, draft_blocks: [] }) });
  });

  await page.route('**/api/v1/admin/layouts', (r) => {
    if (r.request().method() === 'POST') {
      const body = r.request().postDataJSON() as { slug: string; title?: string };
      const created = {
        id: `lay-${body.slug}`,
        slug: body.slug,
        page_kind: 'custom',
        title: body.title || body.slug,
        seo_title: body.title || body.slug,
        seo_description: '',
        seo_keywords: '',
        og_image: '',
        draft_blocks: [],
        published_blocks: [],
        draft_version: 1,
        published_version: 0,
        theme_tokens: {},
        updated_at: '2026-12-28T00:00:00Z',
        published_at: null,
      };
      layouts.set(body.slug, created);
      return r.fulfill({ status: 201, json: envelope(created) });
    }
    return r.fulfill({ json: envelope(Array.from(layouts.values())) });
  });

  await page.route('**/api/v1/admin/layouts/*', (r) => {
    const slug =
      r.request().url().split('/api/v1/admin/layouts/')[1]?.split('/')[0]?.split('?')[0] ?? '';
    const hit = layouts.get(decodeURIComponent(slug));
    if (!hit) {
      return r.fulfill({
        status: 404,
        json: { status: 'error', code: 'NOT_FOUND', message: 'nf' },
      });
    }
    if (r.request().method() === 'PUT') {
      const body = r.request().postDataJSON() as Record<string, unknown>;
      const updated = {
        ...hit,
        ...body,
        draft_version: Number(hit.draft_version ?? 1) + 1,
      };
      layouts.set(slug, updated);
      return r.fulfill({ json: envelope(updated) });
    }
    return r.fulfill({ json: envelope(hit) });
  });

  await page.route('**/api/v1/admin/appearance', (r) =>
    r.fulfill({ json: envelope(DEFAULT_APPEARANCE) }),
  );
  await page.route('**/api/v1/admin/site-assets**', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/explore/photos**', (r) =>
    r.fulfill({
      json: envelope([
        {
          id: 'p-1',
          short_key: 's1',
          url: 'data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%22400%22 height=%22225%22%3E%3Crect width=%22400%22 height=%22225%22 fill=%22%230a6c90%22/%3E%3C/svg%3E',
          thumbnail_url:
            'data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%22400%22 height=%22225%22%3E%3Crect width=%22400%22 height=%22225%22 fill=%22%230a6c90%22/%3E%3C/svg%3E',
          original_name: 'first.png',
          title: 'First Slide Photo',
          mime_type: 'image/png',
          ext: 'png',
          size_bytes: 1200,
          width: 400,
          height: 225,
          visibility: 'public',
          created_at: '2026-12-28T00:00:00Z',
        },
        {
          id: 'p-2',
          short_key: 's2',
          url: 'data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%22400%22 height=%22225%22%3E%3Crect width=%22400%22 height=%22225%22 fill=%22%231e6f43%22/%3E%3C/svg%3E',
          thumbnail_url:
            'data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%22400%22 height=%22225%22%3E%3Crect width=%22400%22 height=%22225%22 fill=%22%231e6f43%22/%3E%3C/svg%3E',
          original_name: 'second.png',
          title: 'Second Slide Photo',
          mime_type: 'image/png',
          ext: 'png',
          size_bytes: 1400,
          width: 400,
          height: 225,
          visibility: 'public',
          created_at: '2026-12-28T00:00:00Z',
        },
      ]),
    }),
  );
  await page.route('**/api/v1/explore/authors**', (r) =>
    r.fulfill({
      json: envelope([
        {
          id: 'au-1',
          username: 'creator_one',
          nickname: 'Creator One',
          avatar_url: '',
          bio: 'Visual artist',
          photo_count: 19,
          likes_count: 88,
        },
      ]),
    }),
  );
  await page.route('**/api/v1/plans', (r) =>
    r.fulfill({ json: envelope({ plans: [], payment_channels: [] }) }),
  );
  await page.route('**/api/v1/admin/notifications**', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/admin/exports**', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/admin/dashboard/overview**', (r) =>
    r.fulfill({
      json: envelope({
        days: 7,
        ducklake_enabled: false,
        kpi: {
          total_users: 2,
          total_photos: 5,
          total_storage_bytes: 4096,
          total_bytes_out: 0,
          total_bytes_in: 0,
          total_requests: 0,
          paid_revenue_cents: 0,
          paid_orders_count: 0,
          pending_violations: 0,
          open_tickets: 0,
        },
        daily_series: [],
        top_referers: [],
        storage_breakdown: [],
      }),
    }),
  );
  await page.route('**/api/v1/admin/settings', (r) => {
    if (r.request().method() === 'PUT') {
      const body = r.request().postDataJSON() as {
        group?: string;
        values?: Record<string, unknown>;
      };
      if (!body?.group || !body.values || typeof body.values !== 'object') {
        return r.fulfill({
          status: 422,
          json: {
            status: 'error',
            code: 'INVALID_SETTINGS_GROUP',
            message: 'unsupported settings group',
          },
        });
      }
      return r.fulfill({
        json: envelope({ group: body.group, updated_keys: Object.keys(body.values) }),
      });
    }
    return r.fulfill({
      json: envelope({
        general: { title: 'Oh-My-Images' },
        appearance: { admin_style: 'comfortable', default_color_mode: 'light' },
        auth: {},
        control: {},
        storage: {},
        security: {},
      }),
    });
  });
  await page.route('**/api/v1/admin/settings/hotlink', (r) =>
    r.fulfill({
      json: envelope({ mode: 'off', allow_empty_referer: true, whitelist: [], blacklist: [] }),
    }),
  );
  await page.route('**/api/v1/admin/storages', (r) => r.fulfill({ json: envelope([]) }));
}

test.describe('Tablet Admin Navigation, Published Pricing/Custom Blocks & Appearance Studio', () => {
  test('Tablet (768px & 900px) admin can switch Manage <-> Settings, return to Portal, and has no duplicate Appearance Studio link', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockStudioAndAdmin(page);

    for (const width of [768, 900]) {
      await page.setViewportSize({ width, height: 1024 });
      await page.goto('/admin');

      // Persistent Admin Manage sidebar is visible with Manage / Settings switcher & Return to Portal link
      const wsNav = page.getByRole('navigation', { name: 'Admin Console' });
      await expect(wsNav).toBeVisible();
      await expect(wsNav.getByRole('link', { name: 'Manage' })).toHaveAttribute(
        'aria-current',
        'page',
      );
      // Appearance Studio must NOT appear in Manage workspace
      const manageNav = page.getByRole('navigation', { name: 'Manage' });
      await expect(manageNav.getByRole('link', { name: 'Appearance Studio' })).toHaveCount(0);
      // Explicit return to public portal is accessible on tablet without mixing personal user library into admin
      await expect(page.locator('aside').getByRole('link', { name: 'Portal' })).toHaveAttribute(
        'href',
        '/',
      );

      // Switch to Settings workspace on tablet
      await wsNav.getByRole('link', { name: 'Settings' }).click();
      await expect(page).toHaveURL(/\/admin\/settings\/general/);
      await expect(wsNav.getByRole('link', { name: 'Settings' })).toHaveAttribute(
        'aria-current',
        'page',
      );
      const settingsNav = page.getByRole('navigation', { name: 'Settings' });
      await expect(settingsNav.getByRole('link', { name: 'Appearance Studio' })).toHaveAttribute(
        'href',
        '/admin/appearance',
      );

      const overflow = await page.evaluate(() => ({
        sw: document.documentElement.scrollWidth,
        iw: window.innerWidth,
      }));
      expect(overflow.sw).toBeLessThanOrEqual(overflow.iw);
    }

    expect(errors).toEqual([]);
  });

  test('Published pricing blocks render on /pricing and /plans; custom block pages and legacy markdown render on /p/:slug', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockStudioAndAdmin(page, {
      loggedInAsAdmin: false,
      publishedPricingBlocks: [
        {
          id: 'pr-1',
          type: 'notice_banner',
          visible: true,
          props: { text: 'Annual Pro Launch Promo' },
        },
        {
          id: 'pr-2',
          type: 'cta_banner',
          visible: true,
          props: {
            title: 'Upgrade Your Visual Cloud',
            buttonLabel: 'Create Account',
            buttonHref: '/register',
          },
        },
      ],
      customLayout: {
        slug: 'promo-2026',
        title: 'Promo 2026',
        published_blocks: [
          {
            id: 'cm-1',
            type: 'hero',
            visible: true,
            props: {
              title: 'Custom Block Landing',
              subtitle: 'Built with modular blocks',
              showUploadCard: false,
            },
          },
        ],
      },
    });

    // /pricing renders published pricing blocks even for unauthenticated visitors
    await page.goto('/pricing');
    await expect(page.getByText('Annual Pro Launch Promo')).toBeVisible();
    await expect(page.getByText('Upgrade Your Visual Cloud')).toBeVisible();

    // /plans also renders published pricing blocks
    await page.goto('/plans');
    await expect(page.getByText('Annual Pro Launch Promo')).toBeVisible();

    // /p/promo-2026 renders published custom block layout (and case-insensitive /p/Promo-2026 works too)
    await page.goto('/p/Promo-2026');
    await expect(page.getByRole('heading', { name: 'Custom Block Landing' })).toBeVisible();
    await expect(page.getByText('Built with modular blocks')).toBeVisible();

    // /p/legacy-terms renders legacy Markdown custom page with zero 404 errors
    await page.goto('/p/legacy-terms');
    await expect(page.getByRole('heading', { name: 'Legacy Terms of Service' })).toBeVisible();
    await expect(page.getByText('Classic Markdown content works cleanly.')).toBeVisible();

    expect(errors).toEqual([]);
  });

  test('Appearance Studio in en-US has zero Chinese literals, works on 768px tablet toolbar, saves footer_config cleanly, and roundtrips Export/Import JSON', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockStudioAndAdmin(page);
    await page.setViewportSize({ width: 768, height: 1024 });
    await page.goto('/admin/appearance');

    // On 768px tablet viewport, Save Draft & Publish buttons stay inside the viewport (no clipping)
    const publishBtn = page.getByRole('button', { name: 'Publish' });
    await expect(publishBtn).toBeVisible();
    const pubBox = await publishBtn.boundingBox();
    expect(pubBox).not.toBeNull();
    if (pubBox) {
      expect(pubBox.x + pubBox.width).toBeLessThanOrEqual(768);
    }

    await page.setViewportSize({ width: 1440, height: 900 });

    // Interactive carousel and real active authors render in preview canvas
    await expect(page.getByText('First Slide Photo')).toBeVisible();
    await expect(page.getByText('Creator One')).toBeVisible();
    await expect(page.getByText('@creator_one')).toBeVisible();

    // Zero hardcoded Chinese characters in en-US on Blocks tab
    const blocksText = await page.locator('body').innerText();
    expect(blocksText).not.toMatch(/[\u4e00-\u9fff]/);

    // Select first block -> inspect per-block modular styling controls & toggle Hide on Mobile
    await page
      .getByRole('button', { name: /Gallery Carousel/i })
      .first()
      .click();
    await expect(page.getByText('Block Style & Visibility')).toBeVisible();
    await page.getByRole('switch', { name: 'Hide on Mobile' }).click();
    await page.getByRole('button', { name: 'Mobile', exact: true }).click();
    await expect(page.getByText('First Slide Photo')).toHaveCount(0);
    await page.getByRole('button', { name: 'Desktop', exact: true }).click();
    await expect(page.getByText('First Slide Photo')).toBeVisible();

    // Switch to Appearance tab -> apply Footer preset in en-US -> verify zero Chinese + Save Changes sends valid { group, values }
    await page.getByRole('button', { name: 'Appearance', exact: true }).click();
    await expect(page.getByText('Body and caption text preview').first()).toBeVisible();
    await page.getByRole('button', { name: /Preset/i }).click();
    const appText = await page.locator('body').innerText();
    expect(appText).not.toMatch(/[\u4e00-\u9fff]/);

    const settingsPutPromise = page.waitForResponse(
      (r) => r.url().includes('/api/v1/admin/settings') && r.request().method() === 'PUT',
    );
    await page.getByRole('button', { name: 'Save Changes' }).click();
    const settingsPutResp = await settingsPutPromise;
    expect(settingsPutResp.status()).toBe(200);
    const settingsReqBody = settingsPutResp.request().postDataJSON() as {
      group?: string;
      values?: { footer_config?: unknown };
    };
    expect(settingsReqBody.group).toBe('appearance');
    expect(settingsReqBody.values?.footer_config).toBeTruthy();

    // Real Export JSON download -> inspect downloaded bundle -> re-import it cleanly
    const downloadPromise = page.waitForEvent('download');
    await page.getByRole('button', { name: 'Export JSON' }).first().click();
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toMatch(/^omi-appearance-home-\d{4}-\d{2}-\d{2}\.json$/);
    const dlPath = await download.path();
    expect(dlPath).toBeTruthy();
    const exportedRaw = dlPath ? await readFile(dlPath, 'utf8') : '';
    const exportedJson = JSON.parse(exportedRaw) as {
      version: number;
      appearance: { color_schemes: unknown[] };
      layout: { slug: string; blocks: unknown[] };
    };
    expect(exportedJson.version).toBe(1);
    expect(exportedJson.appearance.color_schemes).toHaveLength(2);
    expect(exportedJson.layout.slug).toBe('home');
    expect(exportedJson.layout.blocks.length).toBeGreaterThanOrEqual(2);

    // Create a custom block page from toolbar
    await page.getByRole('button', { name: 'New Page' }).click();
    await page.getByPlaceholder('about-us').fill('about-studio');
    await page.getByPlaceholder('About Us').fill('About Studio');
    await page.getByRole('button', { name: 'Create' }).click();
    await expect(page.getByText('/p/about-studio')).toBeVisible();

    // Import JSON modal rejects low-contrast WCAG bundle and accepts valid exported/custom bundle
    await page.getByRole('button', { name: 'Import JSON' }).first().click();
    const badContrastBundle = JSON.stringify({
      version: 1,
      appearance: {
        ...DEFAULT_APPEARANCE,
        color_schemes: [
          { name: 'Low Contrast', background: '#ffffff', text: '#747474', accent: '#0a6c90' },
          { name: 'Dark', background: '#0a0a0a', text: '#ededed', accent: '#5fb4d9' },
        ],
      },
    });
    await page.getByPlaceholder(/Paste appearance configuration JSON/i).fill(badContrastBundle);
    await page.getByRole('button', { name: 'Apply Configuration' }).click();
    await expect(page.getByText(/meeting WCAG contrast requirements/i)).toBeVisible();

    // Upload the exact exported JSON file via the file picker -> verify it populates textarea -> then apply custom bundle
    if (dlPath) {
      await page.locator('input[type="file"][accept*="json"]').setInputFiles(dlPath);
      await expect(page.getByPlaceholder(/Paste appearance configuration JSON/i)).toHaveValue(
        /"version": 1/,
      );
    }

    const importBundle = JSON.stringify({
      version: 1,
      appearance: {
        ...DEFAULT_APPEARANCE,
        color_schemes: [
          { name: 'Imported Light', background: '#f8f5ef', text: '#24201c', accent: '#9a5b13' },
          { name: 'Imported Dark', background: '#161412', text: '#efeae2', accent: '#e0a458' },
        ],
      },
      layout: {
        slug: 'about-studio',
        blocks: [
          {
            id: 'imp-1',
            type: 'notice_banner',
            visible: true,
            props: { text: 'Imported From JSON Bundle' },
          },
        ],
      },
    });
    await page.getByPlaceholder(/Paste appearance configuration JSON/i).fill(importBundle);
    await page.getByRole('button', { name: 'Apply Configuration' }).click();
    await expect(page.getByText('Imported From JSON Bundle')).toBeVisible();
    await expect(page.getByText('Imported Light').first()).toBeVisible();

    expect(errors).toEqual([]);
  });

  test('Appearance Studio renders whole-page preview following current Light theme (not forced dark) and Back returns to exact previous page', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockStudioAndAdmin(page);
    // Override appearance to have active_scheme_index=1 (Dark) and empty home draft_blocks
    await page.route('**/api/v1/admin/groups**', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/admin/appearance', (r) =>
      r.fulfill({ json: envelope({ ...DEFAULT_APPEARANCE, active_scheme_index: 1 }) }),
    );
    await page.route('**/api/v1/admin/layouts/home', (r) =>
      r.fulfill({
        json: envelope({
          id: 'lay-home',
          slug: 'home',
          page_kind: 'home',
          title: 'Home',
          seo_title: 'Oh-My-Images',
          seo_description: '',
          seo_keywords: '',
          og_image: '',
          draft_blocks: [],
          published_blocks: [],
          draft_version: 1,
          published_version: 1,
          theme_tokens: {},
          updated_at: '2026-12-28T00:00:00Z',
          published_at: null,
        }),
      }),
    );

    await page.route('**/api/v1/pages', (r) =>
      r.fulfill({
        json: envelope([
          {
            id: 'pg-docs',
            name: 'Docs Portal',
            slug: 'docs',
            type: 'external',
            url: 'https://example.com/docs',
            is_show: true,
            show_in_nav: true,
            show_in_footer: true,
            footer_group: 'Support',
            sort_order: 1,
          },
        ]),
      }),
    );
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/admin/settings/control');
    await expect(page.locator('[data-settings-section="control"]')).toBeVisible();

    // Navigate from /admin/settings/control to Appearance Studio via sidebar
    await page
      .locator('[data-workspace-rail="admin-sub"]')
      .getByRole('link', { name: 'Appearance Studio' })
      .click();
    await expect(page).toHaveURL(/\/admin\/appearance$/);

    // Whole-page preview renders header (including real /api/v1/pages nav links) + default homepage + footer and respects Light mode (not forced dark)
    const previewFrame = page.locator('[data-studio-preview-frame="true"]');
    await expect(previewFrame).toBeVisible();
    await expect(previewFrame).toHaveAttribute('data-preview-theme', 'light');
    await expect(previewFrame.locator('[data-preview-header="true"]')).toBeVisible();
    await expect(previewFrame.locator('[data-preview-header="true"]')).toContainText('Docs Portal');
    await expect(previewFrame.locator('[data-preview-default="home"]')).toBeVisible();
    await expect(previewFrame.locator('[data-preview-footer="true"]')).toBeVisible();

    // Whole-page preview grows cleanly and scrolls without clipping or overlapping footer
    const layoutMetrics = await page.evaluate(() => {
      const frame = document.querySelector('[data-studio-preview-frame="true"]') as HTMLElement;
      const scroller = frame.parentElement as HTMLElement;
      const home = frame.querySelector('[data-preview-default="home"]') as HTMLElement;
      const footer = frame.querySelector('[data-preview-footer="true"]') as HTMLElement;
      return {
        scrollerScrollH: scroller.scrollHeight,
        scrollerClientH: scroller.clientHeight,
        homeBottom: home.getBoundingClientRect().bottom,
        footerTop: footer.getBoundingClientRect().top,
      };
    });
    expect(layoutMetrics.scrollerScrollH).toBeGreaterThan(layoutMetrics.scrollerClientH);
    expect(layoutMetrics.homeBottom).toBeLessThanOrEqual(layoutMetrics.footerTop + 2);

    // Preview light/dark toggle switches cleanly between light and dark without forcing dark on load
    await page.locator('[data-preview-theme-toggle="true"]').click();
    await expect(previewFrame).toHaveAttribute('data-preview-theme', 'dark');
    await page.locator('[data-preview-theme-toggle="true"]').click();
    await expect(previewFrame).toHaveAttribute('data-preview-theme', 'light');

    // Switch preview surface to Auth Page and back to Full Page
    await page.getByRole('button', { name: 'Auth Page', exact: true }).click();
    await expect(previewFrame.locator('[data-preview-default="auth"]')).toBeVisible();
    await page.getByRole('button', { name: 'Full Page', exact: true }).click();
    await expect(previewFrame.locator('[data-preview-default="home"]')).toBeVisible();

    // Switching Studio tabs preserves Back destination (location.state.from is not wiped)
    await page.getByRole('button', { name: 'Appearance', exact: true }).click();
    await expect(page).toHaveURL(/\/admin\/appearance\?tab=appearance$/);
    await expect(page.locator('header a').first()).toHaveAttribute(
      'href',
      '/admin/settings/control',
    );

    // Clicking Back returns directly to /admin/settings/control (previous page, not /admin dashboard)
    await page.locator('header a').first().click();
    await expect(page).toHaveURL(/\/admin\/settings\/control$/);

    expect(errors).toEqual([]);
  });
});
