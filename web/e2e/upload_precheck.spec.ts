import fs from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

test('WebCrypto SHA-256 precheck instant upload hits existing photo', async ({ page }) => {
  const samplePhoto = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'photo_dto.json'), 'utf8'),
  )[0];

  await page.addInitScript(() => {
    window.localStorage.setItem('omi_lang', 'en-US');
  });

  await page.route('**/api/v1/configs', async (route) => {
    await route.fulfill({
      json: envelope({
        installed: true,
        site: { name: 'Oh-My-Images' },
        auth: { allow_guest_upload: true, allow_register: true },
        user: {
          id: 'u1',
          username: 'alice',
          role: 'user',
          used_capacity: 0,
          total_capacity: 1073741824,
        },
      }),
    });
  });

  await page.route('**/api/v1/user/notifications**', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });
  await page.route('**/api/v1/user/albums**', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });

  await page.route('**/api/v1/notices', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });
  await page.route('**/api/v1/pages', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });
  await page.route('**/api/v1/storages**', async (route) => {
    await route.fulfill({
      json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }]),
    });
  });

  const captured: { precheck: Record<string, unknown> | null } = { precheck: null };
  await page.route('**/api/v1/upload/precheck', async (route) => {
    captured.precheck = route.request().postDataJSON() as Record<string, unknown>;
    await route.fulfill({
      json: envelope({
        hit: true,
        photo: samplePhoto,
      }),
    });
  });

  await page.goto('/upload');

  const pngBytes = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
    'base64',
  );

  await page.locator('input[type="file"][multiple]').setInputFiles({
    name: 'instant-test.png',
    mimeType: 'image/png',
    buffer: pngBytes,
  });

  await expect(page.getByText('instant-test.png')).toBeVisible();
  await page.getByRole('button', { name: /^Upload \(1\)$/i }).click();

  await expect.poll(() => captured.precheck).not.toBeNull();
  const capturedPrecheck = captured.precheck;
  expect(String(capturedPrecheck?.sha256)).toMatch(/^[a-f0-9]{64}$/);
  expect(capturedPrecheck?.original_name).toBe('instant-test.png');

  await expect(page.getByText(samplePhoto.url).first()).toBeVisible();
});
