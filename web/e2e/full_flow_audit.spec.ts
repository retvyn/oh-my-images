import fs from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';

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

async function mockAuthenticatedAdminApp(page: import('@playwright/test').Page) {
  const samplePhoto = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'photo_dto.json'), 'utf8'),
  )[0];
  const driverSchemas = JSON.parse(
    fs.readFileSync(path.join(CONTRACTS_DIR, 'driver_schemas.json'), 'utf8'),
  );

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
          subtitle: '云原生高性能图床与相册 SaaS 系统',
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
    });
  });

  await page.route('**/api/v2/stat', async (route) => {
    await route.fulfill({
      json: envelope({
        total_photos: 42,
        total_users: 3,
        total_storage_bytes: 52428800,
        today_uploads: 5,
      }),
    });
  });
  await page.route('**/api/v2/notices', async (route) => route.fulfill({ json: envelope([]) }));
  await page.route('**/api/v2/pages', async (route) => route.fulfill({ json: envelope([]) }));
  await page.route('**/api/v2/storages', async (route) =>
    route.fulfill({
      json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }]),
    }),
  );
  await page.route('**/api/v2/user/notifications**', async (route) =>
    route.fulfill({ json: envelope([]) }),
  );
  await page.route('**/api/v2/admin/notifications**', async (route) =>
    route.fulfill({ json: envelope([]) }),
  );
  await page.route('**/api/v2/user/albums**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/user/photos**', async (route) =>
    route.fulfill({ json: envelope([samplePhoto], { page: 1, per_page: 24, total: 1 }) }),
  );
  await page.route('**/api/v2/user/shares**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/user/tokens**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/user/profile', async (route) =>
    route.fulfill({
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
  await page.route('**/api/v2/explore/**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 24, total: 0 }) }),
  );
  await page.route('**/api/v2/plans', async (route) =>
    route.fulfill({ json: envelope({ plans: [], payment_channels: [] }) }),
  );
  await page.route('**/api/v2/upload/precheck', async (route) =>
    route.fulfill({ json: envelope({ hit: true, photo: samplePhoto }) }),
  );

  // BI Dashboard returns 7 days ending today
  const dailySeries = Array.from({ length: 7 }, (_, i) => ({
    date: localYmd(i - 6),
    uploads: i + 1,
    requests: (i + 1) * 15,
    bytes_in: (i + 1) * 102400,
    bytes_out: (i + 1) * 512000,
    revenue_cents: i * 1000,
  }));
  await page.route('**/api/v2/admin/dashboard/overview**', async (route) => {
    await route.fulfill({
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
            name: '本地储存',
            provider: 'local',
            photos: 240,
            bytes: 128000000,
          },
        ],
      }),
    });
  });
  await page.route('**/api/v2/admin/users**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/admin/groups**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/admin/storages**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/admin/pages**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/admin/schemas/drivers', async (route) =>
    route.fulfill({ json: envelope(driverSchemas) }),
  );
  await page.route('**/api/v2/admin/schemas/storages', async (route) =>
    route.fulfill({ json: envelope([]) }),
  );
  await page.route('**/api/v2/admin/drivers**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v2/admin/tiering/watermarks', async (route) =>
    route.fulfill({
      json: envelope({
        pg_duckdb_available: false,
        ducklake_enabled: false,
        lakehouse_path: '/var/lib/lakehouse',
        watermarks: [
          {
            table_name: 'photo_access_logs',
            retention_days: 90,
            cold_before: '1970-01-01T00:00:00Z',
            cold_row_count: 0,
            cold_bytes: 0,
            ducklake_enabled: false,
            last_archived_at: null,
          },
        ],
      }),
    }),
  );

  return { samplePhoto };
}

