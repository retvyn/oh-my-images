import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { z } from 'zod/v4-mini';
import { ADMIN_PERMISSION_DOMAINS } from '@/lib/admin-permissions';
import type { DriverCategory, ProviderSchema } from '@/lib/api';
import { extractDriverSchemas, localizeProviderSchemas } from '@/lib/driver-i18n';
import { i18n } from '@/lib/i18n';
import {
  AlbumDetailResponseSchema,
  DriverCatalogSchema,
  InstallSSEEventSchema,
  PayInitResponseSchema,
  PhotoItemSchema,
  ProviderSchemaListSchema,
  ProviderSchemaZod,
  ShareVisitorResponseSchema,
  SiteConfigsSchema,
} from '@/lib/schemas';
import { buildPhotoCopySnippets } from '@/lib/utils';

const DIR = path.resolve(import.meta.dirname, '../../../../testdata/contracts/api');
const readJson = (f: string): unknown => JSON.parse(fs.readFileSync(path.join(DIR, f), 'utf8'));

const hasKey = (lng: string, keys: string[]) =>
  keys.some(
    (k) => String(i18n.t(k, { lng, fallbackLng: false, defaultValue: '' })).trim().length > 0,
  );
const assertLocalized = (list: ProviderSchema[], scope: string, lang: 'en-US' | 'zh-CN') => {
  for (const s of list) {
    expect(s.name.trim()).toBeTruthy();
    if (lang === 'zh-CN')
      expect(
        hasKey(lang, [`drivers.${scope}.${s.provider}.name`]),
        `missing ${scope}.${s.provider}.name`,
      ).toBe(true);
    for (const f of s.fields) {
      expect(f.label.trim()).toBeTruthy();
      if (lang === 'zh-CN')
        expect(
          hasKey(lang, [
            `drivers.${scope}.${s.provider}.fields.${f.name}.label`,
            `drivers.common.${scope}.fields.${f.name}.label`,
            `drivers.common.fields.${f.name}.label`,
          ]),
          `missing ${scope}.${s.provider}.${f.name}`,
        ).toBe(true);
    }
  }
};

