import fs from 'node:fs';
import path from 'node:path';
import { expect, type Page, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown, meta?: Record<string, unknown>) {
  return meta
    ? { status: 'success', message: 'ok', data, meta }
    : { status: 'success', message: 'ok', data };
}

function localYmd(offsetDays: number) {
  const now = new Date();
  const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() + offsetDays);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

const TINY_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
const TINY_PNG_BUFFER = Buffer.from(TINY_PNG_BASE64, 'base64');

async function expectNoHorizontalOverflow(page: Page, contextLabel: string) {
  const metrics = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(
    metrics.scrollWidth,
    `${contextLabel}: scrollWidth (${metrics.scrollWidth}) > innerWidth (${metrics.innerWidth})`,
  ).toBeLessThanOrEqual(metrics.innerWidth);
}

async function expectHeaderNoOverlap(page: Page) {
  const overlaps = await page.evaluate(() => {
    const header = document.querySelector('header');
    if (!header) return [];
    const isVisible = (el: Element) => {
      const s = window.getComputedStyle(el);
      if (s.display === 'none' || s.visibility === 'hidden' || Number.parseFloat(s.opacity) === 0)
        return false;
      const r = el.getBoundingClientRect();
      return r.width > 0.5 && r.height > 0.5;
    };
    const icons = Array.from(header.querySelectorAll('svg, img'))
      .filter(isVisible)
      .map((el) => ({ tag: el.tagName.toLowerCase(), rect: el.getBoundingClientRect() }));
    const textBoxes: Array<{ text: string; rect: DOMRect }> = [];
    const walker = document.createTreeWalker(header, NodeFilter.SHOW_TEXT);
    let node = walker.nextNode();
    while (node) {
      const raw = node.textContent?.trim() ?? '';
      const parent = node.parentElement;
      if (raw && parent && isVisible(parent)) {
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const rect of Array.from(range.getClientRects())) {
          if (rect.width > 0.5 && rect.height > 0.5) {
            textBoxes.push({ text: raw.slice(0, 32), rect });
          }
        }
      }
      node = walker.nextNode();
    }
    const found: Array<{ icon: string; text: string }> = [];
    for (const ic of icons) {
      for (const tb of textBoxes) {
        const ix = Math.min(ic.rect.right, tb.rect.right) - Math.max(ic.rect.left, tb.rect.left);
        const iy = Math.min(ic.rect.bottom, tb.rect.bottom) - Math.max(ic.rect.top, tb.rect.top);
        if (ix > 1.5 && iy > 1.5) {
          found.push({ icon: ic.tag, text: tb.text });
        }
      }
    }
    return found;
  });
  expect(overlaps).toEqual([]);
}

function attachErrorCollector(page: Page) {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
  });
  return errors;
}

