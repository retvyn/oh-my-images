import { expect, test } from '@playwright/test';

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

test('installer SSE 4-step wizard completes end-to-end without EnvStep', async ({ page }) => {
  await page.addInitScript(() => {
    window.localStorage.setItem('omi_lang', 'en-US');
  });

  await page.route('**/api/v2/configs', async (route) => {
    await route.fulfill({ json: envelope({ installed: false }) });
  });

  await page.route('**/install/status', async (route) => {
    await route.fulfill({
      json: envelope({
        installed: false,
        install_token_required: false,
        data_dir_writable: true,
        media_engine_healthy: true,
        checks: [
          { name: 'data_dir', passed: true, detail: './data writable' },
          { name: 'media_engine', passed: true, detail: 'omi-media-engine 1.0.0 ready' },
        ],
      }),
    });
  });

  await page.route('**/install/check-db', async (route) => {
    await route.fulfill({
      json: envelope({
        pg_version: 'PostgreSQL 19.0',
        pg_major: 19,
        supported: true,
        pg_duckdb_available: true,
        ducklake_ready: true,
        lakehouse_path: '/var/lib/lakehouse',
      }),
    });
  });

  await page.route('**/install/execute', async (route) => {
    const sseBody = [
      'data: {"step":"migrate","percent":35,"message":"Applying database migrations","installed":false}\n\n',
      'data: {"step":"seed","percent":75,"message":"Seeding default groups and admin","installed":false}\n\n',
      'data: {"step":"done","percent":100,"message":"Installation finished","installed":true}\n\n',
    ].join('');
    await route.fulfill({
      status: 200,
      contentType: 'text/event-stream',
      body: sseBody,
    });
  });

  await page.goto('/');

  // Verify 4-step progress bar (EnvStep removed in Wave 1)
  await expect(page.locator('nav[aria-label="Installation steps"] ol > li')).toHaveCount(4);

  // Step 1: License
  await expect(page.getByRole('heading', { name: 'Software License & Disclaimer' })).toBeVisible();
  await page.locator('#license-accept').click();
  await page.getByRole('button', { name: 'Continue' }).click();

  // Step 2: Database probe (no EnvStep in between, single-row success banner)
  await expect(page.getByText('Runtime & Permissions Check')).toHaveCount(0);
  await expect(page.getByText('Go Runtime')).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Database Configuration' })).toBeVisible();
  await page.getByRole('button', { name: /Test Connection/i }).click();
  await expect(page.getByText('Database connected')).toBeVisible();
  await expect(page.getByText('PG 19')).toHaveCount(0);
  await page.getByRole('button', { name: 'Continue' }).click();

  // Step 3 -> 4: Site & Admin SSE execution
  await expect(page.getByText('Site & Superadmin Configuration')).toBeVisible();
  await page.locator('#admin-email').fill('admin@example.com');
  await page.locator('#admin-password').fill('AdminPass123!');
  await page.locator('#admin-confirm-password').fill('AdminPass123!');
  await page.getByRole('button', { name: /Start Installation/i }).click();

  await expect(page.getByText('Installation Complete')).toBeVisible();
  await expect(page.getByText('admin@example.com')).toBeVisible();
});
