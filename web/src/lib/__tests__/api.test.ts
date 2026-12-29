import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError, api, fetchList, fetchPage, streamSSE } from '@/lib/api';
import {
  AlbumDetailResponseSchema,
  InstallSSEEventSchema,
  PhotoListSchema,
  ShareVisitorResponseSchema,
  TrashedPhotoListSchema,
} from '@/lib/schemas';
import { load, matchRouteChunks, prefetchRoute } from '@/routes';

const jsonResp = (payload: unknown, status = 200) =>
  new Response(JSON.stringify(payload), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
const okJson = (data: unknown, meta?: unknown) =>
  jsonResp({ status: 'success', message: 'ok', data, ...(meta ? { meta } : {}) });
const byteStream = (chunks: Uint8Array[]) =>
  new Response(
    new ReadableStream<Uint8Array>({
      start(c) {
        for (const ch of chunks) c.enqueue(ch);
        c.close();
      },
    }),
    { status: 200, headers: { 'Content-Type': 'text/event-stream' } },
  );

describe('api client, CSRF safety, pagination helpers, routes & SSE streaming', () => {
  const origFetch = globalThis.fetch;
  const origCookie = Object.getOwnPropertyDescriptor(Document.prototype, 'cookie');
  let cookie = '';

  beforeEach(() => {
    cookie = 'other=1; omi_csrf=test_csrf_123';
    Object.defineProperty(document, 'cookie', {
      configurable: true,
      get: () => cookie,
      set: (v: string) => {
        cookie = v;
      },
    });
  });
  afterEach(() => {
    globalThis.fetch = origFetch;
    if (origCookie) Object.defineProperty(document, 'cookie', origCookie);
    else delete (document as { cookie?: string }).cookie;
    vi.restoreAllMocks();
  });

  it('encodes query params cleanly and never sends CSRF on GET', async () => {
    const spy = vi.fn(() => Promise.resolve(okJson({ id: 'p1' })));
    globalThis.fetch = spy;
    expect(
      await api.get('/api/v1/user/photos', {
        page: 2,
        q: 'sunset & sky',
        empty: '',
        nil: null,
        omit: undefined,
      }),
    ).toEqual({ id: 'p1' });
    await api.get('/api/v1/admin/drivers?category=ai', { page: 1 });
    const [url1, init1] = spy.mock.calls[0] as unknown as [string, RequestInit];
    expect([
      url1,
      init1.method,
      init1.credentials,
      (init1.headers as Headers).get('X-CSRF-Token'),
    ]).toEqual(['/api/v1/user/photos?page=2&q=sunset+%26+sky', 'GET', 'include', null]);
    expect((spy.mock.calls[1] as unknown as [string])[0]).toBe(
      '/api/v1/admin/drivers?category=ai&page=1',
    );
  });

  it('attaches X-CSRF-Token on all mutating methods and omits Content-Type for FormData', async () => {
    const spy = vi.fn(() => Promise.resolve(okJson({ ok: true })));
    globalThis.fetch = spy;
    await api.post('/api/v1/user/albums', { name: 'Travel' });
    await api.put('/api/v1/user/albums/1', { name: 'Travel 2' });
    await api.patch('/api/v1/user/albums/1', { name: 'Travel 3' });
    await api.delete('/api/v1/user/albums/1');
    for (let i = 0; i < 4; i++) {
      const h = (spy.mock.calls[i] as unknown as [string, RequestInit])[1].headers as Headers;
      expect(h.get('X-CSRF-Token')).toBe('test_csrf_123');
      if (i < 3) expect(h.get('Content-Type')).toBe('application/json');
    }
    const fd = new FormData();
    fd.append('name', 'pack.zip');
    await api.post('/api/v1/admin/themes/import', fd);
    const fdH = (spy.mock.calls[4] as unknown as [string, RequestInit])[1].headers as Headers;
    expect([fdH.get('X-CSRF-Token'), fdH.get('Content-Type')]).toEqual(['test_csrf_123', null]);
  });

  it('handles 204 No Content, HTTP failures, and business envelope errors via ApiError', async () => {
    globalThis.fetch = vi.fn().mockResolvedValue(new Response(null, { status: 204 }));
    await expect(api.delete('/api/v1/user/tokens/1')).resolves.toBeNull();
    globalThis.fetch = vi.fn().mockResolvedValue(
      new Response(
        JSON.stringify({ status: 'error', code: 'INVALID_CRED', message: 'Bad password' }),
        {
          status: 401,
          headers: { 'Content-Type': 'application/json', 'X-Request-Id': 'req-trace-42' },
        },
      ),
    );
    await expect(api.post('/api/v1/login', {})).rejects.toMatchObject({
      name: 'ApiError',
      httpStatus: 401,
      code: 'INVALID_CRED',
      message: 'Bad password',
      requestId: 'req-trace-42',
    });
    globalThis.fetch = vi
      .fn()
      .mockResolvedValue(
        jsonResp({ status: 'error', code: 'BUSINESS_ERR', message: 'Quota exceeded' }, 200),
      );
    await expect(api.get('/api/v1/configs')).rejects.toBeInstanceOf(ApiError);
    globalThis.fetch = vi
      .fn()
      .mockResolvedValue(new Response('Upstream gateway timeout', { status: 504 }));
    await expect(api.get('/api/v1/configs')).rejects.toMatchObject({
      httpStatus: 504,
      code: 'HTTP_504',
      message: 'Upstream gateway timeout',
    });
  });

  it('fetches canonical array payloads without total_pages and forwards AbortSignal/timeoutMs', async () => {
    const meta = { page: 2, per_page: 10, total: 25 };
    const spy = vi
      .fn()
      .mockResolvedValueOnce(okJson([{ id: 'a' }]))
      .mockResolvedValueOnce(okJson([{ id: 'c' }], meta))
      .mockResolvedValueOnce(okJson({ ok: true }));
    globalThis.fetch = spy;
    const ctrl = new AbortController();
    expect(await fetchList('/api/v1/x', undefined, ctrl.signal)).toEqual([{ id: 'a' }]);
    expect((spy.mock.calls[0]?.[1] as RequestInit | undefined)?.signal).toBe(ctrl.signal);
    expect(await fetchPage('/api/v1/x', 2, 10, undefined, ctrl.signal)).toEqual({
      items: [{ id: 'c' }],
      meta,
    });
    expect((spy.mock.calls[1]?.[1] as RequestInit | undefined)?.signal).toBe(ctrl.signal);
    await api.get('/api/v1/configs', undefined, { signal: ctrl.signal, timeoutMs: 5000 });
    expect((spy.mock.calls[2]?.[1] as RequestInit | undefined)?.signal).toBeInstanceOf(AbortSignal);
  });

  it('preserves raw objects with domain status fields and forwards Idempotency-Key', async () => {
    const spy = vi
      .fn()
      .mockResolvedValueOnce(jsonResp({ status: 'active', id: 'u1' }))
      .mockResolvedValueOnce(okJson({ order_id: 'o1' }));
    globalThis.fetch = spy;
    await expect(api.get('/api/v1/raw')).resolves.toEqual({ status: 'active', id: 'u1' });
    await api.post('/api/v1/orders', { plan_id: 'p1' }, { idempotencyKey: 'idem-123' });
    const headers = (spy.mock.calls[1]?.[1] as RequestInit | undefined)?.headers;
    expect(headers instanceof Headers ? headers.get('Idempotency-Key') : null).toBe('idem-123');
  });

  it('retries prefetchRoute after a rejected chunk load without poisoning the warmed set', async () => {
    const realMod = await import('@/features/portal/UploadPage');
    const spy = vi
      .spyOn(load, 'upl')
      .mockRejectedValueOnce(new Error('transient 503'))
      .mockResolvedValueOnce(realMod);
    prefetchRoute('/upload');
    await Promise.resolve();
    await Promise.resolve();
    expect(spy).toHaveBeenCalledTimes(1);
    prefetchRoute('/upload');
    await Promise.resolve();
    expect(spy).toHaveBeenCalledTimes(2);
    prefetchRoute('/upload');
    expect(spy).toHaveBeenCalledTimes(2);
  });

  it('reassembles SSE JSON events across arbitrary byte-level UTF-8 & CRLF chunk boundaries', async () => {
    const expected = [
      { step: 'migrate', percent: 25, message: '正在执行迁移 — step 1' },
      { step: 'seed', percent: 70, message: '写入默认配置' },
      { step: 'done', percent: 100, installed: true, message: '安装完成' },
    ];
    const raw = new TextEncoder().encode(
      `data: ${JSON.stringify(expected[0])}\r\n\r\n: heartbeat\r\n\r\ndata: ${JSON.stringify(expected[1])}\n\ndata: ${JSON.stringify(expected[2])}\n\ndata: [DONE]\n\n`,
    );
    for (const size of [1, 2, 3, 5, 7, 13, 19, 37]) {
      const chunks = Array.from({ length: Math.ceil(raw.length / size) }, (_, i) =>
        raw.slice(i * size, (i + 1) * size),
      );
      globalThis.fetch = vi.fn().mockResolvedValue(byteStream(chunks));
      const events: unknown[] = [];
      const onComplete = vi.fn();
      await streamSSE(
        '/install/execute',
        { db: { host: '127.0.0.1' } },
        { onEvent: (e) => events.push(e), onComplete },
      );
      expect(events.map((e) => InstallSSEEventSchema.parse(e))).toEqual(expected);
      expect(onComplete).toHaveBeenCalledTimes(1);
    }
  });

  it('rejects cleanly with ApiError (preserving details & X-Request-Id) when SSE HTTP status is non-2xx', async () => {
    globalThis.fetch = vi.fn().mockResolvedValue(
      new Response(
        JSON.stringify({
          code: 'INSTALL_TOKEN_REQUIRED',
          message: 'Token required',
          details: { hint: 'header' },
        }),
        {
          status: 403,
          headers: { 'Content-Type': 'application/json', 'X-Request-Id': 'req-sse-403' },
        },
      ),
    );
    await expect(
      streamSSE('/install/execute', {}, { onEvent: () => undefined }),
    ).rejects.toMatchObject({
      httpStatus: 403,
      code: 'INSTALL_TOKEN_REQUIRED',
      details: { hint: 'header' },
      requestId: 'req-sse-403',
    });
  });

  it('enforces runtime Zod schemas on api.get, fetchList, fetchPage, and streamSSE', async () => {
    const validPhoto = {
      id: 'p1',
      short_key: 'abc123',
      url: '/i/abc123',
      original_name: 'photo.jpg',
      mime_type: 'image/jpeg',
      ext: 'jpg',
      size_bytes: 1024,
      width: 800,
      height: 600,
      visibility: 'public',
      created_at: '2026-12-28T00:00:00Z',
    };

    globalThis.fetch = vi
      .fn()
      .mockResolvedValueOnce(okJson([validPhoto]))
      .mockResolvedValueOnce(okJson([{ ...validPhoto, url: 'javascript:alert(1)' }]))
      .mockResolvedValueOnce(okJson([{ ...validPhoto, thumbnail_url: 'javascript:alert(1)' }]))
      .mockResolvedValueOnce(okJson([validPhoto], { page: 1, per_page: 20, total: 1 }))
      .mockResolvedValueOnce(
        okJson([{ ...validPhoto, deleted_at: '2026-12-28T01:00:00Z', purge_after: null }], {
          page: 1,
          per_page: 24,
          total: 1,
        }),
      )
      .mockResolvedValueOnce(
        okJson({
          locked: true,
          album: null,
          photos: [validPhoto],
          total: 1,
          likes_count: 0,
          liked: false,
        }),
      )
      .mockResolvedValueOnce(
        okJson({
          locked: true,
          share: null,
          photos: [],
          albums: [],
          total: 0,
          likes_count: 0,
          liked: false,
        }),
      );

    await expect(
      fetchList('/api/v1/user/photos', undefined, undefined, PhotoListSchema),
    ).resolves.toHaveLength(1);
    await expect(
      fetchList('/api/v1/user/photos', undefined, undefined, PhotoListSchema),
    ).rejects.toThrow();
    await expect(
      fetchList('/api/v1/user/photos', undefined, undefined, PhotoListSchema),
    ).rejects.toThrow();
    await expect(
      fetchPage('/api/v1/explore/photos', 1, 20, undefined, undefined, PhotoListSchema),
    ).resolves.toMatchObject({ items: [validPhoto], meta: { total: 1 } });
    await expect(
      fetchPage('/api/v1/user/trash', 1, 24, undefined, undefined, TrashedPhotoListSchema),
    ).resolves.toMatchObject({
      items: [{ ...validPhoto, deleted_at: '2026-12-28T01:00:00Z', purge_after: null }],
    });
    await expect(
      api.get('/api/v1/explore/albums/a1', undefined, { schema: AlbumDetailResponseSchema }),
    ).rejects.toThrow();
    await expect(
      api.get('/api/v1/shares/s1', undefined, { schema: ShareVisitorResponseSchema }),
    ).resolves.toMatchObject({ locked: true, photos: [], albums: [] });

    // Malformed SSE JSON payload violating InstallSSEEventSchema must reject instead of silently passing.
    const badChunk = new TextEncoder().encode(
      'data: {"step":"done","percent":"not-a-number","installed":true}\n\n',
    );
    globalThis.fetch = vi.fn().mockResolvedValue(byteStream([badChunk]));
    await expect(
      streamSSE(
        '/install/execute',
        {},
        { onEvent: () => undefined, schema: InstallSSEEventSchema },
      ),
    ).rejects.toThrow();
  });

  it('resolves shared route manifest chunks accurately with strict frontend/backend shell separation', () => {
    expect(matchRouteChunks('/admin/settings/tiering')).toEqual(['workspace', 'adm-tiering']);
    expect(matchRouteChunks('/admin/settings/general')).toEqual(['workspace', 'adm-settings']);
    expect(matchRouteChunks('/admin')).toEqual(['workspace', 'dash']);
    expect(matchRouteChunks('/admin/drivers/ai')).toEqual(['workspace', 'adm-drivers']);
    expect(matchRouteChunks('/albums/123')).toEqual(['pub']);
    expect(matchRouteChunks('/upload')).toEqual(['upl']);
    expect(matchRouteChunks('/photos')).toEqual(['usr-photos']);
    expect(matchRouteChunks('/albums')).toEqual(['usr-albums']);
    expect(matchRouteChunks('/install/step-2')).toEqual(['inst']);
  });
});
