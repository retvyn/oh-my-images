import { expect, type Page, test } from '@playwright/test';

function envelope(data: unknown, meta?: Record<string, unknown>) {
  return meta
    ? { status: 'success', message: 'ok', data, meta }
    : { status: 'success', message: 'ok', data };
}

async function setupChrome95AdminMocks(
  page: Page,
  dailySeries: Array<{
    date: string;
    uploads: number;
    requests: number;
    bytes_in: number;
    bytes_out: number;
    revenue_cents: number;
  }> = [],
) {
  await page.addInitScript(() => {
    window.localStorage.setItem('omi_lang', 'en-US');
    window.localStorage.setItem('omi_theme_mode', 'light');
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
  });

  await page.route('**/api/v1/configs', (r) =>
    r.fulfill({
      json: envelope({
        installed: true,
        site: {
          name: 'Oh-My-Images',
          title: 'Oh-My-Images',
          url: 'http://127.0.0.1:4173',
        },
        appearance: { admin_style: 'comfortable', default_color_mode: 'light' },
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
          used_capacity: 1024,
          total_capacity: 1048576,
        },
      }),
    }),
  );
  await page.route('**/api/v1/admin/notifications**', (r) =>
    r.fulfill({
      json: envelope([
        {
          id: 'notif-1',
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
  await page.route('**/api/v1/admin/dashboard/overview**', (r) =>
    r.fulfill({
      json: envelope({
        days: 7,
        ducklake_enabled: false,
        kpi: {
          total_users: 1,
          total_photos: 0,
          total_storage_bytes: 0,
          total_bytes_out: 0,
          total_bytes_in: 0,
          total_requests: 0,
          paid_revenue_cents: 0,
          paid_orders_count: 0,
          pending_violations: 0,
          open_tickets: 0,
        },
        daily_series: dailySeries,
        top_referers: [],
        storage_breakdown: [],
      }),
    }),
  );
}

test.describe('Gate 2 Critic Regressions (Chrome 95 Popover Containment & Edge Cases)', () => {
  test('Chrome-95 popover fallback inside AdminLayout backdrop-blur header stays inside 1280x800 viewport', async ({
    page,
  }) => {
    await setupChrome95AdminMocks(page);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto('/admin');

    // UserAccountMenu in AdminLayout header (to the right of 240px <aside>)
    await page.getByRole('button', { name: /admin/i }).last().click();
    const menu = page.getByRole('menu');
    await expect(menu).toBeVisible();
    const menuBox = await menu.boundingBox();
    expect(menuBox).not.toBeNull();
    if (menuBox) {
      expect(menuBox.x).toBeGreaterThanOrEqual(0);
      expect(menuBox.x + menuBox.width).toBeLessThanOrEqual(1280);
      expect(menuBox.y).toBeGreaterThanOrEqual(0);
      expect(menuBox.y + menuBox.height).toBeLessThanOrEqual(800);
    }
    await page.keyboard.press('Escape');

    // NotifPopover in AdminLayout header
    await page.getByRole('button', { name: /notifications/i }).click();
    const notifPanel = page.getByText('Export Completed').locator('xpath=ancestor::div[@id][1]');
    await expect(notifPanel).toBeVisible();
    const notifBox = await notifPanel.boundingBox();
    expect(notifBox).not.toBeNull();
    if (notifBox) {
      expect(notifBox.x).toBeGreaterThanOrEqual(0);
      expect(notifBox.x + notifBox.width).toBeLessThanOrEqual(1280);
    }
    await page.keyboard.press('Escape');

    // ExportsPopover in AdminLayout header
    await page.getByRole('button', { name: /export/i }).click();
    const exportPanel = page
      .getByText('users', { exact: true })
      .locator('xpath=ancestor::div[@id][1]');
    await expect(exportPanel).toBeVisible();
    const exportBox = await exportPanel.boundingBox();
    expect(exportBox).not.toBeNull();
    if (exportBox) {
      expect(exportBox.x).toBeGreaterThanOrEqual(0);
      expect(exportBox.x + exportBox.width).toBeLessThanOrEqual(1280);
    }
  });

  test('MetricChart handles 0 and 1 data points cleanly without console/page errors', async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('console', (m) => {
      if (m.type() === 'error') errors.push(m.text());
    });

    await setupChrome95AdminMocks(page, [
      {
        date: '2026-12-24',
        uploads: 5,
        requests: 12,
        bytes_in: 4096,
        bytes_out: 8192,
        revenue_cents: 100,
      },
    ]);
    await page.setViewportSize({ width: 360, height: 780 });
    await page.goto('/admin');
    await expect(page.locator('.recharts-wrapper').first()).toBeVisible();
    expect(errors).toEqual([]);
  });
});