test.describe('Full-Flow Audit: Portal, Upload Tabs, BI Dashboard 7d & Admin Hygiene', () => {
  test('BI Dashboard renders 7 non-overlapping X-axis dates ending today with no redundant descriptions or health block', async ({
    page,
  }) => {
    await mockAuthenticatedAdminApp(page);
    await page.setViewportSize({ width: 1440, height: 900 });

    let healthCalled = false;
    await page.route('**/api/v2/admin/system/health', async (route) => {
      healthCalled = true;
      await route.fulfill({ json: envelope({}) });
    });

    await page.goto('/admin');

    await expect(page.getByRole('heading', { level: 1, name: 'BI 仪表盘' })).toHaveCount(1);
    await expect(page.locator('[data-admin-style] header')).not.toContainText('管理后台');
    await expect(page.locator('[data-admin-style] main h1')).toHaveCount(0);
    await expect(page.getByText('每日出网/入网流量趋势')).toBeVisible();
    await expect(page.getByText('每日上传与请求量')).toBeVisible();
    await expect(page.getByText('热门防盗链 / 来源域名')).toBeVisible();

    // Removed redundant chart descriptions & system health module
    await expect(page.getByText('统计每日图片外链下行与上传入网流量趋势')).toHaveCount(0);
    await expect(page.getByText('对比新增图片上传与公网分发请求趋势')).toHaveCount(0);
    await expect(page.getByText('统计公网图片外链访问量、出网带宽与被拦截次数')).toHaveCount(0);
    await expect(page.getByText('系统运行环境与核心组件健康')).toHaveCount(0);
    await expect(page.getByText('近 30 天')).toHaveCount(0);
    expect(healthCalled).toBe(false);

    // Verify first two charts (Traffic & Uploads) have exactly 7 non-overlapping X-axis dates ending today
    const todayShort = localYmd(0).slice(5, 10);
    for (const idx of [0, 1]) {
      const chart = page.locator('.recharts-wrapper').nth(idx);
      await expect(chart).toBeVisible();
      await expect(chart.getByText(todayShort, { exact: true })).toBeVisible();
      const tickCheck = await chart.evaluate((wrapper) => {
        const ticks = Array.from(wrapper.querySelectorAll('[data-chart-tick="x"]'))
          .map((el) => {
            const rect = el.getBoundingClientRect();
            return { text: (el.textContent || '').trim(), left: rect.left, right: rect.right };
          })
          .filter((t) => /^\d{2}-\d{2}$/.test(t.text));
        let overlaps = 0;
        for (let i = 1; i < ticks.length; i += 1) {
          if ((ticks[i - 1]?.right ?? 0) > (ticks[i]?.left ?? 0)) overlaps += 1;
        }
        return {
          texts: ticks.map((t) => t.text),
          overlaps,
          svgCount: wrapper.querySelectorAll('svg').length,
          hasCanvas: wrapper.querySelector('canvas') !== null,
        };
      });
      expect(tickCheck.svgCount).toBe(0);
      expect(tickCheck.hasCanvas).toBe(true);
      expect(tickCheck.texts).toHaveLength(7);
      expect(tickCheck.texts[6]).toBe(todayShort);
      expect(tickCheck.overlaps).toBe(0);
    }

    // Verify all 4 charts render Canvas + 5 distinct, non-overlapping Y-axis ticks tightly flush with the card title left edge
    for (const idx of [0, 1, 2, 3]) {
      const wrapper = page.locator('.recharts-wrapper').nth(idx);
      await expect(wrapper).toBeVisible();
      const align = await wrapper.evaluate((el) => {
        const card = el.closest('.vercel-card');
        const heading = card?.querySelector('h3');
        const canvas = el.querySelector('canvas');
        const yTexts = Array.from(el.querySelectorAll('[data-chart-tick="y"]'))
          .map((node) => {
            const r = node.getBoundingClientRect();
            return {
              text: (node.textContent || '').trim(),
              left: r.left,
              right: r.right,
              top: r.top,
              bottom: r.bottom,
            };
          })
          .sort((a, b) => a.top - b.top);
        let yOverlaps = 0;
        for (let i = 1; i < yTexts.length; i += 1) {
          if ((yTexts[i - 1]?.bottom ?? 0) > (yTexts[i]?.top ?? 0)) yOverlaps += 1;
        }
        const plotOffset = Number(canvas?.getAttribute('data-chart-plot-left') ?? 0);
        const canvasLeft = canvas?.getBoundingClientRect().left ?? 0;
        const headingLeft = heading?.getBoundingClientRect().left ?? 0;
        const minYLeft = Math.min(...yTexts.map((t) => t.left));
        const maxYRight = Math.max(...yTexts.map((t) => t.right));
        return {
          svgCount: el.querySelectorAll('svg').length,
          hasCanvas: canvas !== null,
          count: yTexts.length,
          uniqueCount: new Set(yTexts.map((t) => t.text)).size,
          yOverlaps,
          leftDelta: minYLeft - headingLeft,
          gapToPlot: canvasLeft + plotOffset - maxYRight,
        };
      });
      expect(align.svgCount).toBe(0);
      expect(align.hasCanvas).toBe(true);
      expect(align.count).toBe(5);
      expect(align.uniqueCount).toBe(5);
      expect(align.yOverlaps).toBe(0);
      expect(align.leftDelta).toBeGreaterThanOrEqual(-2);
      expect(align.leftDelta).toBeLessThanOrEqual(10);
      expect(align.gapToPlot).toBeGreaterThanOrEqual(4);
    }
  });

  test('Admin submenus have renamed labels and zero redundant page header subtitles', async ({
    page,
  }) => {
    await mockAuthenticatedAdminApp(page);
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/admin/users');
    await expect(page.getByRole('heading', { name: '用户管理' }).first()).toBeVisible();
    await expect(
      page.getByText('管理全站注册用户、角色组分配、储存容量及历史登录记录'),
    ).toHaveCount(0);

    // Sidebar menu checks: 内容审核 & 视觉润色
    await expect(page.locator('aside').getByText('内容审核')).toBeVisible();
    await expect(page.locator('aside').getByText('视觉润色')).toBeVisible();
    await expect(page.locator('aside').getByText('内容安全审核')).toHaveCount(0);
    await expect(page.locator('aside').getByText('AI 视觉与润色')).toHaveCount(0);

    await page.goto('/admin/drivers/scan');
    await expect(page.getByRole('heading', { name: '内容审核' }).first()).toBeVisible();

    await page.goto('/admin/drivers/ai');
    await expect(page.getByRole('heading', { name: '视觉润色' }).first()).toBeVisible();

    await page.goto('/admin/tiering');
    await expect(page.getByRole('heading', { name: '冷热分层' }).first()).toBeVisible();
    await expect(page.getByText('图片访问日志')).toBeVisible();
    await expect(page.getByText('尚未归档').first()).toBeVisible();
    await expect(page.getByText('全量热数据')).toHaveCount(0);
  });

  test('Portal upload flow supports link format tabs without redundant status hints', async ({
    page,
  }) => {
    const { samplePhoto } = await mockAuthenticatedAdminApp(page);
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/');
    await expect(page.getByRole('link', { name: '前往上传' }).first()).toBeVisible();
    await page.getByRole('link', { name: '前往上传' }).first().click();
    await expect(page).toHaveURL(/\/upload$/);

    await expect(page.getByText('允许游客上传')).toHaveCount(0);
    await expect(page.getByText('已登录成员')).toHaveCount(0);

    const pngBytes = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
      'base64',
    );
    await page.locator('input[type="file"]').setInputFiles({
      name: 'qa-smoke.png',
      mimeType: 'image/png',
      buffer: pngBytes,
    });
    await page.getByRole('button', { name: /开始上传 \(1\)/ }).click();
    await expect(page.getByText(samplePhoto.url).first()).toBeVisible();

    // Switch link format tab to Markdown & verify snippet updates live
    await page.getByRole('radio', { name: 'MD', exact: true }).first().check({ force: true });
    await expect(page.getByText(`![`).first()).toBeVisible();
  });

  test('ThemesPage Homepage Design Editor pre-populates all 8 capabilities & 2 showcases, keeps PagesPage clean, and saves payload.home', async ({
    page,
  }) => {
    await mockAuthenticatedAdminApp(page);
    await page.setViewportSize({ width: 1440, height: 900 });

    const themes = [
      {
        id: 'th-default',
        name: 'default',
        is_active: true,
        is_builtin: true,
        payload: {
          title: 'Oh-My-Images',
          subtitle: '',
          css_vars: { '--omi-primary': '#0a0b0d' },
          login_methods: ['password', 'oauth'],
        },
      },
    ];
    let savedBody: Record<string, unknown> | null = null;

    await page.route('**/api/v2/admin/themes', async (route) => {
      await route.fulfill({ json: envelope(themes, { allow_import: false }) });
    });
    await page.route('**/api/v2/admin/themes/*', async (route) => {
      if (route.request().method() === 'PUT') {
        savedBody = route.request().postDataJSON() as Record<string, unknown>;
        await route.fulfill({ json: envelope({ ...themes[0], ...savedBody }) });
        return;
      }
      await route.fulfill({ json: envelope(themes[0]) });
    });

    // 1. /admin/pages must NOT show redundant homepage/footer shortcut buttons
    await page.goto('/admin/pages');
    await expect(page.getByRole('heading', { name: '页面管理' }).first()).toBeVisible();
    await expect(page.getByRole('link', { name: /首页设计|配置页脚/ })).toHaveCount(0);

    // 2. Navigate to /admin/themes -> click "编辑当前主题首页" -> opens active theme directly on Homepage Design tab
    await page.goto('/admin/themes');
    await expect(page.getByRole('heading', { name: '主题管理' }).first()).toBeVisible();
    await page.getByRole('button', { name: '编辑当前主题首页' }).click();
    const dlg = page.getByRole('dialog');
    await expect(dlg).toBeVisible();
    await expect(dlg.getByRole('heading', { name: '首页设计 — default' })).toBeVisible();
    await expect(dlg.getByRole('tab', { name: '首页设计', selected: true })).toBeVisible();
    await expect(dlg.getByText('实时预览')).toBeVisible();
    await expect(dlg.getByText('最新公开图片')).toHaveCount(0);
    // Inactive "主题样式" tab must NOT steal focus on modal open
    const activeTabFocused = await dlg
      .getByRole('tab', { name: '主题样式' })
      .evaluate((el) => document.activeElement === el);
    expect(activeTabFocused).toBe(false);

    // Switching tabs must keep modal width stable once the entrance zoom animation finishes
    await expect.poll(() => dlg.evaluate((el) => getComputedStyle(el).transform)).toBe('none');
    const homeWidth = (await dlg.boundingBox())?.width ?? 0;
    await dlg.getByRole('tab', { name: '主题样式' }).click();
    const styleWidth = (await dlg.boundingBox())?.width ?? 0;
    expect(Math.abs(homeWidth - styleWidth)).toBeLessThanOrEqual(1);
    await dlg.getByRole('tab', { name: '首页设计' }).click();

    // 3. Edit layout, headline, custom card, and markdown -> verify live preview updates
    await dlg.locator('label', { hasText: '双栏展示' }).click();
    await dlg.locator('#theme-home-title').fill('极光视觉图床');
    await dlg.locator('#theme-home-subtitle').fill('面向创作者的极速媒体工作台');
    await expect(dlg.getByText('极光视觉图床')).toBeVisible();
    await expect(dlg.getByText('面向创作者的极速媒体工作台')).toBeVisible();

    // Feature cards & showcases switches are enabled by default and pre-populated with 8 default capabilities + 2 showcases
    await expect(dlg.locator('#theme-home-show-features')).toHaveAttribute('aria-checked', 'true');
    await expect(dlg.locator('#theme-home-show-showcases')).toHaveAttribute('aria-checked', 'true');
    await expect(dlg.getByPlaceholder('特性标题')).toHaveCount(8);
    await expect(dlg.getByPlaceholder('区块标题')).toHaveCount(2);
    await dlg.locator('#theme-home-features-title').fill('快捷入口');
    await dlg.locator('#theme-home-features-subtitle').fill('常用模块直达');
    await dlg.getByPlaceholder('特性标题').first().fill('图片广场');
    await dlg.getByPlaceholder('特性描述').first().fill('浏览公开精选视觉作品');
    await dlg
      .getByPlaceholder('/explore')
      .nth(1)
      .fill('https://cdn.example.com/very/long/path/segment/that/must/not/push/grid/tracks/out');
    await dlg.getByPlaceholder('区块标题').first().fill('全新多端极速同步');
    await dlg.locator('#theme-home-closing-title').fill('即刻启程高速图床');
    await dlg.locator('#theme-home-markdown').fill('## 更新公告\n- 支持自定义首页');

    // Audit strict bounding-box alignment across 1440x900, 1280x800, and 1024x768 (dark & light)
    const assertModalGeometry = async () => {
      const geo = await dlg.evaluate((el) => {
        const dr = el.getBoundingClientRect();
        const panel = el.querySelector('[role="tabpanel"][data-state="active"]');
        const formCol = panel?.firstElementChild?.firstElementChild as HTMLElement | null;
        const formRect = formCol?.getBoundingClientRect() ?? dr;

        // Every Field label must sit strictly above its control box (label.bottom <= ctrl.top)
        const labelViolations: string[] = [];
        for (const field of Array.from(formCol?.querySelectorAll('div.flex.flex-col') ?? [])) {
          const lbl = field.querySelector(':scope > label');
          const ctrl = field.querySelector(
            ':scope > input, :scope > textarea, :scope > [role="radiogroup"], :scope > div',
          );
          if (!lbl || !ctrl) continue;
          const lr = lbl.getBoundingClientRect();
          const cr = ctrl.getBoundingClientRect();
          if (lr.bottom > cr.top + 1) {
            labelViolations.push(
              `${(lbl.textContent || '').trim()}: labelBottom=${Math.round(lr.bottom)} > ctrlTop=${Math.round(cr.top)}`,
            );
          }
        }

        // Zero controls overflow their form column horizontally
        const overflowViolations: string[] = [];
        for (const ctrl of Array.from(
          formCol?.querySelectorAll('input:not(.sr-only), textarea, select, [role="radiogroup"]') ??
            [],
        )) {
          const r = ctrl.getBoundingClientRect();
          if (r.width <= 0 || r.height <= 0) continue;
          if (r.left < formRect.left - 1 || r.right > formRect.right + 1) {
            overflowViolations.push(
              `${ctrl.id || ctrl.tagName}: [${Math.round(r.left)},${Math.round(r.right)}] outside [${Math.round(formRect.left)},${Math.round(formRect.right)}]`,
            );
          }
        }

        // All 3 homepage switches sit on one uniform row with identical top & height
        const switchBoxes = [
          'theme-home-show-logo',
          'theme-home-show-features',
          'theme-home-show-showcases',
        ].map((id) => {
          const row = el.querySelector(`#${id}`)?.parentElement;
          const r = row?.getBoundingClientRect();
          return { top: r?.top ?? 0, height: r?.height ?? 0 };
        });

        // Adjacent 2-col CTA inputs share exact same top coordinate
        const priLabelRect = el.querySelector('#theme-home-primary-label')?.getBoundingClientRect();
        const priHrefRect = el.querySelector('#theme-home-primary-href')?.getBoundingClientRect();

        // Modal footer save button stays unclipped inside dialog and viewport
        const saveBtn = Array.from(el.querySelectorAll('button')).find(
          (b) => b.textContent?.trim() === '保存更改',
        );
        const sr = saveBtn?.getBoundingClientRect();

        return {
          labelViolations,
          overflowViolations,
          switchTopSpread:
            Math.max(...switchBoxes.map((b) => b.top)) - Math.min(...switchBoxes.map((b) => b.top)),
          switchHeightSpread:
            Math.max(...switchBoxes.map((b) => b.height)) -
            Math.min(...switchBoxes.map((b) => b.height)),
          ctaTopDelta: Math.abs((priLabelRect?.top ?? 0) - (priHrefRect?.top ?? 0)),
          dlgBottom: dr.bottom,
          btnTop: sr?.top ?? 0,
          btnBottom: sr?.bottom ?? 0,
          innerHeight: window.innerHeight,
        };
      });
      expect(geo.labelViolations).toEqual([]);
      expect(geo.overflowViolations).toEqual([]);
      expect(geo.switchTopSpread).toBeLessThanOrEqual(1.5);
      expect(geo.switchHeightSpread).toBeLessThanOrEqual(1.5);
      expect(geo.ctaTopDelta).toBeLessThanOrEqual(1.5);
      expect(geo.btnTop).toBeGreaterThan(0);
      expect(geo.btnBottom).toBeLessThanOrEqual(geo.dlgBottom + 1);
      expect(geo.btnBottom).toBeLessThanOrEqual(geo.innerHeight);
    };

    for (const vp of [
      { width: 1440, height: 900 },
      { width: 1280, height: 800 },
      { width: 1024, height: 768 },
    ]) {
      await page.setViewportSize(vp);
      await assertModalGeometry();
    }
    // Also check light mode alignment inside modal
    await page.evaluate(() => document.documentElement.classList.remove('dark'));
    await assertModalGeometry();
    await page.evaluate(() => document.documentElement.classList.add('dark'));
    await page.setViewportSize({ width: 1440, height: 900 });
    await dlg.getByPlaceholder('/explore').nth(1).fill('/explore');

    // Invalid href (including whitespace / backslash) blocks save without vertically shifting sibling input
    await dlg.locator('#theme-home-primary-href').fill('/upload with space');
    await expect(dlg.getByText('链接须以 / 或 http(s):// 开头')).toBeVisible();
    await expect(dlg.getByRole('button', { name: '保存更改' })).toBeDisabled();
    await assertModalGeometry();

    // Valid href re-enables save and submits payload.home
    await dlg.locator('#theme-home-primary-href').fill('/upload');
    await expect(dlg.getByRole('button', { name: '保存更改' })).toBeEnabled();
    await dlg.getByRole('button', { name: '保存更改' }).click();

    await expect.poll(() => savedBody).not.toBeNull();
    expect(savedBody).toMatchObject({
      name: 'default',
      payload: {
        home: {
          layout: 'split',
          hero_title: '极光视觉图床',
          hero_subtitle: '面向创作者的极速媒体工作台',
          primary_cta_href: '/upload',
          show_logo: true,
          show_features: true,
          show_showcases: true,
          features_title: '快捷入口',
          features_subtitle: '常用模块直达',
          closing_title: '即刻启程高速图床',
          custom_markdown: '## 更新公告\n- 支持自定义首页',
        },
      },
    });
    const savedHome = (
      savedBody as unknown as {
        payload: { home: { features: unknown[]; showcases: { title: string }[] } };
      }
    ).payload.home;
    expect(savedHome.features).toHaveLength(8);
    expect(savedHome.features[0]).toMatchObject({
      title: '图片广场',
      desc: '浏览公开精选视觉作品',
      link: '/explore',
    });
    expect(savedHome.showcases).toHaveLength(2);
    expect(savedHome.showcases[0]?.title).toBe('全新多端极速同步');

    // 4. Theme card "首页设计" button opens the Homepage Design tab directly
    await expect(dlg).toHaveCount(0);
    await page.getByRole('button', { name: '首页设计' }).first().click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await expect(
      page.getByRole('dialog').getByRole('tab', { name: '首页设计', selected: true }),
    ).toBeVisible();
  });
});