async function mockResponsiveApp(
  page: Page,
  opts: {
    emulateChrome95?: boolean;
    withAndroidBridge?: boolean;
  } = {},
) {
  const photosRaw = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'photo_dto.json'), 'utf8'),
  ) as Array<Record<string, unknown>>;
  const samplePhoto = photosRaw[0] ?? {};
  const secondPhoto = {
    ...(photosRaw[1] ?? samplePhoto),
    id: '22222222-2222-2222-2222-222222222222',
    short_key: 'zz98Yx76Wv',
    original_name: 'alpine-lake.jpg',
    title: 'Alpine Lake',
  };
  const photos = [samplePhoto, secondPhoto];

  const driverSchemas = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'driver_schemas.json'), 'utf8'),
  );

  await page.addInitScript(
    ({ emulateChrome95, withAndroidBridge }) => {
      window.localStorage.setItem('omi_lang', 'en-US');
      window.localStorage.setItem('omi_theme_mode', 'light');
      if (emulateChrome95) {
        try {
          delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
          delete (HTMLElement.prototype as { hidePopover?: unknown }).hidePopover;
          delete (HTMLElement.prototype as { togglePopover?: unknown }).togglePopover;
        } catch {
          Object.defineProperty(HTMLElement.prototype, 'showPopover', {
            configurable: true,
            value: undefined,
          });
          Object.defineProperty(HTMLElement.prototype, 'hidePopover', {
            configurable: true,
            value: undefined,
          });
        }
      }
      if (withAndroidBridge) {
        const calls: Array<{ fn: string; args: unknown[] }> = [];
        (window as unknown as { __ANDROID_CALLS__: typeof calls }).__ANDROID_CALLS__ = calls;
        (window as unknown as { __OMI_ANDROID__: Record<string, unknown> }).__OMI_ANDROID__ = {
          isAndroidApp: () => true,
          getAppVersion: () => '1.0.0-test',
          copyText: (text: string) => {
            calls.push({ fn: 'copyText', args: [text] });
            return true;
          },
          shareText: (title: string, text: string) => {
            calls.push({ fn: 'shareText', args: [title, text] });
            return true;
          },
          openServerSettings: () => {
            calls.push({ fn: 'openServerSettings', args: [] });
          },
          setOverlayOpen: (open: boolean) => {
            calls.push({ fn: 'setOverlayOpen', args: [open] });
          },
        };
      }
    },
    {
      emulateChrome95: Boolean(opts.emulateChrome95),
      withAndroidBridge: Boolean(opts.withAndroidBridge),
    },
  );

  // Serve mocked image bytes for contract photo URLs without hitting external network
  await page.route('**/i/**', (r) =>
    r.fulfill({ status: 200, contentType: 'image/png', body: TINY_PNG_BUFFER }),
  );

  // Catch-all fallback registered first so unstubbed secondary endpoints never hit proxy :8080
  await page.route('**/api/v1/**', (r) =>
    r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );

  await page.route('**/api/v1/configs', (r) =>
    r.fulfill({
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
          default_color_mode: 'light',
          footer_config: {
            layout: 'columns',
            description: 'High-speed image hosting',
            columns: [{ title: 'Links', links: [{ label: 'Upload', href: '/upload' }] }],
            contact_title: 'Contact',
            contacts: [{ icon: 'mail', label: 'Email', value: 'hi@example.com', href: '' }],
            qr_mode: 'auto_site',
            qr_title: 'Scan',
          },
        },
        auth: {
          allow_guest_upload: true,
          allow_register: true,
          allow_public_explore: true,
          captcha_enabled: false,
        },
        user: {
          id: 'admin-1',
          username: 'admin',
          email: 'admin@example.com',
          role: 'admin',
          used_capacity: 1048576,
          total_capacity: 1073741824,
        },
      }),
    }),
  );

  await page.route('**/api/v1/stat', (r) =>
    r.fulfill({
      json: envelope({
        total_photos: 42,
        total_users: 3,
        total_storage_bytes: 52428800,
        today_uploads: 5,
      }),
    }),
  );
  await page.route('**/api/v1/notices', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/pages', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/plans', (r) =>
    r.fulfill({ json: envelope({ plans: [], payment_channels: [] }) }),
  );
  await page.route('**/api/v1/storages*', (r) =>
    r.fulfill({
      json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }]),
    }),
  );
  await page.route('**/api/v1/user/notifications**', (r) =>
    r.fulfill({
      json: envelope([
        {
          id: 'notif-1',
          type: 'system',
          data: { title: 'System Ready', message: 'WebView check active' },
          read_at: null,
          created_at: '2026-12-20T10:00:00Z',
        },
      ]),
    }),
  );
  await page.route('**/api/v1/admin/notifications**', (r) =>
    r.fulfill({
      json: envelope([
        {
          id: 'notif-a1',
          type: 'export',
          data: { title: 'Export Completed', message: 'users.csv ready' },
          read_at: null,
          created_at: '2026-12-20T10:00:00Z',
        },
      ]),
    }),
  );
  await page.route('**/api/v1/admin/exports**', (r) =>
    r.fulfill({
      json: envelope([
        {
          id: 'exp-1',
          resource_type: 'users',
          format: 'csv',
          status: 'completed',
          created_at: '2026-12-20T10:00:00Z',
        },
      ]),
    }),
  );
  await page.route('**/api/v1/user/photos**', (r) =>
    r.fulfill({ json: envelope(photos, { page: 1, per_page: 24, total: photos.length }) }),
  );
  await page.route('**/api/v1/user/photos/*', async (r) => {
    const reqUrl = new URL(r.request().url());
    const id = reqUrl.pathname.split('/').pop() ?? '';
    const match = photos.find((ph) => ph.id === id) ?? samplePhoto;
    const method = r.request().method();
    if (method === 'PATCH' || method === 'PUT') {
      const body = r.request().postDataJSON() as Record<string, unknown>;
      await r.fulfill({ json: envelope({ ...match, ...body }) });
      return;
    }
    await r.fulfill({ json: envelope(match) });
  });
  await page.route('**/api/v1/user/photos/*/tags', async (r) => {
    const segs = new URL(r.request().url()).pathname.split('/');
    const id = segs[segs.length - 2] ?? '';
    const match = (photos.find((ph) => ph.id === id) ?? samplePhoto) as Record<string, unknown>;
    const body = (r.request().postDataJSON() ?? {}) as { tags?: string[]; name?: string };
    const existing = Array.isArray(match.tags) ? (match.tags as string[]) : [];
    const incoming = body.tags ?? (body.name ? [body.name] : []);
    const next =
      r.request().method() === 'DELETE'
        ? existing.filter((x) => !incoming.includes(x))
        : Array.from(new Set([...existing, ...incoming]));
    match.tags = next;
    await r.fulfill({ json: envelope({ tags: next }) });
  });
  await page.route('**/api/v1/user/ai/drivers', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/user/ai/tasks**', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/user/albums**', (r) =>
    r.fulfill({
      json: envelope(
        [
          {
            id: 'alb-1',
            name: 'Landscapes',
            description: 'Mountain views',
            photo_count: 2,
            is_public: true,
            has_password: false,
            created_at: '2026-12-10T00:00:00Z',
          },
        ],
        { page: 1, per_page: 20, total: 1 },
      ),
    }),
  );
  await page.route('**/api/v1/user/profile', (r) =>
    r.fulfill({
      json: envelope({
        id: 'admin-1',
        username: 'admin',
        email: 'admin@example.com',
        role: 'admin',
        used_capacity: 1048576,
        total_capacity: 1073741824,
      }),
    }),
  );
  await page.route('**/api/v1/explore/**', (r) =>
    r.fulfill({ json: envelope(photos, { page: 1, per_page: 24, total: photos.length }) }),
  );
  await page.route('**/api/v1/upload/precheck', (r) =>
    r.fulfill({ json: envelope({ hit: true, photo: samplePhoto }) }),
  );
  await page.route('**/api/v1/upload', (r) => r.fulfill({ json: envelope(samplePhoto) }));

  const dailySeries = Array.from({ length: 7 }, (_, i) => ({
    date: localYmd(i - 6),
    uploads: (i + 1) * 3,
    requests: (i + 1) * 20,
    bytes_in: (i + 1) * 102400,
    bytes_out: (i + 1) * 512000,
    revenue_cents: i * 500,
  }));
  await page.route('**/api/v1/admin/dashboard/overview**', (r) =>
    r.fulfill({
      json: envelope({
        days: 7,
        ducklake_enabled: true,
        kpi: {
          total_users: 12,
          total_photos: 240,
          total_storage_bytes: 128000000,
          total_bytes_out: 640000000,
          total_bytes_in: 12000000,
          total_requests: 1580,
          paid_revenue_cents: 9900,
          paid_orders_count: 3,
          pending_violations: 0,
          open_tickets: 1,
        },
        daily_series: dailySeries,
        top_referers: [
          { domain: 'blog.example.com', requests: 320, bytes_out: 48000000, blocked_count: 2 },
        ],
        storage_breakdown: [
          {
            storage_id: 'st-local',
            name: 'Local',
            provider: 'local',
            photos: 240,
            bytes: 128000000,
          },
        ],
      }),
    }),
  );
  await page.route('**/api/v1/admin/users**', (r) =>
    r.fulfill({
      json: envelope(
        [
          {
            id: 'u-1',
            username: 'alice',
            nickname: 'Alice',
            email: 'alice@example.com',
            role: 'user',
            status: 1,
            group_id: 'grp-1',
            group_name: 'Standard',
            used_capacity: 2048000,
            total_capacity: 1073741824,
            base_capacity: 1073741824,
            last_login_at: '2026-12-20T09:00:00Z',
            created_at: '2026-12-01T00:00:00Z',
          },
        ],
        { page: 1, per_page: 20, total: 1 },
      ),
    }),
  );
  await page.route('**/api/v1/admin/groups**', (r) =>
    r.fulfill({
      json: envelope([{ id: 'grp-1', name: 'Standard', is_default: true, is_guest: false }], {
        page: 1,
        per_page: 20,
        total: 1,
      }),
    }),
  );
  await page.route('**/api/v1/admin/storages**', (r) =>
    r.fulfill({
      json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }], {
        page: 1,
        per_page: 20,
        total: 1,
      }),
    }),
  );
  await page.route('**/api/v1/admin/themes**', (r) =>
    r.fulfill({
      json: envelope(
        [
          {
            id: 'ocean-blue',
            name: 'Ocean Blue',
            is_active: true,
            payload: { css_vars: { '--omi-primary': '#171717' } },
          },
        ],
        { page: 1, per_page: 20, total: 1 },
      ),
    }),
  );
  await page.route('**/api/v1/admin/settings', (r) =>
    r.fulfill({
      json: envelope({
        general: { site_name: 'Oh-My-Images', title: 'Oh-My-Images', allow_guest_upload: true },
        appearance: { admin_style: 'comfortable', default_color_mode: 'light', footer_text: '' },
        auth: { allow_register: true, captcha_enabled: false },
      }),
    }),
  );
  await page.route('**/api/v1/admin/settings/appearance', (r) =>
    r.fulfill({
      json: envelope({
        admin_style: 'comfortable',
        default_color_mode: 'light',
        footer_text: '',
        footer_config: {
          layout: 'columns',
          description: 'High-speed image hosting',
          columns: [{ title: 'Links', links: [{ label: 'Upload', href: '/upload' }] }],
          contact_title: 'Contact',
          contacts: [{ icon: 'mail', label: 'Email', value: 'hi@example.com', href: '' }],
          qr_mode: 'auto_site',
          qr_title: 'Scan',
        },
      }),
    }),
  );
  await page.route('**/api/v1/admin/settings/hotlink', (r) =>
    r.fulfill({ json: envelope({ mode: 'off', whitelist: [], blacklist: [] }) }),
  );
  await page.route('**/api/v1/admin/schemas/drivers', (r) =>
    r.fulfill({ json: envelope(driverSchemas) }),
  );
  await page.route('**/api/v1/admin/schemas/storages', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/admin/drivers**', (r) =>
    r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );

  return { samplePhoto, secondPhoto };
}

