import fs from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

test('encrypted album unlock flow transitions from locked prompt to unlocked photo grid', async ({
  page,
}) => {
  const lockedPayload = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'album_detail_locked.json'), 'utf8'),
  );
  const unlockedPayload = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'album_detail_unlocked.json'), 'utf8'),
  );

  await page.addInitScript(() => {
    window.localStorage.setItem('omi_lang', 'en-US');
  });

  await page.route('**/api/v2/configs', async (route) => {
    await route.fulfill({
      json: envelope({
        installed: true,
        site: { name: 'Oh-My-Images' },
        auth: { allow_guest_upload: true, allow_register: true },
        user: null,
      }),
    });
  });

  const pngBytes = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
    'base64',
  );
  await page.route('https://img.example.com/**', async (route) => {
    await route.fulfill({ status: 200, contentType: 'image/png', body: pngBytes });
  });

  await page.route('**/api/v2/notices', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });
  await page.route('**/api/v2/pages', async (route) => {
    await route.fulfill({ json: envelope([]) });
  });

  let isUnlocked = false;
  await page.route('**/api/v2/explore/albums/album-123', async (route) => {
    await route.fulfill({
      json: envelope(isUnlocked ? unlockedPayload : lockedPayload),
    });
  });

  await page.route('**/api/v2/explore/albums/album-123/unlock', async (route) => {
    const body = route.request().postDataJSON() as { password?: string };
    if (body?.password !== 'secret-pass') {
      await route.fulfill({
        status: 403,
        json: { status: 'error', code: 'INVALID_PASSWORD', message: 'Wrong password' },
      });
      return;
    }
    isUnlocked = true;
    await route.fulfill({ json: envelope({ unlocked: true }) });
  });

  await page.goto('/albums/album-123');

  await expect(page.getByText(lockedPayload.album.name)).toBeVisible();
  await expect(page.locator('#album-unlock-pwd')).toBeVisible();

  await page.locator('#album-unlock-pwd').fill('secret-pass');
  await page.getByRole('button', { name: /Unlock/i }).click();

  await expect(page.locator('#album-unlock-pwd')).toHaveCount(0);
  await expect(page.locator('img[alt="Mountain Sunrise"]').first()).toBeVisible();
});
