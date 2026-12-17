import { deflateSync } from 'node:zlib';
import { expect, test } from '@playwright/test';

const REAL_BACKEND = process.env.E2E_REAL_BACKEND === '1';

function crc32(buf: Buffer): number {
  let crc = 0xffffffff;
  for (const byte of buf) {
    crc ^= byte;
    for (let i = 0; i < 8; i++) {
      crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Buffer): Buffer {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const tag = Buffer.from(type, 'ascii');
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([tag, data])), 0);
  return Buffer.concat([len, tag, data, crcBuf]);
}

/** Generates a valid, unique 16x16 RGBA PNG so precheck always misses (`hit: false`). */
function makeUniquePng(seed: number): Buffer {
  const width = 16;
  const height = 16;
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  const raw = Buffer.alloc(height * (1 + width * 4));
  for (let y = 0; y < height; y++) {
    const rowStart = y * (1 + width * 4);
    raw[rowStart] = 0; // filter None
    for (let x = 0; x < width; x++) {
      const px = rowStart + 1 + x * 4;
      raw[px] = (seed + x * 13) & 0xff;
      raw[px + 1] = ((seed >> 8) + y * 17) & 0xff;
      raw[px + 2] = ((seed >> 16) + x * 7 + y * 11) & 0xff;
      raw[px + 3] = 255;
    }
  }
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([
    sig,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', deflateSync(raw)),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

test.describe('Real-backend unmocked vertical stack E2E', () => {
  test.skip(
    !REAL_BACKEND,
    'Requires live oh-my-images binary + PG19 (set E2E_REAL_BACKEND=1 and E2E_BASE_URL)',
  );

  test('@install probes health/metrics and completes 4-step installer SSE against live PG19', async ({
    page,
  }) => {
    test.setTimeout(90_000);
    const pageErrors: string[] = [];
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'en-US');
    });

    // 1. Live binary operational endpoints
    const healthResp = await page.request.get('/healthz');
    expect(healthResp.status()).toBe(200);
    expect(await healthResp.text()).toContain('"status":"ok"');

    const readyResp = await page.request.get('/readyz');
    expect(readyResp.status()).toBe(200);
    expect(await readyResp.text()).toContain('"status":"ok"');

    const metricsResp = await page.request.get('/metrics');
    expect(metricsResp.status()).toBe(200);
    expect(await metricsResp.text()).toContain('omi_db_pool_connections');

    const adminEmail = process.env.E2E_ADMIN_EMAIL || 'e2e-admin@example.com';
    const adminPassword = process.env.E2E_ADMIN_PASSWORD || 'AdminPass123!';

    // 2. Real 4-step installer against live PG19
    const cfgResp = await page.request.get('/api/v2/configs');
    expect(cfgResp.status()).toBe(200);
    const cfgJson = (await cfgResp.json()) as { data?: { installed?: boolean } };

    if (!cfgJson.data?.installed) {
      await page.goto('/');
      await expect(page.locator('nav[aria-label="Installation steps"] ol > li')).toHaveCount(4);

      await page.locator('#license-accept').click();
      await page.getByRole('button', { name: 'Continue' }).click();

      await expect(page.getByRole('heading', { name: 'Database Configuration' })).toBeVisible();
      if (process.env.E2E_INSTALL_TOKEN) {
        const tokInput = page.locator('#install-token');
        if (await tokInput.isVisible()) {
          await tokInput.fill(process.env.E2E_INSTALL_TOKEN);
        }
      }
      await page.locator('#db-host').fill(process.env.E2E_PG_HOST || '127.0.0.1');
      await page.locator('#db-port').fill(process.env.E2E_PG_PORT || '55432');
      await page.locator('#db-user').fill(process.env.E2E_PG_USER || 'omi');
      await page.locator('#db-password').fill(process.env.E2E_PG_PASS || 'omi_test_pass');
      await page.locator('#db-name').fill(process.env.E2E_PG_DB || 'omi_e2e_real');
      await page.getByRole('button', { name: /Test Connection/i }).click();
      await expect(page.getByText('Database connected')).toBeVisible({ timeout: 15_000 });
      await page.getByRole('button', { name: 'Continue' }).click();

      await expect(page.getByText('Site & Superadmin Configuration')).toBeVisible();
      await page.locator('#admin-username').fill('e2eadmin');
      await page.locator('#admin-email').fill(adminEmail);
      await page.locator('#admin-password').fill(adminPassword);
      await page.locator('#admin-confirm-password').fill(adminPassword);
      await page.getByRole('button', { name: /Start Installation/i }).click();
      await expect(page.getByText('Installation Complete')).toBeVisible({ timeout: 45_000 });
    }

    const postInstallCfg = (await (await page.request.get('/api/v2/configs')).json()) as {
      data?: { installed?: boolean };
    };
    expect(postInstallCfg.data?.installed).toBe(true);
    expect(pageErrors).toEqual([]);
  });

  test('@app executes login, real binary upload, SIMD WebP transform, /photos, and /admin/settings', async ({
    page,
  }) => {
    test.setTimeout(90_000);
    const pageErrors: string[] = [];
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'en-US');
    });

    const adminEmail = process.env.E2E_ADMIN_EMAIL || 'e2e-admin@example.com';
    const adminPassword = process.env.E2E_ADMIN_PASSWORD || 'AdminPass123!';

    // 1. Real cookie + CSRF login (requires test harness to configure auth.captcha_enabled=false)
    await page.goto('/login');
    await page.locator('#login-account').fill(adminEmail);
    await page.locator('#login-password').fill(adminPassword);
    await page.getByRole('button', { name: /Sign In|Log In|Login/i }).click();
    await expect(page).not.toHaveURL(/\/login/, { timeout: 15_000 });

    // 2. Real binary multipart upload (precheck hit=false -> Uppy XHR POST /api/v2/upload)
    await page.goto('/upload');
    const precheckPromise = page.waitForResponse(
      (r) => r.url().includes('/api/v2/upload/precheck') && r.request().method() === 'POST',
    );
    const uploadPromise = page.waitForResponse(
      (r) => r.url().endsWith('/api/v2/upload') && r.request().method() === 'POST',
    );

    const pngBytes = makeUniquePng(Date.now());
    await page.locator('input[type="file"]').setInputFiles({
      name: 'real-stack-e2e.png',
      mimeType: 'image/png',
      buffer: pngBytes,
    });
    await expect(page.getByText('real-stack-e2e.png')).toBeVisible();
    await page.getByRole('button', { name: /^Upload \(1\)$/i }).click();

    const precheckResp = await precheckPromise;
    expect(precheckResp.status()).toBe(200);
    const precheckBody = (await precheckResp.json()) as { data?: { hit?: boolean } };
    expect(precheckBody.data?.hit).toBe(false);

    const uploadResp = await uploadPromise;
    expect(uploadResp.status()).toBe(201);
    const uploadBody = (await uploadResp.json()) as {
      data?: { short_key?: string; url?: string };
    };
    const shortKey = uploadBody.data?.short_key;
    expect(shortKey).toBeTruthy();

    // 3. Real /i/{key} delivery + in-process SIMD WebP cloud transform
    const origResp = await page.request.get(`/i/${shortKey}`);
    expect(origResp.status()).toBe(200);
    expect(origResp.headers()['content-type']).toContain('image/png');

    const webpResp = await page.request.get(`/i/${shortKey}?w=8&fmt=webp`);
    expect(webpResp.status()).toBe(200);
    expect(webpResp.headers()['content-type']).toContain('image/webp');
    expect((await webpResp.body()).byteLength).toBeGreaterThan(16);

    // 4. Real /photos page renders the uploaded photo from PG19
    await page.goto('/photos');
    await expect(page.getByText('real-stack-e2e.png').first()).toBeVisible({ timeout: 15_000 });

    // 5. Real /admin/settings hydration & authenticated admin API
    await page.goto('/admin/settings');
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible({ timeout: 15_000 });

    expect(pageErrors).toEqual([]);
  });
});
