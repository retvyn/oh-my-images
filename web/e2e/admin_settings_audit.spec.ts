import fs from 'node:fs';
import path from 'node:path';
import { expect, type Page, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown, meta?: Record<string, unknown>) {
  return meta
    ? { status: 'success', message: 'ok', data, meta }
    : { status: 'success', message: 'ok', data };
}

/**
 * Checks every visible SVG and IMG inside `main` / `header` against every visible text node
 * using exact DOM Range bounding boxes, returning any overlapping pairs.
 */
async function findIconTextOverlaps(page: Page) {
  return page.evaluate(() => {
    const isVisible = (el: Element) => {
      const s = window.getComputedStyle(el);
      if (s.display === 'none' || s.visibility === 'hidden' || Number.parseFloat(s.opacity) === 0)
        return false;
      const r = el.getBoundingClientRect();
      return r.width > 0.5 && r.height > 0.5;
    };

    const icons = Array.from(
      document.querySelectorAll('header svg, header img, main svg, main img'),
    )
      .filter((el) => {
        if (!isVisible(el)) return false;
        // Skip decorative background images or full-size photo previews
        const r = el.getBoundingClientRect();
        return r.width <= 64 && r.height <= 64;
      })
      .map((el) => ({
        tag: el.tagName.toLowerCase(),
        cls: el.getAttribute('class') ?? '',
        rect: el.getBoundingClientRect(),
      }));

    const textBoxes: Array<{ text: string; rect: DOMRect }> = [];
    for (const root of Array.from(document.querySelectorAll('header, main'))) {
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      let node = walker.nextNode();
      while (node) {
        const raw = node.textContent?.trim() ?? '';
        const parent = node.parentElement;
        if (raw && parent && isVisible(parent)) {
          const range = document.createRange();
          range.selectNodeContents(node);
          for (const rect of Array.from(range.getClientRects())) {
            let left = rect.left;
            let top = rect.top;
            let right = rect.right;
            let bottom = rect.bottom;
            let cur: HTMLElement | null = parent;
            while (cur && cur !== document.body) {
              const cs = window.getComputedStyle(cur);
              if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible') {
                const cr = cur.getBoundingClientRect();
                if (cs.overflowX !== 'visible') {
                  left = Math.max(left, cr.left);
                  right = Math.min(right, cr.right);
                }
                if (cs.overflowY !== 'visible') {
                  top = Math.max(top, cr.top);
                  bottom = Math.min(bottom, cr.bottom);
                }
              }
              cur = cur.parentElement;
            }
            if (right - left > 0.5 && bottom - top > 0.5) {
              textBoxes.push({
                text: raw.slice(0, 40),
                rect: new DOMRect(left, top, right - left, bottom - top),
              });
            }
          }
        }
        node = walker.nextNode();
      }
    }

    const overlaps: Array<{
      icon: string;
      text: string;
      ix: number;
      iy: number;
    }> = [];
    for (const ic of icons) {
      for (const tb of textBoxes) {
        const ix = Math.min(ic.rect.right, tb.rect.right) - Math.max(ic.rect.left, tb.rect.left);
        const iy = Math.min(ic.rect.bottom, tb.rect.bottom) - Math.max(ic.rect.top, tb.rect.top);
        if (ix > 1.5 && iy > 1.5) {
          overlaps.push({
            icon: `${ic.tag}(${Math.round(ic.rect.left)},${Math.round(ic.rect.top)},${Math.round(ic.rect.width)}x${Math.round(ic.rect.height)})`,
            text: tb.text,
            ix: Math.round(ix),
            iy: Math.round(iy),
          });
        }
      }
    }
    return overlaps;
  });
}

