import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes, useLocation } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SchemaForm } from '@/components/schema-form/SchemaForm';
import { RequireAdmin, RequireAuth, RequireGuest } from '@/components/shell/chrome';
import { CONFIGS_QUERY_KEY, useApiMutation } from '@/components/shell/queries';
import * as K from '@/components/ui/kit';
import { useUploadQueue } from '@/components/uploader/upload-queue';
import type { CurrentUser, SchemaField } from '@/lib/api';
import { i18n } from '@/lib/i18n';
import type { PhotoItem } from '@/lib/types';

const LoginProbe = () => {
  const loc = useLocation();
  return <div data-testid="login-page">{(loc.state as { from?: string } | null)?.from ?? ''}</div>;
};

describe('RBAC route guards & payment gateway XSS hardening', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('redirects guests to /login preserving state.from, blocks non-admin from /admin, and allows admin', () => {
    const renderRoutes = (entry: string, user: CurrentUser | null) => {
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      qc.setQueryData(CONFIGS_QUERY_KEY, { installed: true, user });
      return render(
        <QueryClientProvider client={qc}>
          <MemoryRouter initialEntries={[entry]}>
            <Routes>
              <Route path="/" element={<div data-testid="home-page">home</div>} />
              <Route path="/login" element={<LoginProbe />} />
              <Route
                path="/guest"
                element={
                  <RequireGuest>
                    <div data-testid="guest-only">guest</div>
                  </RequireGuest>
                }
              />
              <Route
                path="/user/photos"
                element={
                  <RequireAuth>
                    <div data-testid="user-photos">photos</div>
                  </RequireAuth>
                }
              />
              <Route
                path="/admin"
                element={
                  <RequireAdmin>
                    <div data-testid="admin-secret">secret</div>
                  </RequireAdmin>
                }
              />
            </Routes>
          </MemoryRouter>
        </QueryClientProvider>,
      );
    };

    // 1. Unauthenticated visitor -> redirected to /login with preserved from path
    renderRoutes('/user/photos?page=2', null);
    expect(screen.getByTestId('login-page').textContent).toBe('/user/photos?page=2');
    cleanup();

    // 2. Regular user -> blocked from /admin with 403 alert, redirected away from RequireGuest
    const regularUser: CurrentUser = { id: 'u1', username: 'alice', role: 'user' };
    renderRoutes('/admin', regularUser);
    expect(screen.queryByTestId('admin-secret')).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain(i18n.t('auth.forbiddenTitle'));
    cleanup();

    renderRoutes('/guest', regularUser);
    expect(screen.getByTestId('home-page')).toBeTruthy();
    cleanup();

    // 3. Admin -> renders /admin children
    renderRoutes('/admin', { id: 'a1', username: 'root', role: 'admin' });
    expect(screen.getByTestId('admin-secret')).toBeTruthy();
  });

  it('blocks unsafe gateway form_html actions and submits sanitized https hidden inputs only', async () => {
    const { submitGatewayFormHtml } = await import('@/features/portal/user-helpers');
    const submitSpy = vi.spyOn(HTMLFormElement.prototype, 'submit').mockImplementation(() => {});
    for (const bad of [
      '<form action="javascript:alert(1)"><input name="x" value="1"></form>',
      '<form action="//evil.com/steal"><input name="x" value="1"></form>',
      '<div>no form at all</div>',
    ]) {
      expect(submitGatewayFormHtml(bad)).toBe(false);
    }
    expect(submitSpy).not.toHaveBeenCalled();

    let captured: HTMLFormElement | null = null;
    submitSpy.mockImplementation(function (this: HTMLFormElement) {
      captured = this;
    });
    const ok = submitGatewayFormHtml(
      '<form method="post" action="https://pay.example.com/checkout"><input name="trade_no" value="T123"><script>window.__xss=1</script></form>',
    );
    expect(ok).toBe(true);
    expect((window as unknown as { __xss?: number }).__xss).toBeUndefined();
    expect(captured).not.toBeNull();
    expect((captured as unknown as HTMLFormElement).action).toBe(
      'https://pay.example.com/checkout',
    );
    const inp = (captured as unknown as HTMLFormElement).querySelector(
      'input[name="trade_no"]',
    ) as HTMLInputElement | null;
    expect([inp?.type, inp?.value]).toEqual(['hidden', 'T123']);
  });
});