const VIEWPORTS = [
  { name: 'phone-360', width: 360, height: 780 },
  { name: 'phone-390', width: 390, height: 844 },
  { name: 'tablet-portrait', width: 768, height: 1024 },
  { name: 'tablet-landscape', width: 1280, height: 800 },
] as const;

const LAYOUT_ROUTES = [
  '/',
  '/upload',
  '/explore',
  '/photos',
  '/albums',
  '/settings/profile',
  '/admin',
  '/admin/users',
  '/admin/settings/general',
  '/admin/roles',
] as const;

test.describe('Mobile & Tablet Responsive E2E (Phone, Tablet, Chromium 95 Popover Fallback)', () => {
  for (const vp of VIEWPORTS) {
    test(`zero horizontal overflow & zero header overlap on ${vp.name} (${vp.width}x${vp.height})`, async ({
      page,
    }) => {
      const errors = attachErrorCollector(page);
      await mockResponsiveApp(page);
      await page.setViewportSize({ width: vp.width, height: vp.height });

      for (const routePath of LAYOUT_ROUTES) {
        await page.goto(routePath);
        await expect(page.locator('header')).toBeVisible();
        await expectNoHorizontalOverflow(page, `${vp.name} ${routePath}`);
        await expectHeaderNoOverlap(page);
      }

      expect(errors).toEqual([]);
    });
  }

  test('Chromium-95 Popover fallback (no showPopover/hidePopover) opens/closes UserAccountMenu, NotifPopover, ExportsPopover, RowMenu, and Toaster', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockResponsiveApp(page, { emulateChrome95: true, withAndroidBridge: true });
    await page.setViewportSize({ width: 390, height: 844 });

    // 1. Portal header popovers: NotifPopover + UserAccountMenu (with Switch Server from AndroidBridge)
    await page.goto('/upload');
    await page.getByRole('button', { name: /notificationsTitle|Notifications/i }).click();
    await expect(page.getByText('System Ready')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByText('System Ready')).toHaveCount(0);

    await page.getByRole('button', { name: /^(AD|admin)$/i }).click();
    await expect(page.getByRole('menuitem', { name: 'Switch Server' })).toBeVisible();
    await page.getByRole('menuitem', { name: 'Switch Server' }).click();
    const calls = await page.evaluate(
      () =>
        (window as unknown as { __ANDROID_CALLS__: Array<{ fn: string }> }).__ANDROID_CALLS__ ?? [],
    );
    expect(calls.some((c) => c.fn === 'openServerSettings')).toBe(true);

    // 2. Admin header ExportsPopover + NotifPopover + mobile card RowMenu + Toaster fallback
    await page.goto('/admin/users');
    await page.getByRole('button', { name: 'Async Admin Exports' }).click();
    await expect(page.getByText('users.csv').or(page.getByText('csv'))).toBeVisible();
    await page.keyboard.press('Escape');

    await page.getByRole('button', { name: 'Notifications' }).click();
    await expect(page.getByText('Export Completed')).toBeVisible();
    await page.keyboard.press('Escape');

    await expect(page.locator('table')).toHaveCount(0);
    await page.getByRole('button', { name: 'Actions' }).first().click();
    await expect(page.getByRole('menuitem', { name: 'Edit' })).toBeVisible();
    await page.getByRole('menuitem', { name: 'Edit' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await page.getByRole('button', { name: 'Cancel' }).click();

    // Trigger Toaster via Share button on /photos viewer
    await page.goto('/photos');
    await page.locator('img[alt="Mountain Sunrise"]').first().click();
    await page.getByRole('button', { name: 'Share Photo' }).click();
    await expect(page.getByText('Share sheet opened')).toBeVisible();
    await expectNoHorizontalOverflow(page, 'chrome95-popovers');
    expect(errors).toEqual([]);
  });

  test('User Portal drawer (< lg), UploadWorkbench touch controls & ImageEditorDialog, and PhotoViewer swipe/tag + button', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockResponsiveApp(page, { withAndroidBridge: true });

    // Phone (< lg): hamburger drawer opens & has Switch Server
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto('/');
    await expect(page.getByRole('navigation', { name: 'Primary navigation' })).toBeHidden();
    await page.getByRole('button', { name: 'Open menu' }).click();
    const portalDrawer = page.getByRole('dialog');
    await expect(portalDrawer).toBeVisible();
    await expect(portalDrawer.getByRole('button', { name: 'Switch Server' })).toBeVisible();
    await portalDrawer.getByRole('link', { name: 'Upload' }).click();
    await expect(page).toHaveURL(/\/upload$/);

    // UploadWorkbench touch buttons + ImageEditorDialog + Upload precheck instant hit
    await expect(page.getByRole('button', { name: 'Camera' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Paste from Clipboard' })).toBeVisible();
    const fileInput = page.locator('input[type="file"][multiple]');
    await fileInput.setInputFiles({
      name: 'touch-sample.png',
      mimeType: 'image/png',
      buffer: Buffer.from(TINY_PNG_BASE64, 'base64'),
    });
    await page.getByRole('button', { name: 'Edit Image' }).click();
    await expect(page.getByText('Drag crop box to adjust position')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Reset Crop' })).toBeVisible();
    await expectNoHorizontalOverflow(page, 'phone-image-editor');
    await page.getByRole('button', { name: 'Cancel' }).click();

    await page.getByRole('button', { name: /Upload \(1\)/ }).click();
    await expect(page.getByText('Uploaded Results')).toBeVisible();
    await expectNoHorizontalOverflow(page, 'phone-upload-completed');

    // Photos + PhotoViewer: swipe left -> Next, swipe right -> Prev, touch + Add Tag button
    await page.goto('/photos');
    await page.locator('img[alt="Mountain Sunrise"]').first().click();
    await expect(page.getByText('ab12Cd34Ef')).toBeVisible();
    await expectNoHorizontalOverflow(page, 'phone-photo-viewer');

    const stage = page.locator('[data-photo-stage="true"]');
    const box = await stage.boundingBox();
    expect(box).not.toBeNull();
    if (box) {
      const y = box.y + box.height / 2;
      await page.mouse.move(box.x + box.width * 0.8, y);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width * 0.2, y, { steps: 6 });
      await page.mouse.up();
    }
    await expect(page.getByText('zz98Yx76Wv')).toBeVisible();

    if (box) {
      const y = box.y + box.height / 2;
      await page.mouse.move(box.x + box.width * 0.2, y);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width * 0.8, y, { steps: 6 });
      await page.mouse.up();
    }
    await expect(page.getByText('ab12Cd34Ef')).toBeVisible();

    const tagInput = page.getByPlaceholder('Add tag…');
    await tagInput.fill('mobile-tag');
    await page.getByRole('button', { name: 'Add Tag' }).click();
    await expect(page.getByText('mobile-tag')).toBeVisible();
    await page.getByRole('button', { name: 'Close' }).last().click();

    // Portrait Tablet (768x1024): portal drawer still used; Landscape Tablet (1280x800): primary nav inline
    await page.setViewportSize({ width: 768, height: 1024 });
    await page.goto('/');
    await expect(page.getByRole('button', { name: 'Open menu' })).toBeVisible();

    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto('/');
    await expect(page.getByRole('navigation', { name: 'Primary navigation' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Open menu' })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('Admin Console drawer/sidebar, MetricChart tap & <360px tick thinning, mobile cards vs table, and Settings/Themes', async ({
    page,
  }) => {
    const errors = attachErrorCollector(page);
    await mockResponsiveApp(page);

    // 1. Phone 360x780: Admin drawer opens, MetricChart thins X-axis ticks & supports tap tooltip
    await page.setViewportSize({ width: 360, height: 780 });
    await page.goto('/admin');
    await expectHeaderNoOverlap(page);
    await page.getByRole('button', { name: 'Open navigation' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);

    const firstChartCard = page.locator('.recharts-wrapper').first();
    await expect(firstChartCard).toBeVisible();
    const xTicks = await firstChartCard.locator('[data-chart-tick="x"]').count();
    expect(xTicks).toBeLessThanOrEqual(4);
    expect(xTicks).toBeGreaterThanOrEqual(2);

    const thirdTab = firstChartCard.getByRole('tab').nth(2);
    await thirdTab.click();
    await expect(thirdTab).toHaveAttribute('aria-selected', 'true');
    // Tap outside chart clears selection
    await page.locator('header').click();
    await expect(thirdTab).toHaveAttribute('aria-selected', 'false');

    // 2. ResourceDataTable: Phone (<768px) uses cards, Tablet (>=768px) uses <table>
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto('/admin/users');
    await expect(page.locator('table')).toHaveCount(0);
    await expect(page.getByText('alice@example.com')).toBeVisible();
    await expectNoHorizontalOverflow(page, 'admin-users-phone');

    await page.setViewportSize({ width: 768, height: 1024 });
    await expect(page.locator('table')).toBeVisible();
    await expectNoHorizontalOverflow(page, 'admin-users-tablet-portrait');

    // 3. Landscape Tablet (1280x800): persistent sidebar + Settings FooterDesignerPanel + Themes
    await page.setViewportSize({ width: 1280, height: 800 });
    await expect(page.locator('aside')).toBeVisible();
    await page.goto('/admin/settings/appearance');
    await expectNoHorizontalOverflow(page, 'admin-appearance-tablet');
    await page.goto('/admin/themes');
    await expectNoHorizontalOverflow(page, 'admin-themes-tablet');

    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto('/admin/settings/appearance');
    await expectNoHorizontalOverflow(page, 'admin-appearance-phone');
    await page.goto('/admin/themes');
    await expectNoHorizontalOverflow(page, 'admin-themes-phone');
    expect(errors).toEqual([]);
  });
});