test.describe('Auth & Login Icon-Text Overlap Regression Audit', () => {
  test('zero icon/text overlap on /login (normal + error + OAuth + broken logo), /upload login card, /register, and /reset-password', async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    });

    await page.route('**/api/v2/configs', async (route) => {
      await route.fulfill({
        json: envelope({
          installed: true,
          site: {
            name: 'Oh-My-Images',
            title: 'Oh-My-Images',
            subtitle: '云原生高性能图床与相册',
            logo: '/non-existent-broken-logo.png',
          },
          appearance: {
            admin_style: 'comfortable',
            default_color_mode: 'dark',
            footer_text: '',
          },
          auth: {
            allow_guest_upload: false,
            allow_register: true,
            allow_public_explore: true,
            captcha_enabled: true,
          },
          oauth_providers: [
            {
              id: 'oauth-gh',
              name: 'GitHub',
              provider: 'github',
              icon_url: '/non-existent-oauth-icon.png',
            },
          ],
          user: null,
        }),
      });
    });

    await page.route('**/api/v2/notices', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/pages', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/captcha', (r) =>
      r.fulfill({
        json: envelope({
          captcha_key: 'cap-1',
          image_base64:
            'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
        }),
      }),
    );
    await page.route('**/api/v2/login', (r) =>
      r.fulfill({
        status: 401,
        json: { status: 'error', code: 'INVALID_CREDENTIALS', message: '账号或密码错误，请重试' },
      }),
    );

    // 1. /upload guest-disabled login prompt card (previously overlapped Lock SVG over "需要登录后上传")
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/upload');
    await expect(page.getByRole('heading', { name: '需要登录后上传' })).toBeVisible();
    expect(await findIconTextOverlaps(page)).toEqual([]);

    // 2. /login desktop (default + error alert banner + OAuth button + broken logo fallback)
    await page.goto('/login');
    await expect(page.getByRole('heading', { name: '登录账号' })).toBeVisible();
    await expect(page.getByRole('button', { name: '登录' })).toBeVisible();
    await expect(page.locator('header svg[data-brand-logo="true"]')).toBeVisible();
    expect(await findIconTextOverlaps(page)).toEqual([]);

    // Trigger ErrBanner on /login to confirm AlertBox flexbox alignment
    await page.locator('#login-account').fill('demo@example.com');
    await page.locator('#login-password').fill('WrongPass123!');
    await page.locator('#captcha-code').fill('1234');
    await page.getByRole('button', { name: '登录' }).click();
    await expect(page.getByRole('alert')).toContainText('账号或密码错误');
    expect(await findIconTextOverlaps(page)).toEqual([]);

    // 3. /login mobile 390px viewport
    await page.setViewportSize({ width: 390, height: 844 });
    expect(await findIconTextOverlaps(page)).toEqual([]);

    // 4. /register and /reset-password
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/register');
    await expect(page.getByRole('heading', { name: '创建账号' })).toBeVisible();
    expect(await findIconTextOverlaps(page)).toEqual([]);

    await page.goto('/reset-password');
    await expect(page.getByRole('heading', { name: '找回密码' })).toBeVisible();
    expect(await findIconTextOverlaps(page)).toEqual([]);
  });
});

