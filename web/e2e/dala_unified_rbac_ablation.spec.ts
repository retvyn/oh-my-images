import { expect, type Page, test } from '@playwright/test';

const envelope = <T>(data: T, meta?: Record<string, unknown>) => ({
  status: 'success',
  message: 'ok',
  data,
  ...(meta ? { meta } : {}),
});

const emptyPage = () => envelope([], { page: 1, per_page: 20, total: 0 });

async function mockCommonEndpoints(
  page: Page,
  opts: {
    user: Record<string, unknown> | null;
    lang?: 'zh-CN' | 'en-US';
  },
) {
  await page.addInitScript((lang) => {
    window.localStorage.setItem('omi_lang', lang);
  }, opts.lang ?? 'zh-CN');

  await page.route('**/api/v1/configs', (r) =>
    r.fulfill({
      json: envelope({
        installed: true,
        site: {
          name: 'Oh-My-Images',
          title: 'Oh-My-Images',
          subtitle: '极速、稳定、安全的云端图片托管与直链分发服务',
        },
        auth: {
          allow_register: true,
          allow_guest_upload: true,
          allow_public_explore: true,
          captcha_enabled: false,
          mail_enabled: true,
          sms_enabled: true,
        },
        appearance: {
          default_color_mode: 'dark',
          admin_style: 'comfortable',
          modular_config: {
            active_scheme_index: 1,
            color_schemes: [
              { name: 'Light', background: '#fafafa', text: '#171717', accent: '#8052ff' },
              { name: 'Dala Void Dark', background: '#000000', text: '#ffffff', accent: '#8052ff' },
            ],
            derived_schemes: [],
            typography: {
              heading_font: 'system',
              body_font: 'system',
              radius: 'standard',
              button_style: 'solid',
              shadow: 'none',
              border_scope: 'overlays',
              density: 'comfortable',
            },
            auth_page: {
              layout: 'split',
              background_images: [],
              background_video: '',
              effect_layer: true,
            },
          },
          published_home_blocks: [],
          published_pricing_blocks: [],
        },
        oauth_providers: [],
        user: opts.user,
      }),
    }),
  );

  await page.route('**/api/v1/notices', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/pages', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/captcha', (r) =>
    r.fulfill({ json: envelope({ captcha_key: 'k1', image_base64: '' }) }),
  );
  await page.route('**/api/v1/plans', (r) =>
    r.fulfill({ json: envelope({ plans: [], payment_channels: [] }) }),
  );
  await page.route('**/api/v1/storages**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/user/photos**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/admin/dashboard/overview**', (r) =>
    r.fulfill({
      json: envelope({
        total_users: 1,
        total_photos: 0,
        total_storage_bytes: 0,
        daily_series: [],
        top_referers: [],
        storage_breakdown: [],
      }),
    }),
  );
  await page.route('**/api/v1/admin/storages**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/user/notifications**', (r) =>
    r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0, unread_count: 0 }) }),
  );
  await page.route('**/api/v1/admin/notifications**', (r) =>
    r.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0, unread_count: 0 }) }),
  );
  await page.route('**/api/v1/admin/exports**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/photos**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/albums**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/shares**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/tokens**', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/user/profile**', (r) =>
    r.fulfill({
      json: envelope({
        ...(opts.user ?? {}),
        email: 'admin@example.com',
        bio: '',
        oauth_bindings: [],
      }),
    }),
  );
  await page.route('**/api/v1/admin/users**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/admin/photos**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/admin/groups**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/admin/appearance', (r) =>
    r.fulfill({
      json: envelope({
        active_scheme_index: 1,
        color_schemes: [
          { name: 'Light', background: '#fafafa', text: '#171717', accent: '#8052ff' },
          { name: 'Dala Void Dark', background: '#000000', text: '#ffffff', accent: '#8052ff' },
        ],
        derived_schemes: [],
        typography: {
          heading_font: 'system',
          body_font: 'system',
          radius: 'standard',
          button_style: 'solid',
          shadow: 'none',
          border_scope: 'overlays',
          density: 'comfortable',
        },
        auth_page: {
          layout: 'split',
          background_images: [],
          background_video: '',
          effect_layer: true,
        },
      }),
    }),
  );
  await page.route('**/api/v1/admin/layouts**', (r) =>
    r.fulfill({ json: envelope({ layouts: [], blocks: [], revisions: [] }) }),
  );
  await page.route('**/api/v1/admin/site-assets**', (r) => r.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/admin/pages**', (r) => r.fulfill({ json: emptyPage() }));
  await page.route('**/api/v1/admin/settings**', (r) =>
    r.fulfill({ json: envelope({ items: [], raw: {} }) }),
  );
  await page.route('**/api/v1/admin/roles**', (r) =>
    r.fulfill({
      json: envelope({
        roles: [
          {
            id: 'r-super',
            slug: 'super_admin',
            name: 'Super Admin',
            description: 'Full access',
            permissions: ['*'],
            is_system: true,
            assigned_user_count: 1,
          },
          {
            id: 'r-mod',
            slug: 'content_mod',
            name: 'Content Moderator',
            description: 'Moderates photos & reports',
            permissions: ['photos:read', 'photos:write', 'reports:manage'],
            is_system: false,
            assigned_user_count: 2,
          },
        ],
        catalog: ['dashboard:read', 'photos:read', 'photos:write', 'reports:manage'],
      }),
    }),
  );
}