describe('Backend <-> TS API JSON contracts & discriminated-union safety', () => {
  it('validates photo_dto.json detail_tier with Zod without legacy is_hot and produces safe copy snippets', () => {
    const photos = z.array(PhotoItemSchema).parse(readJson('photo_dto.json'));
    expect(photos.map((p) => p.detail_tier)).toEqual(['hot', 'cold']);
    for (const p of photos) {
      const sn = buildPhotoCopySnippets(p);
      expect(sn.url).toBeTruthy();
      expect(sn.markdown).toContain(sn.url);
      expect(sn.html).toContain(`src="${sn.url}"`);
      expect(sn.bbcode).toBe(`[img]${sn.url}[/img]`);
    }
  });

  it('validates locked & unlocked album/share contracts and rejects leaked items', () => {
    const aL = AlbumDetailResponseSchema.parse(readJson('album_detail_locked.json'));
    const aU = AlbumDetailResponseSchema.parse(readJson('album_detail_unlocked.json'));
    expect([aL.locked, aU.locked]).toEqual([true, false]);
    if (!aU.locked) expect(aU.photos.length).toBeGreaterThan(0);
    expect(
      AlbumDetailResponseSchema.safeParse({
        ...aL,
        photos: aU.locked ? [] : aU.photos,
      }).success,
    ).toBe(false);

    const sL = ShareVisitorResponseSchema.parse(readJson('share_visitor_locked.json'));
    const sU = ShareVisitorResponseSchema.parse(readJson('share_visitor_unlocked.json'));
    expect([sL.locked, sU.locked]).toEqual([true, false]);
    if (!sU.locked) expect([sU.photos.length > 0, sU.albums.length > 0]).toEqual([true, true]);
    expect(
      ShareVisitorResponseSchema.safeParse({
        ...sL,
        photos: sU.locked ? [] : sU.photos,
      }).success,
    ).toBe(false);
  });

  it('validates pay_init.json all 4 PayInitResponse variants with Zod and rejects F4 empty/unsafe actions', () => {
    const variants = z.array(PayInitResponseSchema).parse(readJson('pay_init.json'));
    expect(variants).toHaveLength(4);
    expect(variants.find((v) => v.status === 'paid')?.channel).toBe('balance');
    for (const act of ['redirect', 'qr_code', 'form_html'] as const)
      expect(variants.some((v) => v.status === 'initiated' && v.action_type === act)).toBe(true);
    const bad = (id: number, patch: Record<string, unknown>) => ({
      payment_no: `PAY-BAD-${id}`,
      status: 'initiated',
      expires_at: '2026-12-12T10:00:00Z',
      ...patch,
    });
    for (const c of [
      bad(1, { action_type: 'redirect', channel: 'paypal_v2' }),
      bad(2, { action_type: 'redirect', channel: 'stripe', pay_url: '' }),
      bad(3, { action_type: 'redirect', channel: 'stripe', pay_url: 'javascript:alert(1)' }),
      bad(4, { action_type: 'qr_code', channel: 'wechat_v3', qr_code: '' }),
      bad(5, { action_type: 'form_html', channel: 'alipay', form_html: '' }),
      bad(6, { status: 'paid', channel: 'balance', pay_url: 'https://pay.example.com/unexpected' }),
    ])
      expect(PayInitResponseSchema.safeParse(c).success, JSON.stringify(c)).toBe(false);
  });

  it('validates SiteConfigsSchema admin_style values and InstallSSEEventSchema variants', () => {
    for (const style of ['comfortable', 'compact'] as const) {
      expect(
        SiteConfigsSchema.safeParse({
          installed: true,
          appearance: { admin_style: style, default_color_mode: 'system', footer_text: '' },
          user: { id: 'u1', username: 'alice', role: 'user', email: null, phone: null },
        }).success,
      ).toBe(true);
    }
    expect(
      SiteConfigsSchema.safeParse({
        installed: true,
        appearance: { admin_style: 'default' },
      }).success,
    ).toBe(false);
    expect(
      InstallSSEEventSchema.parse({ step: 'done', percent: 100, message: 'ok', installed: true }),
    ).toMatchObject({ step: 'done', installed: true });
    expect(
      InstallSSEEventSchema.parse({ step: 'error', percent: 40, message: 'fail', error: 'E_DB' }),
    ).toMatchObject({ step: 'error', error: 'E_DB' });
  });

  it('enforces 1:1 RBAC permission SSOT between Rust ADMIN_PERMISSION_CATALOG and TS ADMIN_PERMISSION_DOMAINS', () => {
    const backendPerms = z.array(z.string()).parse(readJson('admin_permissions.json'));
    expect(backendPerms).toContain('*');
    const backendScoped = backendPerms.filter((p) => p !== '*').sort();
    const frontendScoped = ADMIN_PERMISSION_DOMAINS.flatMap((d) =>
      d.permissions.map((p) => p.code),
    ).sort();
    expect(frontendScoped).toEqual(backendScoped);
  });

  it('validates storage_schemas.json & driver_schemas.json across both en-US and zh-CN locales', async () => {
    const storages = ProviderSchemaListSchema.parse(readJson('storage_schemas.json'));
    expect(storages.length).toBeGreaterThanOrEqual(10);
    const rawDrivers = DriverCatalogSchema.parse(readJson('driver_schemas.json'));
    const cats: readonly DriverCategory[] = [
      'handle',
      'process',
      'scan',
      'ai',
      'payment',
      'mail',
      'sms',
      'oauth',
    ];
    for (const lang of ['en-US', 'zh-CN'] as const) {
      await i18n.changeLanguage(lang);
      expect(document.documentElement.lang).toBe(lang);
      const t = i18n.t.bind(i18n);
      assertLocalized(localizeProviderSchemas(storages, t, 'storage', lang), 'storage', lang);
      for (const cat of cats) {
        const list = z.array(ProviderSchemaZod).parse(extractDriverSchemas(rawDrivers, cat));
        expect(list.length).toBeGreaterThan(0);
        const loc = localizeProviderSchemas(list, t, cat, lang);
        expect(loc).toHaveLength(list.length);
        assertLocalized(loc, cat, lang);
        if (cat === 'ai')
          expect(loc.find((s) => s.provider === 'gemini')?.name).toContain('Nano Banana');
        if (cat === 'scan' && lang === 'zh-CN') {
          expect(loc).toHaveLength(8);
          for (const d of loc) {
            expect(d.name).toMatch(/[\u4e00-\u9fa5]/);
            for (const f of d.fields) {
              expect(f.label).toMatch(/[\u4e00-\u9fa5]/);
              for (const o of f.options ?? []) expect(o.label).toMatch(/[\u4e00-\u9fa5]/);
            }
          }
        }
      }
    }
  });
});
