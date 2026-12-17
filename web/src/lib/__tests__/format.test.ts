import { afterEach, describe, expect, it, vi } from 'vitest';
import { resolveAvatarUrl } from '@/components/shell/chrome';
import {
  CAPACITY_UNITS,
  composeBytes,
  composeDuration,
  decomposeBytes,
  decomposeDuration,
  formatBytes,
  formatDate,
} from '@/lib/format';
import { safeStorage } from '@/lib/storage';
import {
  buildPhotoCopySnippets,
  getCookie,
  isSafeHttpUrl,
  isSafeInternalPath,
  isSafeUrl,
  resolveAbsoluteUrl,
  safeCssUrl,
  safeDecodeURIComponent,
  safeJsonParse,
  safeRedirectPath,
} from '@/lib/utils';

describe('capacity/duration roundtrip invariants & JSON boundary safety', () => {
  it('holds deterministic roundtrip and non-finite guards on bytes, durations, and JSON', () => {
    for (const u of CAPACITY_UNITS)
      for (const amt of [1, 7, 64, 512]) {
        const b = composeBytes(amt, u);
        const d = decomposeBytes(b);
        expect([b > 0, composeBytes(d.amount, d.unit)]).toEqual([true, b]);
      }
    for (const du of ['minutes', 'hours', 'days', 'months'] as const)
      for (const amt of [1, 12, 24]) {
        const s = composeDuration(amt, du);
        const dd = decomposeDuration(s);
        expect([Number(s) > 0, composeDuration(dd.amount, dd.unit)]).toEqual([true, s]);
      }
    for (const bad of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, 0])
      expect([formatBytes(bad), composeBytes(bad, 'GB')]).toEqual(['0 B', 0]);
    expect([
      decomposeDuration(null),
      composeDuration(30, 'permanent'),
      composeDuration(-5, 'days'),
    ]).toEqual([{ amount: 0, unit: 'permanent' }, null, 0]);
    for (const j of ['{bad', '', '[1,2,', '{"a":undefined}'])
      expect(safeJsonParse(j).ok).toBe(false);
    expect(safeJsonParse('{"ok":true}')).toEqual({ ok: true, value: { ok: true } });
  });
});

describe('URL sanitization, redirect hardening, CSS URL safety & copy snippets', () => {
  const malicious = [
    'javascript:alert(1)',
    'JaVaScRiPt:alert(document.cookie)',
    '  javascript:void(0)  ',
    'java\tscript:alert(1)',
    'java\nscript:alert(1)',
    'data:text/html,<script>alert(1)</script>',
    'DATA:Text/Html,x',
    'data:image/svg+xml,<svg onload=alert(1)>',
    'vbscript:msgbox(1)',
    'file:///etc/passwd',
    'blob:https://example.com/1234',
    '//evil.com/phish',
    ' //EVIL.com/a ',
    '///evil.com/phish',
    '/\\evil.com/phish',
    '/ok\r\nSet-Cookie: evil=1',
    'https://ok.com/\u0000evil',
  ];

  it('blocks dangerous schemes, protocol-relative open redirects, and control chars', () => {
    for (const raw of malicious)
      expect([
        isSafeHttpUrl(raw),
        isSafeInternalPath(raw),
        isSafeUrl(raw),
        safeRedirectPath(raw, '/fb'),
        safeCssUrl(raw),
        resolveAbsoluteUrl(raw),
      ]).toEqual([false, false, false, '/fb', undefined, '']);
    expect([
      isSafeHttpUrl('https://cdn.example.com/a.webp'),
      isSafeUrl('https://cdn.example.com/a.webp'),
      isSafeInternalPath('https://cdn.example.com/a.webp'),
      safeRedirectPath('https://evil.com/steal'),
      safeRedirectPath('/user/photos?page=2'),
    ]).toEqual([true, true, false, '/', '/user/photos?page=2']);
    for (const bad of [
      'https://cdn.example.com/a") ; background:red; ("',
      "https://cdn.example.com/a'b.png",
      'https://cdn.example.com/a)b.png',
      'https://cdn.example.com/a\\b.png',
    ])
      expect(safeCssUrl(bad)).toBeUndefined();
    expect(safeCssUrl('https://cdn.example.com/bg.webp')).toBe(
      'url("https://cdn.example.com/bg.webp")',
    );
  });

  it('sanitizes copy snippet titles and avatar URLs against XSS/protocol injection', () => {
    const safe = buildPhotoCopySnippets({
      url: '/i/abc123.webp',
      title: '"><img src=x onerror=alert(1)>[bad]',
    });
    expect(safe.url).toMatch(/\/i\/abc123\.webp$/);
    expect([safe.markdown, safe.html, safe.bbcode]).toEqual([
      `![img src=x onerror=alert(1)bad](${safe.url})`,
      `<img src="${safe.url}" alt="img src=x onerror=alert(1)bad" />`,
      `[img]${safe.url}[/img]`,
    ]);
    const blocked = buildPhotoCopySnippets({ url: 'javascript:alert(1)', original_name: 'x.png' });
    expect([blocked.url, blocked.markdown]).toEqual(['', '![x.png]()']);
    expect([
      resolveAvatarUrl({ avatar_url: 'https://cdn.example.com/a.png' }),
      resolveAvatarUrl({ avatar_key: 'avatars/u1.webp' }),
    ]).toEqual(['https://cdn.example.com/a.png', '/i/avatars/u1.webp']);
    for (const u of ['javascript:alert(1)', '//evil.com/a.png', 'data:text/html,x'])
      expect(resolveAvatarUrl({ avatar_url: u })).toBeUndefined();
  });
});

describe('P0 regressions: safeStorage, safeDecodeURIComponent & formatDate(0)', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('swallows localStorage exceptions in safeStorage and roundtrips normally', () => {
    safeStorage.set('omi_test_key', 'ok');
    expect(safeStorage.get('omi_test_key')).toBe('ok');
    safeStorage.remove('omi_test_key');
    expect(safeStorage.get('omi_test_key')).toBeNull();

    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new DOMException('blocked', 'SecurityError');
    });
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new DOMException('full', 'QuotaExceededError');
    });
    vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(() => {
      throw new DOMException('blocked', 'SecurityError');
    });
    expect(safeStorage.get('omi_test_key')).toBeNull();
    expect(() => safeStorage.set('omi_test_key', 'x')).not.toThrow();
    expect(() => safeStorage.remove('omi_test_key')).not.toThrow();
  });

  it('returns raw input on malformed URI sequences including %E0%A4%A', () => {
    expect(safeDecodeURIComponent('%E0%A4%A')).toBe('%E0%A4%A');
    expect(safeDecodeURIComponent('hello%20world')).toBe('hello world');
    const orig = Object.getOwnPropertyDescriptor(Document.prototype, 'cookie');
    Object.defineProperty(document, 'cookie', {
      configurable: true,
      get: () => 'bad=%E0%A4%A',
    });
    try {
      expect(getCookie('bad')).toBe('%E0%A4%A');
    } finally {
      if (orig) Object.defineProperty(document, 'cookie', orig);
    }
  });

  it('formats Unix epoch 0 instead of returning em-dash while keeping null/empty guards', () => {
    const epoch = formatDate(0, 'en-US');
    expect(epoch).not.toBe('—');
    expect(epoch).toContain('1970');
    expect([
      formatDate('', 'en-US'),
      formatDate(null, 'en-US'),
      formatDate(undefined, 'en-US'),
    ]).toEqual(['—', '—', '—']);
  });
});
