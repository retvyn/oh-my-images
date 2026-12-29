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

  await page.route('**/api/v1/configs', async (route) => {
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

  await page.route('**/api/v1/stat', async (route) => {
    await route.fulfill({
      json: envelope({
        total_photos: 42,
        total_users: 3,
        total_storage_bytes: 52428800,
        today_uploads: 5,
      }),
    });
  });
  await page.route('**/api/v1/notices', async (route) => route.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/pages', async (route) => route.fulfill({ json: envelope([]) }));
  await page.route('**/api/v1/storages', async (route) =>
    route.fulfill({
      json: envelope([{ id: 'st-local', name: 'Local', provider: 'local', is_default: true }]),
    }),
  );
  await page.route('**/api/v1/user/notifications**', async (route) =>
    route.fulfill({ json: envelope([]) }),
  );
  await page.route('**/api/v1/admin/notifications**', async (route) =>
    route.fulfill({ json: envelope([]) }),
  );
  await page.route('**/api/v1/user/albums**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/user/photos**', async (route) =>
    route.fulfill({ json: envelope([samplePhoto], { page: 1, per_page: 24, total: 1 }) }),
  );
  await page.route('**/api/v1/user/shares**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/user/tokens**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/user/profile', async (route) =>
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
  await page.route('**/api/v1/explore/**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 24, total: 0 }) }),
  );
  await page.route('**/api/v1/plans', async (route) =>
    route.fulfill({ json: envelope({ plans: [], payment_channels: [] }) }),
  );
  await page.route('**/api/v1/upload/precheck', async (route) =>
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
  await page.route('**/api/v1/admin/dashboard/overview**', async (route) => {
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
  await page.route('**/api/v1/admin/users**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/admin/groups**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/admin/storages**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/admin/pages**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/admin/schemas/drivers', async (route) =>
    route.fulfill({ json: envelope(driverSchemas) }),
  );
  await page.route('**/api/v1/admin/schemas/storages', async (route) =>
    route.fulfill({ json: envelope([]) }),
  );
  await page.route('**/api/v1/admin/drivers**', async (route) =>
    route.fulfill({ json: envelope([], { page: 1, per_page: 20, total: 0 }) }),
  );
  await page.route('**/api/v1/admin/tiering/watermarks', async (route) =>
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
    await page.route('**/api/v1/admin/system/health', async (route) => {
      healthCalled = true;
      await route.fulfill({ json: envelope({}) });
    });

    await page.goto('/admin');

    await expect(page.getByRole('heading', { level: 1, name: '数据概览' })).toHaveCount(1);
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

    // Two-tier unified Admin workspace: Manage hides ablated 页面管理 & exposes 管理角色; Settings shows 内容审核 & 视觉润色
    await expect(
      page.getByRole('navigation', { name: '管理' }).getByText('管理角色'),
    ).toBeVisible();
    await expect(page.getByRole('navigation', { name: '管理' }).getByText('页面管理')).toHaveCount(
      0,
    );
    await page.locator('aside').getByRole('link', { name: '设置', exact: true }).click();
    const settingsNav = page.getByRole('navigation', { name: '设置' });
    await expect(settingsNav.getByText('内容审核')).toBeVisible();
    await expect(settingsNav.getByText('视觉润色')).toBeVisible();
    await expect(settingsNav.getByText('内容安全审核')).toHaveCount(0);
    await expect(settingsNav.getByText('AI 视觉与润色')).toHaveCount(0);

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
    await page.locator('input[type="file"][multiple]').setInputFiles({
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

  test('Ablated /admin/pages & /admin/themes redirect smoothly into Appearance Studio SSOT', async ({
    page,
  }) => {
    await mockAuthenticatedAdminApp(page);
    await page.setViewportSize({ width: 1440, height: 900 });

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
    await page.route('**/api/v1/admin/layouts', (r) => r.fulfill({ json: envelope([]) }));
    await page.route('**/api/v1/admin/layouts/*', (r) =>
      r.fulfill({ json: envelope({ slug: 'home', draft_blocks: [], published_blocks: [] }) }),
    );
    await page.route('**/api/v1/admin/layouts/*/revisions', (r) =>
      r.fulfill({ json: envelope([]) }),
    );
    await page.route('**/api/v1/admin/site-assets**', (r) => r.fulfill({ json: envelope([]) }));

    await page.goto('/admin/pages');
    await expect(page).toHaveURL(/\/admin\/appearance\?tab=blocks$/);
    await expect(page.getByRole('button', { name: '导航外链' })).toBeVisible();

    await page.goto('/admin/themes');
    await expect(page).toHaveURL(/\/admin\/appearance\?tab=appearance$/);
    await expect(page.getByText('默认明暗模式与工作台密度')).toBeVisible();
  });
});
