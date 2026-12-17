import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { ThumbHashImage, useRehandle } from '@/components/media';
import { OfflineBanner, UserAccountMenu } from '@/components/shell/chrome';
import {
  CONFIGS_QUERY_KEY,
  parseSiteConfigs,
  runOptimisticPaged,
} from '@/components/shell/queries';
import { useUploadQueue } from '@/components/uploader/upload-queue';
import { ApiError, api } from '@/lib/api';
import { i18n } from '@/lib/i18n';
import { SiteConfigsSchema } from '@/lib/schemas';

function UploadQueueHarness() {
  const q = useUploadQueue({
    opts: { visibility: 'public' },
    conc: 1,
    onDone: vi.fn(),
  });
  return (
    <div>
      <button
        type="button"
        onClick={() =>
          q.addFiles([new File([new Uint8Array([1, 2, 3, 4])], 'cat.png', { type: 'image/png' })])
        }
      >
        add
      </button>
      <button type="button" onClick={() => q.start(null)}>
        start
      </button>
      <span data-testid="st">{q.queue[0]?.status ?? 'none'}</span>
    </div>
  );
}

function RehandleHarness({ onDone }: { onDone: () => void }) {
  const rh = useRehandle('/api/v2/user/photos/rehandle');
  return (
    <>
      <button type="button" onClick={() => rh.open(['p1'], onDone)}>
        open-rh
      </button>
      {rh.dialog}
    </>
  );
}

