import fs from 'node:fs';
import path from 'node:path';
import { expect, type Page, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown, meta?: Record<string, unknown>) {
  return meta
    ? { status: 'success', message: 'ok', data, meta }
    : { status: 'success', message: 'ok', data };
}

async function assertTablistGeometrySymmetric(page: Page) {
  const result = await page.evaluate(() => {
    const list = document.querySelector('[role="tablist"]');
    if (!list) return { ok: false, reason: 'missing tablist' };
    const lr = list.getBoundingClientRect();
    const cs = window.getComputedStyle(list);
    const bl = Number.parseFloat(cs.borderLeftWidth) || 0;
    const br = Number.parseFloat(cs.borderRightWidth) || 0;
    const bt = Number.parseFloat(cs.borderTopWidth) || 0;
    const bb = Number.parseFloat(cs.borderBottomWidth) || 0;
    const tabs = Array.from(list.querySelectorAll('[role="tab"]')).map((el) =>
      el.getBoundingClientRect(),
    );
    if (tabs.length < 2) return { ok: false, reason: `expected >=2 tabs, got ${tabs.length}` };
    const first = tabs[0];
    const last = tabs[tabs.length - 1];
    if (!first || !last) return { ok: false, reason: 'missing tab rects' };
    const topInset = first.top - (lr.top + bt);
    const bottomInset = lr.bottom - bb - first.bottom;
    const leftInset = first.left - (lr.left + bl);
    const rightInset = lr.right - br - last.right;
    const widthDiff = Math.abs(first.width - last.width);
    const verticalDrift = Math.abs(topInset - bottomInset);
    const horizontalDrift = Math.abs(leftInset - rightInset);
    return {
      ok:
        topInset >= 2.5 &&
        bottomInset >= 2.5 &&
        leftInset >= 2.5 &&
        rightInset >= 2.5 &&
        verticalDrift <= 1.5 &&
        horizontalDrift <= 1.5 &&
        widthDiff <= 1.5,
      topInset: Math.round(topInset * 10) / 10,
      bottomInset: Math.round(bottomInset * 10) / 10,
      leftInset: Math.round(leftInset * 10) / 10,
      rightInset: Math.round(rightInset * 10) / 10,
      widthDiff: Math.round(widthDiff * 10) / 10,
    };
  });
  expect(result, JSON.stringify(result)).toMatchObject({ ok: true });
}

test.describe('Auth Channel Visibility, TabBar Geometry & Redundant Subtitle Cleanup', () => {
  test('hides SMS options and redundant auth subtitles when SMS driver is disabled', async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    });
    await page.route('**/api/v1/configs', (r) =>
      r.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images' },
          appearance: { admin_style: 'comfortable', default_color_mode: 'dark', footer_text: '' },
          auth: {
            allow_register: true,
            allow_guest_upload: false,
            allow_public_explore: true,
            require_email_verify: false,
            require_sms_verify: false,
            mail_enabled: false,
            sms_enabled: false,
            captcha_enabled: true,
          },
          oauth_providers: [],
          user: null,
        }),
      }),
    );
    await page.route('**/api/v1/notices', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/captcha', (r) =>
      r.fulfill({
        json: envelope({
          captcha_key: 'cap-prof',
          image_base64:
            'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
        }),
      }),
    );
    await page.route('**/api/v1/pages', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/captcha', (r) =>
      r.fulfill({
        json: envelope({
          captcha_key: 'cap-1',
          image_base64:
            'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
        }),
      }),
    );

    // 1. /reset-password: no SMS tab, no redundant subtitle
    await page.goto('/reset-password');
    await expect(page.getByRole('heading', { name: '找回密码' })).toBeVisible();
    await expect(page.getByText('短信验证')).toHaveCount(0);
    await expect(page.getByRole('tablist')).toHaveCount(0);
    await expect(page.getByText('验证邮箱或手机号后重置登录密码')).toHaveCount(0);
    await expect(page.getByText('重置将吊销全部 API 令牌')).toHaveCount(0);

    // 2. /register: no SMS tab, no redundant subtitle, no dead verify-code row when mail_enabled=false
    await page.goto('/register');
    await expect(page.getByRole('heading', { name: '创建账号' })).toBeVisible();
    await expect(page.getByText('短信验证')).toHaveCount(0);
    await expect(page.getByRole('tablist')).toHaveCount(0);
    await expect(page.getByText('注册新账号以管理图片')).toHaveCount(0);
    await expect(page.getByRole('button', { name: '发送验证码' })).toHaveCount(0);

    // 3. /login: account label is concise without parenthetical helper text or redundant subtitle
    await page.goto('/login');
    await expect(page.getByRole('heading', { name: '登录账号' })).toBeVisible();
    await expect(page.locator('label[for="login-account"]')).toHaveText(/账号/);
    await expect(page.getByText('用户名 / 邮箱')).toHaveCount(0);
    await expect(page.getByText('手机号')).toHaveCount(0);
    await expect(page.getByText('使用用户名、邮箱或手机号登录您的图床空间')).toHaveCount(0);
  });

  test('renders symmetric, drift-free Mail/SMS tabs when both channels are enabled', async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    });
    await page.route('**/api/v1/configs', (r) =>
      r.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images' },
          appearance: { admin_style: 'comfortable', default_color_mode: 'dark', footer_text: '' },
          auth: {
            allow_register: true,
            allow_guest_upload: false,
            allow_public_explore: true,
            mail_enabled: true,
            sms_enabled: true,
            captcha_enabled: true,
          },
          oauth_providers: [],
          user: null,
        }),
      }),
    );
    await page.route('**/api/v1/notices', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/pages', (r) => r.fulfill({ json: envelope([]) }));
    let captchaHits = 0;
    await page.route('**/api/v1/captcha', (r) => {
      captchaHits += 1;
      return r.fulfill({
        json: envelope({
          captcha_key: `cap-${captchaHits}`,
          image_base64:
            'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
        }),
      });
    });

    await page.goto('/reset-password');
    await expect(page.getByRole('tab', { name: '邮箱验证' })).toBeVisible();
    await expect(page.getByRole('tab', { name: '短信验证' })).toBeVisible();
    await assertTablistGeometrySymmetric(page);
    await page.locator('#reset-target').fill('user@example.test');
    await page.waitForTimeout(200);
    expect(captchaHits).toBe(1);

    // Switch to SMS tab and verify geometry remains exact & input flips to phone
    await page.getByRole('tab', { name: '短信验证' }).click();
    await expect(page.getByText('手机号码')).toBeVisible();
    await assertTablistGeometrySymmetric(page);
    expect(captchaHits).toBe(1);

    // /register loads captcha once and does not loop on typing
    await page.goto('/register');
    await expect(page.locator('#reg-username')).toBeVisible();
    await page.locator('#reg-username').fill('alice_no_loop');
    await page.waitForTimeout(200);
    expect(captchaHits).toBe(2);

    // /login displays concise account label and fetches captcha once
    await page.goto('/login');
    await expect(page.locator('label[for="login-account"]')).toHaveText(/账号/);
    await page.locator('#login-account').fill('alice');
    await page.waitForTimeout(200);
    expect(captchaHits).toBe(3);
  });
});

