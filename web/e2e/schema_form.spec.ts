import fs from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

test('SchemaForm renders localized Gemini Nano Banana driver fields and submits structured options', async ({
  page,
}) => {
  const driverSchemas = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'driver_schemas.json'), 'utf8'),
  );

  await page.addInitScript(() => {
    window.localStorage.setItem('omi_lang', 'zh-CN');
  });

  await page.route('**/api/v1/configs', async (route) => {
    await route.fulfill({
      json: envelope({
        installed: true,
        site: { name: 'Oh-My-Images' },
        auth: { allow_guest_upload: false, allow_register: false },
        user: {
          id: 'admin-1',
          username: 'admin',
          role: 'admin',
          used_capacity: 0,
          total_capacity: 1073741824,
        },
      }),
    });
  });

  await page.route('**/api/v1/admin/notifications**', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });

  await page.route('**/api/v1/admin/schemas/drivers', async (route) => {
    await route.fulfill({ json: envelope(driverSchemas) });
  });

  const captured: { payload: Record<string, unknown> | null } = { payload: null };
  await page.route('**/api/v1/admin/drivers**', async (route) => {
    const req = route.request();
    if (req.method() === 'GET') {
      await route.fulfill({
        json: {
          status: 'success',
          message: 'ok',
          data: [],
          meta: { page: 1, per_page: 20, total: 0 },
        },
      });
      return;
    }
    if (req.method() === 'POST') {
      captured.payload = req.postDataJSON() as Record<string, unknown>;
      await route.fulfill({
        status: 201,
        json: envelope({
          id: 'drv-gemini-1',
          ...captured.payload,
          created_at: '2026-12-11T10:00:00Z',
        }),
      });
    }
  });

  await page.goto('/admin/drivers/ai');

  await expect(page.getByRole('heading', { name: '视觉润色' }).first()).toBeVisible();
  await expect(page.locator('aside').getByRole('link', { name: '管理' })).toBeVisible();
  await expect(
    page.locator('aside').getByRole('link', { name: '设置', exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole('navigation', { name: '设置' }).getByText('驱动与能力'),
  ).toBeVisible();
  const portalLink = page.locator('header a[href="/"][target="_blank"]');
  await expect(portalLink).toBeVisible();
  await expect(portalLink).toHaveAttribute('rel', /noopener/);
  await page.getByRole('button', { name: '新建驱动' }).click();

  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();

  await dialog.locator('#drv-name').fill('Gemini Nano Banana');

  // Switch provider select to Gemini (Nano Banana)
  await dialog.getByRole('combobox').first().selectOption({ label: 'Google Gemini (Nano Banana)' });

  await expect(dialog.locator('#schema-field-enhance_model')).toHaveValue('gemini-2.5-flash-image');
  await dialog.locator('#schema-field-api_key').fill('AIzaTestKey12345');

  await dialog.getByRole('button', { name: '保存更改' }).click();

  await expect.poll(() => captured.payload).not.toBeNull();
  const savedPayload = captured.payload;
  expect(savedPayload?.category).toBe('ai');
  expect(savedPayload?.provider).toBe('gemini');
  expect(savedPayload?.name).toBe('Gemini Nano Banana');
  expect((savedPayload?.options as Record<string, unknown>)?.api_key).toBe('AIzaTestKey12345');
  expect((savedPayload?.options as Record<string, unknown>)?.enhance_model).toBe(
    'gemini-2.5-flash-image',
  );
});