class FakeXHR {
  static instances: FakeXHR[] = [];
  static handler: (xhr: FakeXHR) => void = () => {};
  method = '';
  url = '';
  headers: Record<string, string> = {};
  withCredentials = false;
  status = 200;
  statusText = 'OK';
  responseText = '';
  aborted = false;
  upload = { onprogress: null as ((e: { loaded: number; total: number }) => void) | null };
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onabort: (() => void) | null = null;
  onloadend: (() => void) | null = null;
  constructor() {
    FakeXHR.instances.push(this);
  }
  open(m: string, u: string) {
    this.method = m;
    this.url = u;
  }
  setRequestHeader(k: string, v: string) {
    this.headers[k] = v;
  }
  abort() {
    this.aborted = true;
    this.onabort?.();
    this.onloadend?.();
  }
  send() {
    FakeXHR.handler(this);
  }
}

const SAMPLE_PHOTO: PhotoItem = {
  id: 'ph-1',
  short_key: 'abc123',
  url: '/i/abc123.png',
  original_name: 'a.png',
  mime_type: 'image/png',
  ext: 'png',
  size_bytes: 128,
  width: 64,
  height: 64,
  visibility: 'public',
  created_at: '2026-12-12T00:00:00Z',
};

function QueueHarness({
  onDone,
  onRef,
}: {
  onDone: (photo: PhotoItem, instantHit: boolean) => void;
  onRef: (q: ReturnType<typeof useUploadQueue>) => void;
}) {
  onRef(useUploadQueue({ opts: { visibility: 'public' }, conc: 2, onDone }));
  return null;
}