test.describe('Admin Console Settings (All 6 Tabs) & Configuration Submenus Audit', () => {
  test('all 6 /admin/settings tabs save, persist across reload, and take live effect + hotlink CRUD works', async ({
    page,
  }) => {
    const driverSchemas = JSON.parse(
      fs.readFileSync(path.join(CONTRACTS_DIR, 'driver_schemas.json'), 'utf8'),
    );

    const state = {
      settings: {
        general: {
          site_name: 'Oh-My-Images',
          title: 'Oh-My-Images',
          subtitle: '初始副标题',
          site_url: 'https://img.initial.test',
          url: 'https://img.initial.test',
          logo: '',
          description: '初始站点描述',
          icp: '',
          allow_guest_upload: false,
        } as Record<string, unknown>,
        appearance: {
          admin_style: 'comfortable',
          default_color_mode: 'dark',
          footer_text: '',
        } as Record<string, unknown>,
        auth: {
          allow_register: true,
          allow_guest_upload: false,
          require_email_verify: false,
          require_sms_verify: false,
          captcha_enabled: true,
          session_ttl_hours: 168,
          banned_email_domains: [] as string[],
        } as Record<string, unknown>,
        control: {
          default_group_id: '',
          max_image_pixels: 100000000,
          default_capacity_bytes: 1073741824,
          max_upload_size_bytes: 20971520,
          signed_url_ttl_seconds: 3600,
        } as Record<string, unknown>,
        storage: {
          default_storage_id: '',
          dedup_enabled: true,
        } as Record<string, unknown>,
        security: {
          hotlink_mode: 'off',
          rate_limit_per_min: 120,
          allow_empty_referer: true,
        } as Record<string, unknown>,
      },
      hotlink: {
        mode: 'off' as 'off' | 'whitelist' | 'blacklist',
        allow_empty_referer: true,
        whitelist: [] as Array<{
          id: string;
          domain: string;
          note: string;
          enabled: boolean;
          created_at: string;
          updated_at: string;
        }>,
        blacklist: [] as Array<{
          id: string;
          domain: string;
          note: string;
          enabled: boolean;
          created_at: string;
          updated_at: string;
        }>,
      },
      loggedIn: true,
    };

    const savedPayloads: Array<{ group: string; values: Record<string, unknown> }> = [];
    const hotlinkConfigPayloads: Array<Record<string, unknown>> = [];

    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    });

    await page.route('**/api/v2/configs', async (route) => {
      await route.fulfill({
        json: envelope({
          installed: true,
          site: {
            name: state.settings.general.title,
            title: state.settings.general.title,
            subtitle: state.settings.general.subtitle,
            description: state.settings.general.description,
            url: state.settings.general.url,
            logo: state.settings.general.logo,
            icp: state.settings.general.icp,
          },
          appearance: {
            admin_style: state.settings.appearance.admin_style,
            default_color_mode: state.settings.appearance.default_color_mode,
            footer_text: state.settings.appearance.footer_text,
          },
          auth: {
            allow_register: state.settings.auth.allow_register,
            allow_guest_upload: state.settings.auth.allow_guest_upload,
            allow_public_explore: true,
            require_email_verify: state.settings.auth.require_email_verify,
            require_sms_verify: state.settings.auth.require_sms_verify,
            captcha_enabled: state.settings.auth.captcha_enabled,
          },
          oauth_providers: [],
          user: state.loggedIn
            ? {
                id: 'admin-1',
                username: 'admin',
                email: 'admin@example.com',
                role: 'admin',
                used_capacity: 1024,
                total_capacity: 1073741824,
              }
            : null,
        }),
      });
    });

    await page.route('**/api/v2/admin/settings', async (route) => {
      const req = route.request();
      if (req.method() === 'PUT') {
        const body = req.postDataJSON() as {
          group: keyof typeof state.settings;
          values: Record<string, unknown>;
        };
        savedPayloads.push({ group: body.group, values: body.values });
        state.settings[body.group] = { ...state.settings[body.group], ...body.values };
        if (body.group === 'general' && typeof body.values.allow_guest_upload === 'boolean') {
          state.settings.auth.allow_guest_upload = body.values.allow_guest_upload;
        }
        await route.fulfill({
          json: envelope({ group: body.group, updated: Object.keys(body.values) }),
        });
        return;
      }
      await route.fulfill({ json: envelope(state.settings) });
    });

    await page.route('**/api/v2/admin/security/hotlink', (r) =>
      r.fulfill({ json: envelope(state.hotlink) }),
    );
    await page.route('**/api/v2/admin/security/hotlink/config', async (route) => {
      const body = route.request().postDataJSON() as {
        mode: 'off' | 'whitelist' | 'blacklist';
        allow_empty_referer: boolean;
      };
      hotlinkConfigPayloads.push(body);
      state.hotlink.mode = body.mode;
      state.hotlink.allow_empty_referer = body.allow_empty_referer;
      await route.fulfill({ json: envelope(state.hotlink) });
    });
    await page.route('**/api/v2/admin/security/hotlink/rules', async (route) => {
      if (route.request().method() === 'POST') {
        const body = route.request().postDataJSON() as {
          list_type: 'whitelist' | 'blacklist';
          domain: string;
          note: string;
          enabled: boolean;
        };
        const now = new Date().toISOString();
        const item = {
          id: `rule-${Date.now()}`,
          domain: body.domain,
          note: body.note,
          enabled: body.enabled,
          created_at: now,
          updated_at: now,
        };
        state.hotlink[body.list_type].push(item);
        await route.fulfill({ status: 201, json: envelope(item) });
        return;
      }
      await route.fulfill({ json: envelope([]) });
    });
    await page.route('**/api/v2/admin/security/hotlink/rules/*', async (route) => {
      const id = route.request().url().split('/').pop() ?? '';
      if (route.request().method() === 'PATCH') {
        const body = route.request().postDataJSON() as Record<string, unknown>;
        for (const list of [state.hotlink.whitelist, state.hotlink.blacklist]) {
          const hit = list.find((r) => r.id === id);
          if (hit) Object.assign(hit, body);
        }
        await route.fulfill({ json: envelope({ id, ...body }) });
        return;
      }
      if (route.request().method() === 'DELETE') {
        state.hotlink.whitelist = state.hotlink.whitelist.filter((r) => r.id !== id);
        state.hotlink.blacklist = state.hotlink.blacklist.filter((r) => r.id !== id);
        await route.fulfill({ json: envelope({ deleted: true }) });
        return;
      }
      await route.fulfill({ json: envelope({}) });
    });

    await page.route('**/api/v2/admin/groups**', (r) =>
      r.fulfill({
        json: envelope(
          [
            {
              id: 'grp-default',
              name: '默认会员组',
              is_default: true,
              is_guest: false,
              options: {},
            },
            { id: 'grp-pro', name: 'Pro 专业组', is_default: false, is_guest: false, options: {} },
          ],
          { page: 1, per_page: 100, total: 2 },
        ),
      }),
    );
    await page.route('**/api/v2/admin/storages**', (r) =>
      r.fulfill({
        json: envelope(
          [
            { id: 'st-local', name: '本地主库', provider: 'local', is_enabled: true },
            { id: 'st-s3', name: '云端对象储存', provider: 's3', is_enabled: true },
          ],
          { page: 1, per_page: 100, total: 2 },
        ),
      }),
    );
    await page.route('**/api/v2/admin/notifications**', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/admin/exports**', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/admin/schemas/drivers', (r) =>
      r.fulfill({ json: envelope(driverSchemas) }),
    );
    await page.route('**/api/v2/admin/schemas/storages', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/notices', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/pages', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/explore/**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 8, total: 0 }) }),
    );
    await page.route('**/api/v2/stat', (r) =>
      r.fulfill({
        json: envelope({
          total_photos: 5,
          total_users: 2,
          total_storage_bytes: 1024,
          today_uploads: 1,
        }),
      }),
    );
    await page.route('**/api/v2/storages', (r) =>
      r.fulfill({
        json: envelope([{ id: 'st-local', name: '本地主库', provider: 'local', is_default: true }]),
      }),
    );

    const saveBtn = () => page.getByRole('button', { name: '保存当前分组' });

    // --- Tab 1: 常规设置 (general) ---
    await page.goto('/admin/settings/general');
    await expect(page.locator('#set-site-title')).toHaveValue('Oh-My-Images');
    await page.locator('#set-site-title').fill('Aurora Gallery');
    await page.locator('#set-site-subtitle').fill('极速图床与数字资产引擎');
    await page.locator('#set-site-url').fill('https://cdn.aurora.test');
    await page.locator('#set-site-logo').fill('/logo.png');
    await page.locator('#set-site-desc').fill('面向团队与创作者的高性能云图床');
    await page.locator('#set-site-icp').fill('京ICP备20260001号');
    await page.getByRole('switch').first().click();
    await saveBtn().click();

    await expect
      .poll(() => savedPayloads.find((p) => p.group === 'general')?.values)
      .toMatchObject({
        site_name: 'Aurora Gallery',
        title: 'Aurora Gallery',
        subtitle: '极速图床与数字资产引擎',
        site_url: 'https://cdn.aurora.test',
        url: 'https://cdn.aurora.test',
        logo: '/logo.png',
        description: '面向团队与创作者的高性能云图床',
        icp: '京ICP备20260001号',
        allow_guest_upload: true,
      });

    // Reload and verify persistence + live sidebar site name update
    await page.reload();
    await expect(page.locator('#set-site-title')).toHaveValue('Aurora Gallery');
    await expect(page.locator('#set-site-desc')).toHaveValue('面向团队与创作者的高性能云图床');
    await expect(page.locator('aside')).toContainText('Aurora Gallery');

    // --- Tab 2: 界面与风格 (appearance) ---
    await page.getByRole('tab', { name: '界面与风格' }).click();
    await expect(page).toHaveURL(/\/admin\/settings\/appearance/);
    const appearanceCombos = page
      .locator('[role="tabpanel"][data-state="active"]')
      .getByRole('combobox');
    await appearanceCombos.nth(0).selectOption({ label: '紧凑高密' });
    await appearanceCombos.nth(1).selectOption({ label: '浅色模式' });
    await page.locator('#set-footer-text').fill('Powered by OMI Lakehouse');
    await saveBtn().click();

    await expect
      .poll(() => savedPayloads.find((p) => p.group === 'appearance')?.values)
      .toMatchObject({
        admin_style: 'compact',
        default_color_mode: 'light',
        footer_text: 'Powered by OMI Lakehouse',
      });
    // Live admin_style compact attribute activates immediately
    await expect(page.locator('[data-admin-style="compact"]')).toBeVisible();

    // Expanding multi-column footer designer must never inflate document scrollHeight beyond viewport (zero blank overscroll)
    await page.getByRole('button', { name: '一键填入多栏示例模板' }).click();
    await expect(page.getByText('底部友情链接')).toHaveCount(0);
    const adminScroll = await page.evaluate(() => {
      const main = document.querySelector('[data-admin-style] main');
      if (main) main.scrollTop = main.scrollHeight;
      window.scrollTo(0, 9999);
      return {
        docScrollHeight: document.documentElement.scrollHeight,
        innerHeight: window.innerHeight,
        windowScrollY: window.scrollY,
        mainScrollHeight: main?.scrollHeight ?? 0,
      };
    });
    expect(adminScroll.mainScrollHeight).toBeGreaterThan(adminScroll.innerHeight);
    expect(adminScroll.docScrollHeight).toBeLessThanOrEqual(adminScroll.innerHeight);
    expect(adminScroll.windowScrollY).toBe(0);

    // --- Tab 3: 注册与认证 (auth) ---
    await page.getByRole('tab', { name: '注册与认证' }).click();
    await expect(page).toHaveURL(/\/admin\/settings\/auth/);
    const authSwitches = page.locator('[role="tabpanel"][data-state="active"] [role="switch"]');
    // Toggle allow_register -> false, require_email_verify -> true, require_sms_verify -> true, captcha_enabled -> false
    await authSwitches.nth(0).click();
    await authSwitches.nth(1).click();
    await authSwitches.nth(2).click();
    await authSwitches.nth(3).click();
    await page.locator('#set-session-ttl').fill('72');
    const domainInput = page.locator(
      '[role="tabpanel"][data-state="active"] input[placeholder*="tempmail"]',
    );
    await domainInput.fill('spam.example.com');
    await domainInput.press('Enter');
    await saveBtn().click();

    await expect
      .poll(() => savedPayloads.find((p) => p.group === 'auth')?.values)
      .toMatchObject({
        allow_register: false,
        require_email_verify: true,
        require_sms_verify: true,
        captcha_enabled: false,
        session_ttl_hours: 72,
        banned_email_domains: ['spam.example.com'],
      });

    // --- Tab 4: 控制中心 (control) ---
    await page.getByRole('tab', { name: '控制中心' }).click();
    await expect(page).toHaveURL(/\/admin\/settings\/control/);
    const controlPanel = page.locator('[role="tabpanel"][data-state="active"]');
    await expect(page.locator('#set-max-pixels')).toHaveCount(0);
    await expect(controlPanel.getByText(/B\)/)).toHaveCount(0);
    await expect(controlPanel.getByText('私有签名直链默认有效期')).toHaveCount(0);
    await controlPanel.getByRole('combobox').first().selectOption({ label: 'Pro 专业组' });
    const numInputs = controlPanel.locator('input[type="number"]');
    await expect(numInputs).toHaveCount(2);
    // numInputs: 0=default_capacity_bytes amount (GB), 1=max_upload_size_bytes amount (MB)
    await numInputs.nth(0).fill('2');
    await numInputs.nth(1).fill('50');
    await saveBtn().click();

    await expect
      .poll(() => savedPayloads.find((p) => p.group === 'control')?.values)
      .toMatchObject({
        default_group_id: 'grp-pro',
        default_capacity_bytes: 2 * 1024 * 1024 * 1024,
        max_upload_size_bytes: 50 * 1024 * 1024,
      });

    // --- Tab 5: 储存默认 (storage) ---
    await page.getByRole('tab', { name: '储存默认' }).click();
    await expect(page).toHaveURL(/\/admin\/settings\/storage/);
    const storagePanel = page.locator('[role="tabpanel"][data-state="active"]');
    await storagePanel.getByRole('combobox').first().selectOption({ label: '云端对象储存 (s3)' });
    await storagePanel.locator('[role="switch"]').first().click();
    await saveBtn().click();

    await expect
      .poll(() => savedPayloads.find((p) => p.group === 'storage')?.values)
      .toMatchObject({
        default_storage_id: 'st-s3',
        dedup_enabled: false,
      });

    // --- Tab 6: 安全与防盗链 (security) + Hotlink Rules CRUD ---
    await page.getByRole('tab', { name: '安全与防盗链' }).click();
    await expect(page).toHaveURL(/\/admin\/settings\/security/);
    const securityPanel = page.locator('[role="tabpanel"][data-state="active"]');
    await securityPanel.getByRole('combobox').first().selectOption({ label: '仅允许白名单域名' });
    await page.locator('#set-rate-limit').fill('180');
    await securityPanel.locator('[role="switch"]').first().click();
    await saveBtn().click();

    await expect
      .poll(() => savedPayloads.find((p) => p.group === 'security')?.values)
      .toMatchObject({
        hotlink_mode: 'whitelist',
        rate_limit_per_min: 180,
        allow_empty_referer: false,
      });
    await expect
      .poll(() => hotlinkConfigPayloads[0])
      .toMatchObject({
        mode: 'whitelist',
        allow_empty_referer: false,
      });

    // Add a whitelist domain rule
    await securityPanel.getByRole('button', { name: '添加域名规则' }).first().click();
    await page.locator('#hotlink-rule-domain').fill('cdn.example.com');
    await page.locator('#hotlink-rule-note').fill('Primary CDN');
    await page.getByRole('dialog').getByRole('button', { name: '保存' }).click();
    await expect(securityPanel).toContainText('cdn.example.com');
    await expect(securityPanel).toContainText('Primary CDN');

    // Toggle rule enabled switch & verify state update
    await securityPanel.getByRole('switch', { name: '启用该规则' }).click();
    await expect.poll(() => state.hotlink.whitelist[0]?.enabled).toBe(false);

    // Delete rule
    page.once('dialog', (d) => d.accept());
    await securityPanel.getByRole('button', { name: '删除' }).click();
    await expect.poll(() => state.hotlink.whitelist.length).toBe(0);

    // Verify live portal effects of general + appearance + auth changes
    state.loggedIn = false;
    await page.evaluate(() => window.localStorage.removeItem('omi_theme_mode'));
    await page.goto('/');
    await expect(page.locator('header')).toContainText('Aurora Gallery');
    await expect(page.locator('footer')).toContainText('京ICP备20260001号');
    await expect(page.locator('footer')).toContainText('Powered by OMI Lakehouse');
    await expect(page.locator('html')).not.toHaveClass(/\bdark\b/);
    expect(await findIconTextOverlaps(page)).toEqual([]);

    // Registration closed notice reflected on /register
    await page.goto('/register');
    await expect(page.getByText('站点管理员已关闭新用户注册')).toBeVisible();

    // Captcha hidden on /login when captcha_enabled = false
    await page.goto('/login');
    await expect(page.locator('#captcha-code')).toHaveCount(0);
    expect(await findIconTextOverlaps(page)).toEqual([]);
  });

  test('all other admin configuration pages load cleanly with zero console or page errors', async ({
    page,
  }) => {
    const driverSchemas = JSON.parse(
      fs.readFileSync(path.join(CONTRACTS_DIR, 'driver_schemas.json'), 'utf8'),
    );
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(err.message));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(msg.text());
    });

    await page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    });

    await page.route('**/api/v2/configs', (r) =>
      r.fulfill({
        json: envelope({
          installed: true,
          site: { name: 'Oh-My-Images', title: 'Oh-My-Images' },
          appearance: { admin_style: 'comfortable', default_color_mode: 'dark', footer_text: '' },
          auth: { allow_register: true, allow_guest_upload: false, captcha_enabled: false },
          user: { id: 'admin-1', username: 'admin', role: 'admin' },
        }),
      }),
    );
    await page.route('**/api/v2/admin/schemas/drivers', (r) =>
      r.fulfill({ json: envelope(driverSchemas) }),
    );
    await page.route('**/api/v2/admin/schemas/storages', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v2/admin/tiering/watermarks', (r) =>
      r.fulfill({
        json: envelope({
          pg_duckdb_available: false,
          ducklake_enabled: false,
          lakehouse_path: '/var/lib/lakehouse',
          watermarks: [],
        }),
      }),
    );
    await page.route('**/api/v2/admin/queues/stats', (r) =>
      r.fulfill({
        json: envelope({
          queues: [{ queue: 'default', pending: 0, running: 0, completed: 2, failed: 0, dead: 0 }],
          dead_jobs: [],
        }),
      }),
    );
    await page.route('**/api/v2/admin/**', (r) =>
      r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
    );

    const routes: Array<[string, string]> = [
      ['/admin/groups', '角色管理'],
      ['/admin/storages', '储存策略'],
      ['/admin/drivers/handle', '图片处理'],
      ['/admin/drivers/process', '动态处理'],
      ['/admin/drivers/scan', '内容审核'],
      ['/admin/drivers/ai', '视觉润色'],
      ['/admin/drivers/payment', '支付网关'],
      ['/admin/drivers/mail', '邮件服务'],
      ['/admin/drivers/sms', '短信服务'],
      ['/admin/drivers/oauth', '通用登录'],
      ['/admin/plans', '套餐管理'],
      ['/admin/coupons', '优惠管理'],
      ['/admin/notices', '公告管理'],
      ['/admin/pages', '页面管理'],
      ['/admin/themes', '主题管理'],
      ['/admin/tiering', '冷热分层'],
      ['/admin/queues', '队列监控'],
    ];

    for (const [routePath, heading] of routes) {
      await page.goto(routePath);
      await expect(page.getByRole('heading', { name: heading }).first()).toBeVisible();
    }
    expect(errors).toEqual([]);
  });
});
