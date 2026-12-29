import fs from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';

const CONTRACTS_DIR = path.resolve(import.meta.dirname, '../../testdata/contracts/api');

function envelope(data: unknown) {
  return { status: 'success', message: 'ok', data };
}

function mockAdminShell(page: import('@playwright/test').Page) {
  return Promise.all([
    page.addInitScript(() => {
      window.localStorage.setItem('omi_lang', 'zh-CN');
    }),
    page.route('**/api/v1/configs', async (route) => {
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
    }),
    page.route('**/api/v1/admin/notifications**', async (route) => {
      await route.fulfill({ json: envelope([]) });
    }),
  ]);
}

test.describe('Admin Hotlink CRUD & AI/Scan Localization', () => {
  test('Security & Hotlink supports Whitelist/Blacklist CRUD without settings overwrite', async ({
    page,
  }) => {
    await mockAdminShell(page);

    let mode = 'whitelist';
    let allowEmptyReferer = false;
    let whitelist: Array<{
      id: string;
      domain: string;
      note: string;
      enabled: boolean;
      created_at: string;
      updated_at: string;
    }> = [];
    const blacklist: typeof whitelist = [
      {
        id: 'bl-1',
        domain: '*.scraper.example',
        note: 'Blocked crawler',
        enabled: true,
        created_at: '2026-12-11T00:00:00Z',
        updated_at: '2026-12-11T00:00:00Z',
      },
    ];
    let savedSecuritySettings: Record<string, unknown> | null = null;

    await page.route('**/api/v1/admin/groups**', async (route) => {
      await route.fulfill({ json: envelope([]) });
    });
    await page.route('**/api/v1/admin/storages**', async (route) => {
      await route.fulfill({ json: envelope([]) });
    });
    await page.route('**/api/v1/admin/settings', async (route) => {
      if (route.request().method() === 'GET') {
        await route.fulfill({
          json: envelope({
            general: { site_name: 'Oh-My-Images' },
            appearance: {},
            auth: {},
            control: {},
            storage: {},
            security: {
              hotlink_mode: mode,
              allow_empty_referer: allowEmptyReferer,
              rate_limit_per_min: 120,
            },
          }),
        });
        return;
      }
      if (route.request().method() === 'PUT') {
        const body = route.request().postDataJSON() as {
          group?: string;
          values?: Record<string, unknown>;
        };
        savedSecuritySettings = body.values ?? null;
        await route.fulfill({ json: envelope({ saved: true }) });
      }
    });

    await page.route('**/api/v1/admin/security/hotlink', async (route) => {
      await route.fulfill({
        json: envelope({
          mode,
          allow_empty_referer: allowEmptyReferer,
          whitelist,
          blacklist,
        }),
      });
    });

    await page.route('**/api/v1/admin/security/hotlink/config', async (route) => {
      const body = route.request().postDataJSON() as {
        mode?: string;
        allow_empty_referer?: boolean;
      };
      mode = body.mode ?? mode;
      allowEmptyReferer = body.allow_empty_referer ?? allowEmptyReferer;
      await route.fulfill({
        json: envelope({ mode, allow_empty_referer: allowEmptyReferer }),
      });
    });

    await page.route('**/api/v1/admin/security/hotlink/rules', async (route) => {
      const body = route.request().postDataJSON() as {
        list_type: 'whitelist' | 'blacklist';
        domain: string;
        note?: string;
        enabled?: boolean;
      };
      const item = {
        id: 'wl-new-1',
        domain: body.domain.toLowerCase(),
        note: body.note ?? '',
        enabled: body.enabled ?? true,
        created_at: '2026-12-11T01:00:00Z',
        updated_at: '2026-12-11T01:00:00Z',
      };
      if (body.list_type === 'whitelist') {
        whitelist = [...whitelist, item];
      } else {
        blacklist.push(item);
      }
      await route.fulfill({ status: 201, json: envelope(item) });
    });

    await page.route('**/api/v1/admin/security/hotlink/rules/*', async (route) => {
      const req = route.request();
      const id = req.url().split('/').pop() ?? '';
      if (req.method() === 'PATCH') {
        const patch = req.postDataJSON() as { enabled?: boolean; note?: string };
        whitelist = whitelist.map((r) =>
          r.id === id
            ? {
                ...r,
                enabled: patch.enabled ?? r.enabled,
                note: patch.note ?? r.note,
              }
            : r,
        );
        const updated = whitelist.find((r) => r.id === id);
        await route.fulfill({ json: envelope(updated) });
        return;
      }
      if (req.method() === 'DELETE') {
        whitelist = whitelist.filter((r) => r.id !== id);
        await route.fulfill({ json: envelope({ deleted: true }) });
      }
    });

    await page.goto('/admin/settings/security');

    await expect(page.getByRole('tab', { name: /白名单 \(0\)/ })).toBeVisible();
    await expect(page.getByRole('tab', { name: /黑名单 \(1\)/ })).toBeVisible();

    // Add whitelist rule
    await page
      .getByRole('button', { name: /添加域名规则/ })
      .first()
      .click();
    const dialog = page.getByRole('dialog');
    await expect(dialog).toBeVisible();
    await dialog.locator('#hotlink-rule-domain').fill('cdn.example.com');
    await dialog.locator('#hotlink-rule-note').fill('Primary CDN');
    await dialog.getByRole('button', { name: '保存' }).click();

    await expect(page.getByRole('tab', { name: /白名单 \(1\)/ })).toBeVisible();
    await expect(page.getByText('cdn.example.com')).toBeVisible();
    await expect(page.getByText('已启用')).toBeVisible();

    // Toggle rule disabled
    await page.getByRole('switch', { name: '启用该规则' }).click();
    await expect(page.getByText('已停用')).toBeVisible();

    // Save security group settings and confirm whitelist rule is NOT wiped
    await page.getByRole('button', { name: '保存当前分组' }).click();
    await expect.poll(() => savedSecuritySettings).not.toBeNull();
    expect(savedSecuritySettings).not.toHaveProperty('hotlink_whitelist');
    expect(savedSecuritySettings).not.toHaveProperty('hotlink_blacklist');
    await expect(page.getByText('cdn.example.com')).toBeVisible();

    // Switch to Blacklist tab and verify separate blacklist entries
    await page.getByRole('tab', { name: /黑名单 \(1\)/ }).click();
    await expect(page.getByText('*.scraper.example')).toBeVisible();

    // Switch back to Whitelist and delete rule
    await page.getByRole('tab', { name: /白名单 \(1\)/ }).click();
    page.once('dialog', (d) => d.accept());
    await page.getByRole('button', { name: '删除' }).click();
    await expect(page.getByRole('tab', { name: /白名单 \(0\)/ })).toBeVisible();
    await expect(page.getByText('cdn.example.com')).toHaveCount(0);
  });

  test('AI & Scan driver pages expose Gemini Nano Banana and 100% Chinese scan localization', async ({
    page,
  }) => {
    const driverSchemas = JSON.parse(
      fs.readFileSync(path.join(CONTRACTS_DIR, 'driver_schemas.json'), 'utf8'),
    );

    await mockAdminShell(page);
    await page.route('**/api/v1/admin/schemas/drivers', async (route) => {
      await route.fulfill({ json: envelope(driverSchemas) });
    });
    await page.route('**/api/v1/admin/drivers**', async (route) => {
      await route.fulfill({
        json: {
          status: 'success',
          message: 'ok',
          data: [],
          meta: { page: 1, per_page: 20, total: 0 },
        },
      });
    });

    // Visual Polish: Gemini Nano Banana (renamed to 视觉润色 without redundant page header subtitle)
    await page.goto('/admin/drivers/ai');
    await expect(page.getByRole('heading', { name: '视觉润色' }).first()).toBeVisible();
    await expect(page.getByText('AI 视觉与润色')).toHaveCount(0);
    // Two-tier admin workspace nav: Settings workspace exposes storage & driver groups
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
    let dialog = page.getByRole('dialog');
    await dialog
      .getByRole('combobox')
      .first()
      .selectOption({ label: 'Google Gemini (Nano Banana)' });
    await expect(dialog.locator('#schema-field-enhance_model')).toHaveValue(
      'gemini-2.5-flash-image',
    );
    await dialog.getByRole('button', { name: '取消' }).click();

    // Content Moderation (scan): renamed to 内容审核 + full Chinese localization inside dialog
    await page.goto('/admin/drivers/scan');
    await expect(page.getByRole('heading', { name: '内容审核' }).first()).toBeVisible();
    await expect(page.getByText('内容安全审核')).toHaveCount(0);
    await page.getByRole('button', { name: '新建驱动' }).click();
    dialog = page.getByRole('dialog');
    await expect(dialog).toBeVisible();

    await expect(dialog.locator('p', { hasText: 'OpenAI 兼容视觉审核' }).first()).toBeVisible();
    await expect(dialog.getByText('OpenAI 兼容接口地址 (含 /v1)')).toBeVisible();
    await expect(dialog.getByText('API 密钥 (Bearer Token)')).toBeVisible();
    await expect(dialog.getByText('视觉审核模型 ID')).toBeVisible();
    await expect(dialog.getByText('内容审核系统提示词')).toBeVisible();
    await expect(dialog.getByText('审核执行模式')).toBeVisible();
    await expect(dialog.getByText('疑似违规处理')).toBeVisible();
    await expect(dialog.getByText('确认违规处理')).toBeVisible();

    // Verify all 8 scan providers are localized in Chinese inside the provider select
    const optionLabels = await dialog
      .getByRole('combobox')
      .first()
      .locator('option')
      .allTextContents();
    for (const label of [
      'OpenAI 兼容视觉审核',
      '阿里云内容安全 v1',
      '阿里云内容安全 2.0 (CIP)',
      '腾讯云图片内容安全 (IMS)',
      '百度智能云图像审核',
      '自托管 NSFWJS',
      'ModerateContent 内容分级',
      'SteamData / 自定义 Webhook',
    ]) {
      expect(optionLabels).toContain(label);
    }
  });
});