describe('useUploadQueue behavioral flows (precheck, fatal abort, retry, cancel)', () => {
  const origFetch = globalThis.fetch;
  const origXHR = globalThis.XMLHttpRequest;
  const origCreateObj = URL.createObjectURL;
  const origRevokeObj = URL.revokeObjectURL;

  beforeEach(() => {
    FakeXHR.instances = [];
    globalThis.XMLHttpRequest = FakeXHR as unknown as typeof XMLHttpRequest;
    URL.createObjectURL = vi.fn(() => 'blob:mock-preview');
    URL.revokeObjectURL = vi.fn();
  });
  afterEach(() => {
    cleanup();
    globalThis.fetch = origFetch;
    globalThis.XMLHttpRequest = origXHR;
    URL.createObjectURL = origCreateObj;
    URL.revokeObjectURL = origRevokeObj;
    vi.restoreAllMocks();
  });

  function mountQueue(onDone = vi.fn()) {
    let apiRef!: ReturnType<typeof useUploadQueue>;
    render(
      <QueueHarness
        onDone={onDone}
        onRef={(q) => {
          apiRef = q;
        }}
      />,
    );
    return { get: () => apiRef, onDone };
  }

  it('completes instantly on SHA-256 precheck hit without opening XHR', async () => {
    globalThis.fetch = vi
      .fn()
      .mockResolvedValue(
        new Response(
          JSON.stringify({ status: 'success', data: { hit: true, photo: SAMPLE_PHOTO } }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        ),
      );
    const { get, onDone } = mountQueue();
    act(() => get().addFiles([new File(['pngdata'], 'a.png', { type: 'image/png' })]));
    act(() => get().start(null));
    await waitFor(() => expect(get().queue[0]?.status).toBe('completed'));
    expect(get().queue[0]?.instantHit).toBe(true);
    expect(FakeXHR.instances).toHaveLength(0);
    expect(onDone).toHaveBeenCalledWith(SAMPLE_PHOTO, true);
  });

  it('aborts on fatal 413 precheck without falling back to XHR', async () => {
    globalThis.fetch = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ status: 'error', code: 'QUOTA', message: 'Quota exceeded' }), {
        status: 413,
        headers: { 'Content-Type': 'application/json' },
      }),
    );
    const { get } = mountQueue();
    act(() => get().addFiles([new File(['big'], 'big.png', { type: 'image/png' })]));
    act(() => get().start(null));
    await waitFor(() => expect(get().queue[0]?.status).toBe('error'));
    expect(get().queue[0]?.error).toContain('Quota exceeded');
    expect(FakeXHR.instances).toHaveLength(0);
  });

  it('proceeds to XHR only on explicit precheck miss, fails, then recovers on manual retry', async () => {
    globalThis.fetch = vi.fn().mockImplementation(
      async () =>
        new Response(JSON.stringify({ status: 'success', data: { hit: false } }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        }),
    );
    let attempt = 0;
    FakeXHR.handler = (xhr) => {
      attempt += 1;
      if (attempt === 1) {
        xhr.status = 500;
        xhr.responseText = JSON.stringify({ message: 'Transient storage error' });
      } else {
        xhr.status = 200;
        xhr.responseText = JSON.stringify({ status: 'success', data: SAMPLE_PHOTO });
      }
      queueMicrotask(() => {
        xhr.onload?.();
        xhr.onloadend?.();
      });
    };
    const { get, onDone } = mountQueue();
    act(() => get().addFiles([new File(['img'], 'retry.png', { type: 'image/png' })]));
    act(() => get().start(null));
    await waitFor(() => expect(get().queue[0]?.status).toBe('error'));
    expect(get().queue[0]?.error).toContain('Transient storage error');

    act(() => get().start(null));
    await waitFor(() => expect(get().queue[0]?.status).toBe('completed'));
    expect(get().queue[0]?.instantHit).toBe(false);
    expect(onDone).toHaveBeenCalledWith(SAMPLE_PHOTO, false);
  });

  it('cancels an in-flight XHR upload cleanly', async () => {
    globalThis.fetch = vi.fn().mockImplementation(
      async () =>
        new Response(JSON.stringify({ status: 'success', data: { hit: false } }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        }),
    );
    FakeXHR.handler = () => {
      /* hold open until aborted */
    };
    const { get } = mountQueue();
    act(() => get().addFiles([new File(['img'], 'slow.png', { type: 'image/png' })]));
    act(() => get().start(null));
    await waitFor(() => expect(FakeXHR.instances).toHaveLength(1));
    act(() => get().cancel(get().queue[0]?.id ?? ''));
    expect(FakeXHR.instances[0]?.aborted).toBe(true);
    expect(get().queue[0]?.status).toBe('cancelled');
  });

  it('attaches async 96px thumbnail without revoking the active blob URL under React 19 batching', async () => {
    const origBitmap = (globalThis as { createImageBitmap?: typeof createImageBitmap })
      .createImageBitmap;
    const origGetCtx = HTMLCanvasElement.prototype.getContext;
    const origToBlob = HTMLCanvasElement.prototype.toBlob;
    const closeSpy = vi.fn();
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn(async () => ({
      width: 96,
      height: 64,
      close: closeSpy,
    }));
    HTMLCanvasElement.prototype.getContext = vi.fn(
      () => ({ drawImage: vi.fn() }) as unknown as CanvasRenderingContext2D,
    ) as unknown as typeof HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.toBlob = vi.fn((cb: BlobCallback) =>
      cb(new Blob(['webp'], { type: 'image/webp' })),
    );
    URL.createObjectURL = vi.fn(() => 'blob:thumb-96');
    const revokeSpy = vi.fn();
    URL.revokeObjectURL = revokeSpy;
    try {
      const { get } = mountQueue();
      act(() => get().addFiles([new File(['raw'], 'cam.jpg', { type: 'image/jpeg' })]));
      await waitFor(() => expect(get().queue[0]?.previewUrl).toBe('blob:thumb-96'));
      expect(closeSpy).toHaveBeenCalledTimes(1);
      expect(revokeSpy).not.toHaveBeenCalledWith('blob:thumb-96');
    } finally {
      if (origBitmap === undefined)
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      else
        (globalThis as { createImageBitmap?: typeof createImageBitmap }).createImageBitmap =
          origBitmap;
      HTMLCanvasElement.prototype.getContext = origGetCtx;
      HTMLCanvasElement.prototype.toBlob = origToBlob;
    }
  });
});

function MutHarness({ onRef }: { onRef: (m: ReturnType<typeof useApiMutation>) => void }) {
  onRef(useApiMutation(['demo']));
  return null;
}