describe('UX resilience: optimistic UI & graceful degradation', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('runOptimisticPaged applies frame-0 patch and rolls back verbatim on mutation error', async () => {
    const qc = new QueryClient();
    const key = ['explore', 'photos', { page: 1 }] as const;
    const initial = {
      items: [{ id: 'p1', liked: false, likes_count: 4 }],
      meta: { page: 1, per_page: 24, total: 1 },
    };
    qc.setQueryData(key, initial);

    let resolveFail!: (err: Error) => void;
    const mutate = () =>
      new Promise<void>((_res, rej) => {
        resolveFail = rej;
      });

    const pending = runOptimisticPaged<{ id: string; liked: boolean; likes_count: number }, void>(
      qc,
      ['explore', 'photos'],
      (prev) => ({
        ...prev,
        items: prev.items.map((it) =>
          it.id === 'p1' ? { ...it, liked: true, likes_count: it.likes_count + 1 } : it,
        ),
      }),
      mutate,
    );

    // Assert synchronous frame-0 update (before even a single microtask yields!)
    const optimistic = qc.getQueryData<typeof initial>(key);
    expect(optimistic?.items[0]).toEqual({ id: 'p1', liked: true, likes_count: 5 });

    resolveFail(new Error('network_down'));
    await expect(pending).rejects.toThrow('network_down');
    expect(qc.getQueryData(key)).toEqual(initial);
  });

  it('ThumbHashImage degrades from broken thumbnail to fallbackSrc, then clean ImageOff state', () => {
    render(
      <ThumbHashImage src="/i/broken-thumb.webp" fallbackSrc="/i/original.png" alt="Sunset" />,
    );
    const img = screen.getByAltText('Sunset') as HTMLImageElement;
    expect(img.getAttribute('src')).toBe('/i/broken-thumb.webp');

    // Thumbnail fails -> automatically falls back to original URL
    fireEvent.error(img);
    expect(img.getAttribute('src')).toBe('/i/original.png');

    // Original also fails -> clean accessible fallback surface instead of broken glyph
    fireEvent.error(img);
    expect(screen.getByRole('img', { name: 'Sunset' })).toBeTruthy();
  });

  it('OfflineBanner appears on offline event and triggers active query resync when back online', () => {
    const qc = new QueryClient();
    const invSpy = vi.spyOn(qc, 'invalidateQueries');
    render(
      <QueryClientProvider client={qc}>
        <OfflineBanner />
      </QueryClientProvider>,
    );
    expect(screen.queryByRole('status')).toBeNull();

    act(() => {
      window.dispatchEvent(new Event('offline'));
    });
    expect(screen.getByRole('status').textContent).toContain(i18n.t('common.offlineNotice'));

    act(() => {
      window.dispatchEvent(new Event('online'));
    });
    expect(screen.queryByRole('status')).toBeNull();
    expect(invSpy).toHaveBeenCalledWith({ refetchType: 'active' });
  });

  it('H03: logout error does not clear user cache or fake success', async () => {
    const qc = new QueryClient();
    const user = {
      id: 'u1',
      username: 'alice',
      email: 'alice@example.com',
      role: 'user' as const,
      status: 1,
      base_capacity: 1024,
      used_capacity: 0,
    };
    qc.setQueryData(CONFIGS_QUERY_KEY, { site: { title: 'OMI' }, user });
    const postSpy = vi
      .spyOn(api, 'post')
      .mockRejectedValueOnce(new ApiError('db unavailable', 500, 'INTERNAL'));

    render(
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          <UserAccountMenu user={user} items={[]} />
        </MemoryRouter>
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole('button'));
    fireEvent.click(screen.getByRole('menuitem', { name: i18n.t('common.logout') }));

    await waitFor(() => expect(postSpy).toHaveBeenCalledWith('/api/v2/logout'));
    const cached = qc.getQueryData<{ user: typeof user | null }>(CONFIGS_QUERY_KEY);
    expect(cached?.user?.username).toBe('alice');
  });

  it('M03: precheck network/5xx failure retries once with same Idempotency-Key and never falls through to XHR upload', async () => {
    const postSpy = vi.spyOn(api, 'post').mockRejectedValue(new Error('network timeout'));
    const xhrOpen = vi.fn();
    const origXhr = globalThis.XMLHttpRequest;
    class FakeXhr {
      open = xhrOpen;
      send = vi.fn();
      setRequestHeader = vi.fn();
      abort = vi.fn();
      upload = { onprogress: null };
    }
    vi.stubGlobal('XMLHttpRequest', FakeXhr);
    if (!globalThis.crypto?.subtle) {
      vi.stubGlobal('crypto', {
        subtle: { digest: vi.fn().mockResolvedValue(new Uint8Array(32).buffer) },
      });
    } else {
      vi.spyOn(globalThis.crypto.subtle, 'digest').mockResolvedValue(new Uint8Array(32).buffer);
    }

    try {
      render(<UploadQueueHarness />);
      fireEvent.click(screen.getByText('add'));
      fireEvent.click(screen.getByText('start'));

      await waitFor(() => expect(screen.getByTestId('st').textContent).toBe('error'));
      expect(xhrOpen).not.toHaveBeenCalled();
      expect(postSpy).toHaveBeenCalledTimes(2);
      const h1 = (postSpy.mock.calls[0]?.[2] as { headers?: Record<string, string> })?.headers?.[
        'Idempotency-Key'
      ];
      const h2 = (postSpy.mock.calls[1]?.[2] as { headers?: Record<string, string> })?.headers?.[
        'Idempotency-Key'
      ];
      expect(h1).toBeTruthy();
      expect(h1).toBe(h2);
    } finally {
      vi.stubGlobal('XMLHttpRequest', origXhr);
    }
  });

  it('useRehandle keeps modal open and preserves selection on error, then closes on success', async () => {
    const onDone = vi.fn();
    vi.spyOn(api, 'get').mockResolvedValue([
      { id: 'd1', name: 'Vips', provider: 'vips', is_default: true },
    ]);
    vi.spyOn(api, 'post')
      .mockRejectedValueOnce(new ApiError('server error', 500, 'ERR'))
      .mockResolvedValueOnce({ job_id: 'j1', status: 'completed', total: 1 });

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <RehandleHarness onDone={onDone} />
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByText('open-rh'));
    const title = i18n.t('rehandle.selectDriverTitle');
    const startLabel = i18n.t('rehandle.startBtn');
    await waitFor(() => expect(screen.getByText(title)).toBeTruthy());
    await waitFor(() =>
      expect(
        (screen.getByText(startLabel).closest('button') as HTMLButtonElement | null)?.disabled,
      ).toBe(false),
    );

    const submitBtn = screen.getByText(startLabel).closest('button');
    expect(submitBtn).not.toBeNull();
    if (submitBtn) fireEvent.click(submitBtn);
    await waitFor(() => expect(api.post).toHaveBeenCalledTimes(1));
    expect(onDone).not.toHaveBeenCalled();
    expect(screen.queryByText(title)).not.toBeNull();

    if (submitBtn) fireEvent.click(submitBtn);
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByText(title)).toBeNull());
  });

  it('ResourceDataTable clears selected row IDs when changing pages', async () => {
    const origFetch = globalThis.fetch;
    globalThis.fetch = vi.fn((input: string | URL | Request) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      const page = new URL(url, 'http://localhost').searchParams.get('page') === '2' ? 2 : 1;
      const items = page === 2 ? [{ id: 'row-b', name: 'Beta' }] : [{ id: 'row-a', name: 'Alpha' }];
      return Promise.resolve(
        new Response(
          JSON.stringify({
            status: 'success',
            message: 'ok',
            data: items,
            meta: { page, per_page: 20, total: 40 },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        ),
      );
    });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      render(
        <QueryClientProvider client={qc}>
          <ResourceDataTable<{ id: string; name: string }>
            queryKey={['test', 'rows']}
            endpoint="/api/v2/test/rows"
            columns={[{ accessorKey: 'name', header: 'Name', cell: (r) => r.name }]}
            getRowId={(r) => r.id}
            enableRowSelection
            batchActions={[{ id: 'del', label: 'Delete Selected', onExecute: vi.fn() }]}
          />
        </QueryClientProvider>,
      );
      await waitFor(() => expect(screen.getByText('Alpha')).toBeTruthy());
      const boxes = screen.getAllByRole('checkbox');
      const rowBox = boxes[1];
      expect(rowBox).toBeDefined();
      if (rowBox) fireEvent.click(rowBox);
      await waitFor(() => expect(screen.getByText('Delete Selected')).toBeTruthy());

      fireEvent.click(screen.getByRole('button', { name: i18n.t('common.nextPage') }));
      await waitFor(() => expect(screen.getByText('Beta')).toBeTruthy());
      await waitFor(() => expect(screen.queryByText('Delete Selected')).toBeNull());
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  it('parseSiteConfigs matches SiteConfigsSchema across valid and malformed payloads', () => {
    const cases: unknown[] = [
      { installed: false },
      { installed: true, user: null, extra_unknown: 42 },
      {
        installed: true,
        site: { name: 'OMI' },
        appearance: { admin_style: 'comfortable', default_color_mode: 'dark', footer_text: '' },
        theme: { id: 't1', payload: { css_vars: {} } },
        auth: { allow_register: true },
        oauth_providers: [{ id: 'p1', name: 'GitHub', provider: 'github', icon_url: '/g.svg' }],
        user: {
          id: 'u1',
          username: 'alice',
          role: 'admin',
          email: null,
          phone: null,
          nickname: 'A',
          used_capacity: 0,
          total_capacity: 1024,
        },
      },
      { installed: true, appearance: { admin_style: 'compact', default_color_mode: 'system' } },
      {
        installed: true,
        appearance: {
          admin_style: 'comfortable',
          default_color_mode: 'dark',
          footer_text: 'OMI',
          footer_config: {
            layout: 'columns',
            description: 'Archive',
            columns: [{ title: 'Products', links: [{ label: 'Upload', href: '/upload' }] }],
            contacts: [{ icon: 'mail', label: 'Email', value: 'a@b.com', href: 'mailto:a@b.com' }],
            qr_mode: 'auto_site',
            qr_title: 'Scan',
          },
        },
      },
      null,
      [],
      'str',
      {},
      { installed: 'true' },
      { installed: true, site: [] },
      { installed: true, theme: null },
      { installed: true, auth: 123 },
      { installed: true, appearance: [] },
      { installed: true, appearance: { admin_style: 'default' } },
      { installed: true, appearance: { default_color_mode: 'auto' } },
      { installed: true, appearance: { footer_text: 9 } },
      { installed: true, oauth_providers: {} },
      { installed: true, oauth_providers: [{ id: '', name: 'X', provider: 'x' }] },
      { installed: true, oauth_providers: [{ id: '1', name: 'X', provider: 'x', icon_url: 5 }] },
      { installed: true, user: [] },
      { installed: true, user: { id: '', username: 'a', role: 'user' } },
      { installed: true, user: { id: 'u1', username: 'a', role: 'superadmin' } },
      { installed: true, user: { id: 'u1', username: 'a', role: 'user', email: 42 } },
      {
        installed: true,
        user: { id: 'u1', username: 'a', role: 'user', used_capacity: Number.NaN },
      },
      {
        installed: true,
        user: { id: 'u1', username: 'a', role: 'user', total_capacity: Number.POSITIVE_INFINITY },
      },
    ];
    for (const c of cases) {
      const zodOk = SiteConfigsSchema.safeParse(c).success;
      let fnOk = false;
      try {
        const parsed = parseSiteConfigs(c);
        expect(parsed).toEqual(c);
        fnOk = true;
      } catch {
        fnOk = false;
      }
      expect(fnOk, JSON.stringify(c)).toBe(zodOk);
    }
  });
});