test.describe('Regular User (role: user) Full Portal Walkthrough & Admin Guard', () => {
  test('regular user navigates every user feature cleanly and is strictly blocked from /admin', async ({
    page,
  }) => {
    const rawSamplePhoto = JSON.parse(
      fs.readFileSync(path.join(CONTRACTS_DIR, 'photo_dto.json'), 'utf8'),
    )[0];
    const samplePhoto = {
      ...rawSamplePhoto,
      url: '/logo.png',
      thumbnail_url: '/logo.png',
      links: {
        ...rawSamplePhoto.links,
        url: '/logo.png',
        thumbnail_url: '/logo.png',
      },
    };
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(err.message));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(msg.text());
    });

    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    });

    let adminEndpointHit = false;
    await page.route('**/api/v1/admin/**', (r) => {
      adminEndpointHit = true;
      return r.fulfill({
        status: 403,
        json: { status: 'error', code: 'FORBIDDEN', message: 'administrator privileges required' },
      });
    });

    await page.route('**/api/v1/configs', (r) =>
      r.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images' },
          appearance: { admin_style: 'comfortable', default_color_mode: 'dark', footer_text: '' },
          auth: {
            allow_register: true,
            allow_guest_upload: false,
            allow_public_explore: true,
            mail_enabled: false,
            sms_enabled: false,
            captcha_enabled: false,
          },
          oauth_providers: [],
          user: {
            id: 'user-alice',
            username: 'alice',
            nickname: 'Alice',
            email: 'alice@example.test',
            role: 'user',
            used_capacity: 204800,
            total_capacity: 1073741824,
          },
        }),
      }),
    );
    await page.route('**/api/v1/user/profile', (r) =>
      r.fulfill({
        json: envelope({
          id: 'user-alice',
          username: 'alice',
          nickname: 'Alice',
          email: 'alice@example.test',
          phone: '',
          role: 'user',
          used_capacity: 204800,
          base_capacity: 1073741824,
          total_capacity: 1073741824,
        }),
      }),
    );
    await page.route('**/api/v1/stat', (r) =>
      r.fulfill({
        json: envelope({
          total_photos: 12,
          total_users: 2,
          total_storage_bytes: 1024000,
          today_uploads: 2,
        }),
      }),
    );
    await page.route('**/api/v1/storages**', (r) =>
      r.fulfill({
        json: envelope([{ id: 'st-local', name: '本地储存', provider: 'local', is_default: true }]),
      }),
    );
    await page.route('**/api/v1/notices', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/captcha', (r) =>
      r.fulfill({
        json: envelope({
          captcha_key: 'cap-prof',
          image_base64:
            'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
        }),
      }),
    );
    await page.route('**/api/v1/pages', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/plans', (r) =>
      r.fulfill({ json: envelope({ plans: [], payment_channels: [] }) }),
    );
    await page.route('**/api/v1/oauth/binds', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/user/photos**', (r) =>
      r.fulfill({ json: envelope([samplePhoto], { page: 1, per_page: 24, total: 1 }) }),
    );
    await page.route('**/api/v1/user/albums**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
    );
    await page.route('**/api/v1/user/shares**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
    );
    await page.route('**/api/v1/user/orders**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
    );
    await page.route('**/api/v1/user/tickets**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
    );
    await page.route('**/api/v1/user/tokens**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
    );
    await page.route('**/api/v1/user/notifications**', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/explore/**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 24, total: 0 }) }),
    );

    // 1. Regular user does NOT see Admin Console link in header or footer
    await page.goto('/');
    await expect(page.locator('footer')).not.toContainText('管理后台');

    // 1b. Clicking top-right avatar dropdown on a scrollable page must cause 0px layout shift
    const measureLayout = () =>
      page.evaluate(() => {
        const hdr = document.querySelector('header > div')?.getBoundingClientRect();
        const main = document.querySelector('main')?.getBoundingClientRect();
        return {
          hdrLeft: hdr?.left ?? 0,
          hdrWidth: hdr?.width ?? 0,
          mainLeft: main?.left ?? 0,
          mainWidth: main?.width ?? 0,
          scrollLocked: document.body.hasAttribute('data-scroll-locked'),
        };
      });
    const beforeAvatar = await measureLayout();
    await page
      .locator('header')
      .getByRole('button', { name: /Alice|alice/ })
      .click();
    await expect(page.getByRole('menu')).toBeVisible();
    const duringAvatar = await measureLayout();
    expect(duringAvatar.scrollLocked).toBe(false);
    expect(Math.abs(duringAvatar.hdrLeft - beforeAvatar.hdrLeft)).toBeLessThan(0.5);
    expect(Math.abs(duringAvatar.hdrWidth - beforeAvatar.hdrWidth)).toBeLessThan(0.5);
    expect(Math.abs(duringAvatar.mainLeft - beforeAvatar.mainLeft)).toBeLessThan(0.5);
    expect(Math.abs(duringAvatar.mainWidth - beforeAvatar.mainWidth)).toBeLessThan(0.5);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('menu')).toHaveCount(0);

    // 2. Visit all regular-user portal routes cleanly
    const userRoutes: Array<[string, string]> = [
      ['/upload', '上传图片'],
      ['/photos', '我的图片'],
      ['/albums', '我的相册'],
      ['/explore', '图片广场'],
      ['/plans', '价格方案'],
      ['/user/orders', '我的订单'],
      ['/user/tickets', '工单支持'],
      ['/tokens', '个人设置'],
      ['/profile', '个人设置'],
    ];
    for (const [routePath, heading] of userRoutes) {
      await page.goto(routePath);
      await expect(page.getByRole('heading', { name: heading }).first()).toBeVisible();
      if (routePath === '/albums') {
        const beforeDialog = await measureLayout();
        await page.getByRole('button', { name: '新建相册' }).first().click();
        await expect(page.getByRole('dialog')).toBeVisible();
        const duringDialog = await measureLayout();
        expect(Math.abs(duringDialog.hdrLeft - beforeDialog.hdrLeft)).toBeLessThan(0.5);
        expect(Math.abs(duringDialog.hdrWidth - beforeDialog.hdrWidth)).toBeLessThan(0.5);
        await page.keyboard.press('Escape');
      }
    }

    // 2b. Open user dropdown menu (verify no 管理后台 item!) and navigate to /shares strictly within Frontend PortalLayout
    await page
      .locator('header')
      .getByRole('button', { name: /Alice|alice/ })
      .click();
    await expect(page.getByRole('menuitem', { name: '管理后台' })).toHaveCount(0);
    await page.getByRole('menuitem', { name: '我的分享' }).click();
    await expect(page).toHaveURL(/\/shares$/);
    await expect(page.locator('[data-portal-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-admin-shell]')).toHaveCount(0);
    await expect(page.getByRole('heading', { name: '我的分享' }).first()).toBeVisible();

    // 2c. Direct refresh on /shares also serves SPA cleanly
    await page.reload();
    await expect(page.getByRole('heading', { name: '我的分享' }).first()).toBeVisible();

    // 3. On /profile -> 密码与绑定 tab: SMS binding card hidden when sms_enabled=false & phone=""
    await page.goto('/profile');
    await page.getByRole('tab', { name: '密码与绑定' }).click();
    await expect(page.getByText('修改登录密码')).toBeVisible();
    await expect(page.getByText('绑定 / 更换手机号')).toHaveCount(0);

    // 4. Direct navigation to /admin and /admin/settings is blocked by RequireAdmin
    for (const adminPath of ['/admin', '/admin/settings']) {
      await page.goto(adminPath);
      await expect(page.getByText('无权限访问管理后台')).toBeVisible();
    }
    expect(adminEndpointHit).toBe(false);
    expect(errors).toEqual([]);
  });
});