test.describe('DESIGN-3.md Dala Void, Auth Geometry Unity, Unified Workspace, Ablation & RBAC', () => {
  for (const vp of [
    { name: 'desktop', width: 1440, height: 900 },
    { name: 'tablet', width: 834, height: 1194 },
    { name: 'mobile', width: 390, height: 844 },
  ]) {
    test(`enforces unified 24px container + 9999px pill geometry across /login, /register, /reset-password (${vp.name})`, async ({
      page,
    }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockCommonEndpoints(page, { user: null });

      await page.goto('/login');
      const stage = page.locator('[data-auth-stage="dala"]');
      await expect(stage).toBeVisible();
      await expect(page.locator('header svg[data-brand-logo="true"]')).toBeVisible();

      // Tag persistent canvas instance so we can prove it never remounts on /login -> /register
      await page.evaluate(() => {
        const c = document.querySelector('[data-auth-stage="dala"] canvas');
        if (c) (c as HTMLElement).dataset.stageToken = 'persistent-constellation';
      });

      const verifyGeometry = async (routeLabel: string) => {
        const metrics = await page.evaluate(() => {
          const st = document.querySelector('[data-auth-stage="dala"]') as HTMLElement;
          const card = document.querySelector('[data-auth-container="true"]') as HTMLElement;
          const submit = document.querySelector('form button[type="submit"]') as HTMLElement;
          const inputs = Array.from(document.querySelectorAll('form input')).filter(
            (el) => (el as HTMLElement).offsetParent !== null,
          ) as HTMLElement[];
          return {
            stageBg: getComputedStyle(st).backgroundColor,
            cardRadius: Number.parseFloat(getComputedStyle(card).borderRadius),
            submitRadius: Number.parseFloat(getComputedStyle(submit).borderRadius),
            submitBg: getComputedStyle(submit).backgroundColor,
            inputRadii: inputs.map((el) => Number.parseFloat(getComputedStyle(el).borderRadius)),
            overflowX: document.documentElement.scrollWidth - window.innerWidth,
          };
        });
        expect(metrics.stageBg, routeLabel).toBe('rgb(0, 0, 0)');
        expect(metrics.cardRadius, routeLabel).toBe(24);
        expect(metrics.submitRadius, routeLabel).toBeGreaterThanOrEqual(999);
        expect(metrics.submitBg, routeLabel).toBe('rgb(128, 82, 255)');
        expect(metrics.inputRadii.length, routeLabel).toBeGreaterThanOrEqual(2);
        for (const r of metrics.inputRadii) {
          expect(r, `${routeLabel} input radius`).toBeGreaterThanOrEqual(999);
        }
        expect(metrics.overflowX, `${routeLabel} no horizontal overflow`).toBeLessThanOrEqual(1);
      };

      await verifyGeometry(`${vp.name}:/login`);

      // Switch to /register via unified pill switcher without remounting ConstellationCanvas
      await page
        .getByRole('navigation', { name: '切换登录或注册' })
        .getByRole('link', { name: '注册' })
        .click();
      await expect(page).toHaveURL(/\/register$/);
      await verifyGeometry(`${vp.name}:/register`);
      const persisted = await page.evaluate(
        () =>
          (document.querySelector('[data-auth-stage="dala"] canvas') as HTMLElement | null)?.dataset
            .stageToken,
      );
      expect(persisted).toBe('persistent-constellation');

      // Visit /reset-password and assert identical 24px + 9999px geometry
      await page.goto('/reset-password');
      await expect(page.locator('#reset-target')).toBeVisible();
      await verifyGeometry(`${vp.name}:/reset-password`);
    });
  }

  test('strictly separates Frontend Portal (/upload, /photos, /albums) from Admin Backend (/admin/*)', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockCommonEndpoints(page, {
      user: {
        id: 'u-admin',
        username: 'superadmin',
        nickname: 'Super Admin',
        role: 'admin',
        admin_permissions: ['*'],
      },
    });

    // 1. Logged-in admin on Frontend clicks 前往上传 -> stays strictly in Frontend PortalLayout (never jumps to Admin backend!)
    await page.goto('/');
    await expect(page.locator('[data-portal-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-home-stage="dala"]')).toBeVisible();
    await page.getByRole('link', { name: '前往上传' }).first().click();
    await expect(page).toHaveURL(/\/upload$/);
    await expect(page.locator('[data-portal-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-admin-shell]')).toHaveCount(0);

    // 2. Navigating to 我的图片 and 我的相册 stays strictly in Frontend PortalLayout
    await page.locator('header').getByRole('link', { name: '我的图片', exact: true }).click();
    await expect(page).toHaveURL(/\/photos$/);
    await expect(page.locator('[data-portal-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-admin-shell]')).toHaveCount(0);

    await page.locator('header').getByRole('link', { name: '我的相册', exact: true }).click();
    await expect(page).toHaveURL(/\/albums$/);
    await expect(page.locator('[data-portal-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-admin-shell]')).toHaveCount(0);

    // 3. Frontend CommandPalette (Ctrl+K) stays scoped to Frontend with zero raw admin.nav.* keys
    await page.keyboard.press('Control+k');
    const portalCmd = page.getByRole('dialog');
    await expect(portalCmd).toBeVisible();
    await expect(portalCmd.getByRole('button', { name: /管理后台/ })).toBeVisible();
    await expect(portalCmd.getByText(/admin\.nav\./)).toHaveCount(0);
    await expect(portalCmd.getByRole('button', { name: /违规管理/ })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(portalCmd).toHaveCount(0);

    // 4. Entering Admin Backend explicitly via account menu -> 管理后台 opens dedicated Admin shell with zero personal library links
    await page
      .locator('header')
      .getByRole('button', { name: /Super Admin|superadmin/ })
      .click();
    await page.getByRole('menuitem', { name: '管理后台' }).click();
    await expect(page).toHaveURL(/\/admin/);
    await expect(page.locator('[data-admin-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-portal-shell]')).toHaveCount(0);
    await expect(page.locator('[data-workspace-rail="admin-sub"]')).toBeVisible();
    await expect(page.locator('aside').getByRole('link', { name: '上传图片' })).toHaveCount(0);
    await expect(page.locator('aside').getByRole('link', { name: '我的图片' })).toHaveCount(0);

    // Admin CommandPalette (Ctrl+K) focuses on localized Admin routes + 返回前台
    await page.keyboard.press('Control+k');
    const adminCmd = page.getByRole('dialog');
    await expect(adminCmd).toBeVisible();
    await expect(adminCmd.getByText(/admin\.nav\./)).toHaveCount(0);
    await expect(adminCmd.getByRole('button', { name: /返回前台/ })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(adminCmd).toHaveCount(0);

    // 5. Explicit 返回前台 link inside Admin sidebar returns cleanly to Frontend Portal
    await page.locator('aside').getByRole('link', { name: '返回前台' }).click();
    await expect(page).toHaveURL(/\/$/);
    await expect(page.locator('[data-portal-shell="true"]')).toBeVisible();
    await expect(page.locator('[data-admin-shell]')).toHaveCount(0);
  });

  test('executes all smooth ablation redirects cleanly', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockCommonEndpoints(page, {
      user: {
        id: 'u-admin',
        username: 'superadmin',
        nickname: 'Super Admin',
        role: 'admin',
        admin_permissions: ['*'],
      },
    });

    const cases: Array<[string, RegExp]> = [
      ['/admin/themes', /\/admin\/appearance\?tab=appearance$/],
      ['/admin/pages', /\/admin\/appearance\?tab=blocks$/],
      ['/admin/settings/appearance', /\/admin\/appearance\?tab=appearance$/],
      ['/admin/site-assets', /\/admin\/appearance\?tab=assets$/],
      ['/profile', /\/settings\/profile$/],
      ['/tokens', /\/settings\/tokens$/],
    ];
    for (const [from, expected] of cases) {
      await page.goto(from);
      await expect(page, `redirect ${from}`).toHaveURL(expected, { timeout: 10_000 });
    }
  });

  test('renders 6-domain semantic RBAC matrix for super_admin and hides unauthorized admin menus for scoped sub-admin', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    // 1. Super Admin views 6-domain matrix on /admin/roles
    await mockCommonEndpoints(page, {
      user: {
        id: 'u-admin',
        username: 'superadmin',
        nickname: 'Super Admin',
        role: 'admin',
        admin_permissions: ['*'],
      },
    });
    await page.goto('/admin/roles');
    await expect(page.getByText('已绑定 2 名管理员')).toBeVisible();
    await page.getByRole('button', { name: '新建管理角色' }).click();
    const dlg = page.getByRole('dialog');
    await expect(dlg.getByText('概览与审计')).toBeVisible();
    await expect(dlg.getByText('内容与审核')).toBeVisible();
    await expect(dlg.getByText('用户与角色组')).toBeVisible();
    await expect(dlg.getByText('商业与订单')).toBeVisible();
    await expect(dlg.getByText('外观与运营')).toBeVisible();
    await expect(dlg.getByText('存储驱动与系统运维')).toBeVisible();
    await expect(dlg.getByText('浏览全站图片')).toBeVisible();
    await dlg.getByRole('button', { name: '取消' }).click();

    // 2. Scoped sub-admin with ONLY photos:read
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await mockCommonEndpoints(page, {
      user: {
        id: 'u-sub',
        username: 'subadmin',
        nickname: 'Sub Admin',
        role: 'admin',
        admin_permissions: ['photos:read'],
      },
    });

    // Visiting /admin redirects to first permitted route (/admin/photos)
    await page.goto('/admin');
    await expect(page).toHaveURL(/\/admin\/photos$/);

    const subRail = page.locator('[data-workspace-rail="admin-sub"]');
    await expect(subRail.getByRole('link', { name: '图片管理' })).toBeVisible();
    await expect(subRail.getByRole('link', { name: '用户管理' })).toHaveCount(0);
    await expect(subRail.getByRole('link', { name: '管理角色' })).toHaveCount(0);
    await expect(subRail.getByRole('link', { name: '套餐管理' })).toHaveCount(0);
    // Admin Settings switcher is hidden since sub-admin has 0 settings permissions
    await expect(
      page.locator('aside').getByRole('link', { name: '设置', exact: true }),
    ).toHaveCount(0);

    // Direct navigation to forbidden /admin/roles renders Forbidden gate
    await page.goto('/admin/roles');
    await expect(page.getByRole('button', { name: '新建管理角色' })).toHaveCount(0);
    await expect(page.getByText('无权限访问管理后台')).toBeVisible();
  });

  test('renders distinct readable Light Mode and Dark Mode contrast on /login and /register', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.addInitScript(() => {
      window.localStorage.setItem('omi_theme_mode', 'light');
    });
    await mockCommonEndpoints(page, { user: null });

    await page.goto('/login');
    await expect(page.locator('html')).not.toHaveClass(/\bdark\b/);
    await expect(page.locator('[data-auth-stage="dala"]')).not.toHaveClass(/\bdark\b/);

    const readContrast = () =>
      page.evaluate(() => {
        const st = document.querySelector('[data-auth-stage="dala"]') as HTMLElement | null;
        const lbl = document.querySelector('label[for="login-account"]') as HTMLElement | null;
        const lum = (el: HTMLElement | null, prop: 'backgroundColor' | 'color') => {
          if (!el) return -1;
          const m = getComputedStyle(el)[prop].match(/\d+/g)?.map(Number) ?? [0, 0, 0];
          return ((m[0] ?? 0) + (m[1] ?? 0) + (m[2] ?? 0)) / 3;
        };
        return {
          bgLum: lum(st, 'backgroundColor'),
          labelLum: lum(lbl, 'color'),
        };
      });

    // Light Mode: bright daylight stage (>= 235) with dark legible label text (<= 80)
    const light = await readContrast();
    expect(light.bgLum).toBeGreaterThanOrEqual(235);
    expect(light.labelLum).toBeLessThanOrEqual(80);

    // Switch to Dark Mode via header toggle: dark void stage (<= 10) with bright white label text (>= 180)
    await page.getByRole('button', { name: '深色模式', exact: true }).click();
    await expect(page.locator('html')).toHaveClass(/\bdark\b/);
    const dark = await readContrast();
    expect(dark.bgLum).toBeLessThanOrEqual(10);
    expect(dark.labelLum).toBeGreaterThanOrEqual(180);
  });

  test('scopes /admin/settings/security for security:manage-only admin and /admin/appearance for assets:manage-only admin without 403 or back-link trap', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1440, height: 900 });

    // 1. security:manage-only admin opens /admin/settings/security cleanly
    await mockCommonEndpoints(page, {
      user: {
        id: 'u-sec',
        username: 'secadmin',
        nickname: 'Sec Admin',
        role: 'admin',
        admin_permissions: ['security:manage'],
      },
    });
    await page.route('**/api/v1/admin/settings', (r) =>
      r.fulfill({ json: envelope({ security: { hotlink_mode: 'off', rate_limit_per_min: 120 } }) }),
    );
    await page.route('**/api/v1/admin/security/hotlink', (r) =>
      r.fulfill({
        json: envelope({ mode: 'off', allow_empty_referer: true, whitelist: [], blacklist: [] }),
      }),
    );

    await page.goto('/admin/settings/security');
    await expect(page.locator('[data-settings-section="security"]')).toBeVisible();
    await expect(page.getByRole('heading', { level: 1, name: '安全设置' })).toBeVisible();
    await expect(page.getByRole('tab', { name: '安全设置' })).toHaveCount(0);
    await expect(page.getByRole('tab', { name: '常规设置' })).toHaveCount(0);
    await expect(page.getByText('加载失败')).toHaveCount(0);

    // 2. assets:manage-only admin lands on assets tab in /admin/appearance with zero /layouts calls and non-trapping back link to /photos
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await mockCommonEndpoints(page, {
      user: {
        id: 'u-assets',
        username: 'assetsadmin',
        nickname: 'Assets Admin',
        role: 'admin',
        admin_permissions: ['assets:manage'],
      },
    });
    const forbiddenCalls: string[] = [];
    await page.route('**/api/v1/admin/layouts**', async (r) => {
      forbiddenCalls.push(r.request().url());
      await r.fulfill({ status: 403, json: { status: 'error', code: 'ADMIN_PERMISSION_DENIED' } });
    });
    await page.route('**/api/v1/admin/appearance', async (r) => {
      forbiddenCalls.push(r.request().url());
      await r.fulfill({ status: 403, json: { status: 'error', code: 'ADMIN_PERMISSION_DENIED' } });
    });

    await page.goto('/admin/appearance');
    await expect(page.getByRole('button', { name: '素材' })).toBeVisible();
    await expect(page.getByRole('button', { name: '积木' })).toHaveCount(0);
    expect(forbiddenCalls).toEqual([]);
    // Top-left back link routes to / instead of looping back to /admin -> /admin/appearance
    const backHref = await page.locator('header a').first().getAttribute('href');
    expect(backHref).toBe('/');
  });
});