describe('SchemaForm validation, useApiMutation & native kit a11y interactions', () => {
  const origFetch = globalThis.fetch;
  afterEach(() => {
    cleanup();
    globalThis.fetch = origFetch;
    vi.restoreAllMocks();
  });

  it('validates required/JSON fields, supports filterField, preserves edits across field re-renders, and emits parsed JSON', async () => {
    const fields: SchemaField[] = [
      { name: 'api_key', label: 'API Key', type: 'password', required: true },
      { name: 'extra', label: 'Extra JSON', type: 'json' },
      {
        name: 'watermark_type',
        label: 'Watermark Type',
        type: 'select',
        default: 'none',
        options: [
          { label: 'None', value: 'none' },
          { label: 'Text', value: 'text' },
          { label: 'Image', value: 'image' },
        ],
      },
      { name: 'watermark_text', label: 'Watermark Text', type: 'text' },
      { name: 'watermark_image_base64', label: 'Watermark Image', type: 'text' },
    ];
    const filterField = (f: SchemaField, vals: Record<string, unknown>) => {
      const wm = String(vals.watermark_type ?? 'none');
      return (
        !f.name.startsWith('watermark_') ||
        f.name === 'watermark_type' ||
        (wm === 'text' && f.name !== 'watermark_image_base64') ||
        (wm === 'image' && f.name !== 'watermark_text')
      );
    };
    const onSubmit = vi.fn();
    const { rerender } = render(
      <SchemaForm fields={fields} filterField={filterField} onSubmit={onSubmit} />,
    );

    // Initially watermark sub-fields are hidden
    expect(document.querySelector('#schema-field-watermark_text')).toBeNull();
    expect(document.querySelector('#schema-field-watermark_image_base64')).toBeNull();

    // Native <select> combobox chooses 'text'
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'text' } });
    expect(document.querySelector('#schema-field-watermark_text')).not.toBeNull();
    expect(document.querySelector('#schema-field-watermark_image_base64')).toBeNull();

    // Missing required api_key + invalid JSON blocks submit
    fireEvent.change(document.querySelector('#schema-field-extra') as HTMLTextAreaElement, {
      target: { value: '{broken' },
    });
    fireEvent.click(screen.getByRole('button', { name: i18n.t('common.save') }));
    expect(onSubmit).not.toHaveBeenCalled();

    // Re-rendering with re-localized fields array reference must NOT wipe unsaved user edits
    fireEvent.change(document.querySelector('#schema-field-api_key') as HTMLInputElement, {
      target: { value: 'sk-test-123' },
    });
    rerender(
      <SchemaForm
        fields={fields.map((f) => ({ ...f, label: `${f.label} (zh)` }))}
        filterField={filterField}
        onSubmit={onSubmit}
      />,
    );
    expect((document.querySelector('#schema-field-api_key') as HTMLInputElement).value).toBe(
      'sk-test-123',
    );

    // Valid values submit parsed JSON
    fireEvent.change(document.querySelector('#schema-field-extra') as HTMLTextAreaElement, {
      target: { value: '{"quality":90}' },
    });
    fireEvent.click(screen.getByRole('button', { name: i18n.t('common.save') }));
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({
          api_key: 'sk-test-123',
          extra: { quality: 90 },
          watermark_type: 'text',
        }),
      ),
    );
  });

  it('closes native <dialog> Modal on cancel event (Escape) and backdrop click only', () => {
    const onOpenChange = vi.fn();
    render(
      <K.Modal open onOpenChange={onOpenChange} title="Confirm">
        <p data-testid="modal-body">Body</p>
      </K.Modal>,
    );
    const dlg = screen.getByRole('dialog');
    expect(dlg.tagName).toBe('DIALOG');
    expect(dlg.hasAttribute('open')).toBe(true);

    // Clicking modal content does not close
    fireEvent.click(screen.getByTestId('modal-body'));
    expect(onOpenChange).not.toHaveBeenCalled();

    // Native cancel event (Escape) closes modal
    const cancelEv = new Event('cancel', { cancelable: true });
    fireEvent(dlg, cancelEv);
    expect(onOpenChange).toHaveBeenCalledWith(false);
    expect(cancelEv.defaultPrevented).toBe(true);

    // Backdrop click on <dialog> target itself closes modal
    onOpenChange.mockClear();
    fireEvent.click(dlg);
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it('gives SegSwitch native radio semantics and Menu native popover + Link items', () => {
    const onSeg = vi.fn();
    render(
      <MemoryRouter>
        <K.SegSwitch
          aria-label="View mode"
          value="grid"
          onChange={onSeg}
          items={[
            ['grid', 'Grid'],
            ['masonry', 'Masonry'],
          ]}
        />
        <K.Menu
          trigger={(tp) => (
            <K.Button {...tp} variant="outline">
              Open menu
            </K.Button>
          )}
          items={[{ label: 'Shares', href: '/shares' }]}
        />
      </MemoryRouter>,
    );
    expect(screen.getByRole('radiogroup', { name: 'View mode' })).toBeTruthy();
    const masonry = screen.getByRole('radio', { name: 'Masonry' });
    fireEvent.click(masonry);
    expect(onSeg).toHaveBeenCalledWith('masonry');

    expect(screen.queryByRole('menu')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Open menu' }));
    const linkItem = screen.getByRole('menuitem', { name: 'Shares' });
    expect(linkItem.tagName).toBe('A');
    expect(linkItem.getAttribute('href')).toBe('/shares');
  });

  it('useApiMutation rejects on HTTP failure so callers never wipe unsaved drafts', async () => {
    globalThis.fetch = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ status: 'error', code: 'VALIDATION', message: 'Bad input' }), {
        status: 422,
        headers: { 'Content-Type': 'application/json' },
      }),
    );
    const qc = new QueryClient();
    let mut!: ReturnType<typeof useApiMutation>;
    render(
      <QueryClientProvider client={qc}>
        <MutHarness
          onRef={(m) => {
            mut = m;
          }}
        />
      </QueryClientProvider>,
    );
    const wiped = vi.fn();
    await expect(
      mut.post('/api/v2/user/tickets', { subject: 'x' }).then(wiped),
    ).rejects.toMatchObject({ httpStatus: 422, code: 'VALIDATION' });
    expect(wiped).not.toHaveBeenCalled();
  });

  it('blocks unsafe RowMenuItem href schemes while allowing safe internal/external links', () => {
    const { container } = render(
      <MemoryRouter>
        <K.Menu
          trigger={(tp) => (
            <K.Button {...tp} variant="outline">
              Safety menu
            </K.Button>
          )}
          items={[
            { label: 'Evil JS', href: 'javascript:alert(1)' },
            { label: 'Evil Space', href: '  JaVaScRiPt:void(0) ' },
            { label: 'Evil Data', href: 'data:text/html,<script>' },
            { label: 'Evil Proto', href: '//evil.com' },
            { label: 'Portal', href: '/', external: true },
            { label: 'Docs', href: 'https://example.com', external: true },
          ]}
        />
      </MemoryRouter>,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Safety menu' }));
    expect(screen.queryByRole('menuitem', { name: /Evil/ })).toBeNull();
    expect(container.querySelector('a[href*="javascript:"]')).toBeNull();
    const portal = screen.getByRole('menuitem', { name: 'Portal' });
    expect([
      portal.getAttribute('href'),
      portal.getAttribute('target'),
      portal.getAttribute('rel'),
    ]).toEqual(['/', '_blank', 'noopener noreferrer']);
    const docs = screen.getByRole('menuitem', { name: 'Docs' });
    expect(docs.getAttribute('href')).toBe('https://example.com');
  });

  it('strips hidden fields filtered out by SchemaForm filterField on submit', async () => {
    const onSubmit = vi.fn();
    const fields: SchemaField[] = [
      {
        name: 'mode',
        label: 'Mode',
        type: 'select',
        options: [
          { value: 'off', label: 'Off' },
          { value: 'on', label: 'On' },
        ],
      },
      { name: 'secret', label: 'Secret', type: 'text', required: true },
    ];
    const { container } = render(
      <SchemaForm
        fields={fields}
        initialValues={{ mode: 'off', secret: 'leaked-token' }}
        filterField={(f, vals) => f.name !== 'secret' || vals.mode === 'on'}
        onSubmit={onSubmit}
      />,
    );
    const form = container.querySelector('form');
    expect(form).not.toBeNull();
    if (form) fireEvent.submit(form);
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    expect(onSubmit).toHaveBeenCalledWith({ mode: 'off' });
    expect(Object.hasOwn(onSubmit.mock.calls[0]?.[0] ?? {}, 'secret')).toBe(false);
  });
});
