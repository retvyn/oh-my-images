import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type * as React from 'react';
import { I18nextProvider } from 'react-i18next';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { FieldControl } from '@/components/forms';
import { CapabilityWidget } from '@/components/home-vercel-widgets';
import { PhotoCardGrid } from '@/components/media';
import { PhotoViewer } from '@/components/photo-viewer/PhotoViewer';
import { Toaster } from '@/components/ui/kit-overlay';
import { ImageEditorDialog } from '@/components/uploader/ImageEditorDialog';
import { UploadWorkbench } from '@/components/uploader/UploadWorkbench';
import type { OmiAndroidBridge } from '@/lib/android-bridge';
import { i18n } from '@/lib/i18n';
import type { PhotoItem } from '@/lib/types';
import { useToastStore } from '@/stores/toast-store';

function makePhoto(overrides: Partial<PhotoItem> = {}): PhotoItem {
  return {
    id: 'p1',
    short_key: 'abc123',
    original_name: 'sunset.png',
    title: 'Sunset',
    description: 'Golden hour',
    mime_type: 'image/png',
    ext: 'png',
    size_bytes: 2048,
    width: 1200,
    height: 800,
    visibility: 'public',
    url: '/i/abc123.png',
    thumbnail_url: '/i/abc123_thumb.webp',
    created_at: '2026-01-01T00:00:00Z',
    tags: ['nature'],
    ...overrides,
  };
}

function renderWithProviders(ui: React.ReactElement) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return render(
    <I18nextProvider i18n={i18n}>
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          {ui}
          <Toaster />
        </MemoryRouter>
      </QueryClientProvider>
    </I18nextProvider>,
  );
}

describe('M2b shared interactive components (mobile & tablet parity)', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    useToastStore.setState({ toasts: [] });
    delete window.__OMI_ANDROID__;
  });

  it('PhotoViewer supports horizontal pointer swipe prev/next, Android bridge share, and overlay scroll lock', async () => {
    await i18n.changeLanguage('en-US');
    const setOverlayOpen = vi.fn();
    const shareText = vi.fn().mockReturnValue(true);
    const bridge: OmiAndroidBridge = {
      isAndroidApp: () => true,
      getAppVersion: () => '1.0.0',
      copyText: () => true,
      shareText,
      openServerSettings: () => {},
      setOverlayOpen,
    };
    window.__OMI_ANDROID__ = bridge;

    const onPrev = vi.fn();
    const onNext = vi.fn();
    const photo = makePhoto();
    const { container, unmount } = renderWithProviders(
      <PhotoViewer
        photo={photo}
        open
        readOnly
        hasPrev
        hasNext
        onPrev={onPrev}
        onNext={onNext}
        onOpenChange={() => {}}
      />,
    );

    expect(setOverlayOpen).toHaveBeenCalledWith(true);

    const stage = container.querySelector('[data-photo-stage="true"]') as HTMLElement | null;
    expect(stage).not.toBeNull();
    if (stage) {
      // Swipe left -> Next
      fireEvent.pointerDown(stage, { pointerId: 1, clientX: 240, clientY: 120 });
      fireEvent.pointerUp(stage, { pointerId: 1, clientX: 140, clientY: 125 });
      expect(onNext).toHaveBeenCalledTimes(1);

      // Swipe right -> Prev
      fireEvent.pointerDown(stage, { pointerId: 2, clientX: 100, clientY: 120 });
      fireEvent.pointerUp(stage, { pointerId: 2, clientX: 200, clientY: 118 });
      expect(onPrev).toHaveBeenCalledTimes(1);

      // Vertical scroll gesture -> no navigation
      fireEvent.pointerDown(stage, { pointerId: 3, clientX: 150, clientY: 100 });
      fireEvent.pointerUp(stage, { pointerId: 3, clientX: 165, clientY: 220 });
      expect(onNext).toHaveBeenCalledTimes(1);
      expect(onPrev).toHaveBeenCalledTimes(1);
    }

    // Touch targets & scrollable layout classes
    const prevBtn = screen.getByRole('button', { name: i18n.t('viewer.prevPhoto') });
    expect(prevBtn.className).toContain('min-h-11');

    // Share via Android bridge
    fireEvent.click(screen.getByRole('button', { name: i18n.t('viewer.sharePhoto') }));
    await waitFor(() =>
      expect(shareText).toHaveBeenCalledWith('Sunset', expect.stringContaining('/i/abc123.png')),
    );
    await waitFor(() => expect(screen.getByText(i18n.t('viewer.shareSuccess'))).toBeTruthy());

    // Fallback to navigator.share when not in Android app
    delete window.__OMI_ANDROID__;
    const origShare = navigator.share;
    const navShare = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'share', { configurable: true, value: navShare });
    try {
      fireEvent.click(screen.getByRole('button', { name: i18n.t('viewer.sharePhoto') }));
      await waitFor(() =>
        expect(navShare).toHaveBeenCalledWith({
          title: 'Sunset',
          url: expect.stringContaining('/i/abc123.png'),
        }),
      );
    } finally {
      Object.defineProperty(navigator, 'share', { configurable: true, value: origShare });
    }

    window.__OMI_ANDROID__ = bridge;
    unmount();
    expect(setOverlayOpen).toHaveBeenCalledWith(false);
  });

  it('ImageEditorDialog drags crop region via pointer events, syncs numeric inputs, and resets crop', async () => {
    await i18n.changeLanguage('en-US');
    const origCreateObjectURL = URL.createObjectURL;
    const origRevokeObjectURL = URL.revokeObjectURL;
    URL.createObjectURL = vi.fn(() => 'blob:mock-preview');
    URL.revokeObjectURL = vi.fn();

    const setOverlayOpen = vi.fn();
    window.__OMI_ANDROID__ = {
      isAndroidApp: () => true,
      getAppVersion: () => '1.0.0',
      copyText: () => true,
      shareText: () => true,
      openServerSettings: () => {},
      setOverlayOpen,
    };

    try {
      const file = new File([new Uint8Array([1, 2, 3])], 'sample.png', { type: 'image/png' });
      const { container, unmount } = renderWithProviders(
        <ImageEditorDialog file={file} onClose={vi.fn()} onApply={vi.fn()} />,
      );

      expect(setOverlayOpen).toHaveBeenCalledWith(true);
      expect(screen.getByText(i18n.t('uploader.editor.dragCropHint'))).toBeTruthy();

      const img = container.querySelector('img[alt="sample.png"]') as HTMLImageElement;
      Object.defineProperty(img, 'naturalWidth', { configurable: true, value: 800 });
      Object.defineProperty(img, 'naturalHeight', { configurable: true, value: 600 });
      fireEvent.load(img);

      // Set Width % to 50 and Height % to 50 so crop can move
      const widthInput = screen.getByLabelText(
        i18n.t('uploader.editor.cropWidth'),
      ) as HTMLInputElement;
      const heightInput = screen.getByLabelText(
        i18n.t('uploader.editor.cropHeight'),
      ) as HTMLInputElement;
      const xInput = screen.getByLabelText(i18n.t('uploader.editor.cropX')) as HTMLInputElement;
      const yInput = screen.getByLabelText(i18n.t('uploader.editor.cropY')) as HTMLInputElement;

      fireEvent.change(widthInput, { target: { value: '50' } });
      fireEvent.change(heightInput, { target: { value: '50' } });
      expect(xInput.value).toBe('0');
      expect(yInput.value).toBe('0');

      const cropRegion = container.querySelector('[data-crop-region="true"]') as HTMLElement;
      expect(cropRegion).not.toBeNull();
      // Preview box dimensions for 800x600 with max 440x288: scale = 288/600 = 0.48 -> boxW = 384, boxH = 288
      fireEvent.pointerDown(cropRegion, { pointerId: 1, clientX: 0, clientY: 0 });
      fireEvent.pointerMove(cropRegion, { pointerId: 1, clientX: 77, clientY: 58 });
      fireEvent.pointerUp(cropRegion, { pointerId: 1, clientX: 77, clientY: 58 });

      expect(Number(xInput.value)).toBeGreaterThan(0);
      expect(Number(yInput.value)).toBeGreaterThan(0);

      // Reset crop restores 0, 0, 100, 100
      const resetBtn = screen.getByRole('button', { name: i18n.t('uploader.editor.resetCrop') });
      fireEvent.click(resetBtn);
      expect(xInput.value).toBe('0');
      expect(yInput.value).toBe('0');
      expect(widthInput.value).toBe('100');
      expect(heightInput.value).toBe('100');

      unmount();
      expect(setOverlayOpen).toHaveBeenCalledWith(false);
    } finally {
      URL.createObjectURL = origCreateObjectURL;
      URL.revokeObjectURL = origRevokeObjectURL;
    }
  });

  it('TagsInput provides an explicit touch + button that adds tags when draft is non-empty', async () => {
    await i18n.changeLanguage('en-US');
    const onChange = vi.fn();
    renderWithProviders(<FieldControl type="tags" value={['sky']} onChange={onChange} />);

    const addBtn = screen.getByRole('button', {
      name: i18n.t('viewer.addTagBtn'),
    }) as HTMLButtonElement;
    expect(addBtn.disabled).toBe(true);

    const input = screen.getByRole('textbox');
    fireEvent.change(input, { target: { value: 'mountain' } });
    expect(addBtn.disabled).toBe(false);

    fireEvent.click(addBtn);
    expect(onChange).toHaveBeenCalledWith(['sky', 'mountain']);
  });

  it('ResourceDataTable mounts only mobile cards on < 768px and only <table> on >= 768px', async () => {
    await i18n.changeLanguage('en-US');
    const origFetch = globalThis.fetch;
    const origMatchMedia = window.matchMedia;
    let isDesktop = false;
    const listeners = new Set<() => void>();

    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      value: vi.fn((query: string) => ({
        matches: query === '(min-width: 768px)' ? isDesktop : false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: (_ev: string, cb: () => void) => listeners.add(cb),
        removeEventListener: (_ev: string, cb: () => void) => listeners.delete(cb),
        dispatchEvent: vi.fn(),
      })),
    });

    globalThis.fetch = vi.fn(() =>
      Promise.resolve(
        new Response(
          JSON.stringify({
            status: 'success',
            message: 'ok',
            data: [{ id: 'r1', name: 'Row Alpha', role: 'Admin' }],
            meta: { page: 1, per_page: 20, total: 1 },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        ),
      ),
    );

    try {
      const { container } = renderWithProviders(
        <ResourceDataTable<{ id: string; name: string; role: string }>
          queryKey={['test', 'responsive']}
          endpoint="/api/v1/test/responsive"
          columns={[
            { accessorKey: 'name', header: 'Name', cell: (r) => r.name },
            { accessorKey: 'role', header: 'Role', cell: (r) => r.role },
          ]}
          getRowId={(r) => r.id}
          enableRowSelection
          batchActions={[{ id: 'del', label: 'Delete', onExecute: vi.fn() }]}
        />,
      );

      await waitFor(() => expect(screen.getByText('Row Alpha')).toBeTruthy());
      expect(container.querySelector('table')).toBeNull();
      expect(screen.getAllByText('Row Alpha')).toHaveLength(1);
      expect(screen.getByText('Name')).toBeTruthy();
      expect(screen.getByText('Role')).toBeTruthy();
      expect(screen.getAllByRole('checkbox').length).toBe(2);

      // Switch to desktop >= 768px
      act(() => {
        isDesktop = true;
        for (const cb of listeners) cb();
      });

      await waitFor(() => expect(container.querySelector('table')).not.toBeNull());
      expect(screen.getAllByText('Row Alpha')).toHaveLength(1);
    } finally {
      globalThis.fetch = origFetch;
      Object.defineProperty(window, 'matchMedia', { configurable: true, value: origMatchMedia });
    }
  });

  it('UploadWorkbench renders Camera input and handles clipboard NotAllowedError gracefully', async () => {
    await i18n.changeLanguage('en-US');
    const origClip = navigator.clipboard;
    const readMock = vi
      .fn()
      .mockRejectedValueOnce(new DOMException('Clipboard blocked', 'NotAllowedError'))
      .mockResolvedValueOnce([]);

    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { read: readMock, writeText: vi.fn() },
    });

    try {
      const { container } = renderWithProviders(<UploadWorkbench />);

      const cameraInput = container.querySelector(
        'input[type="file"][capture="environment"]',
      ) as HTMLInputElement | null;
      expect(cameraInput).not.toBeNull();
      expect(cameraInput?.getAttribute('accept')).toBe('image/*');

      expect(screen.getByRole('button', { name: i18n.t('uploader.selectFiles') })).toBeTruthy();
      expect(screen.getByRole('button', { name: i18n.t('uploader.takePhoto') })).toBeTruthy();
      const pasteBtn = screen.getByRole('button', {
        name: i18n.t('uploader.pasteFromClipboard'),
      });

      // First click -> NotAllowedError toast
      fireEvent.click(pasteBtn);
      await waitFor(() =>
        expect(screen.getByText(i18n.t('uploader.clipboardDenied'))).toBeTruthy(),
      );

      // Second click -> empty clipboard toast
      fireEvent.click(pasteBtn);
      await waitFor(() => expect(screen.getByText(i18n.t('uploader.clipboardEmpty'))).toBeTruthy());
    } finally {
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: origClip });
    }
  });

  it('PhotoCard keeps selection checkbox subtly visible without hover and home widgets emit no inline color-mix', () => {
    const photos = [makePhoto({ id: 'p1' }), makePhoto({ id: 'p2', original_name: 'moon.png' })];
    const { container } = renderWithProviders(
      <>
        <PhotoCardGrid
          photos={photos}
          selected={new Set(['p2'])}
          onToggle={vi.fn()}
          onOpen={vi.fn()}
        />
        <CapabilityWidget kind="manage" />
      </>,
    );

    const checkboxes = screen.getAllByRole('checkbox');
    expect(checkboxes).toHaveLength(2);
    expect(checkboxes[0]?.closest('.z-10')?.className).toContain('opacity-70');
    expect(checkboxes[1]?.closest('.z-10')?.className).toContain('opacity-100');

    const styledNodes = Array.from(container.querySelectorAll('[style]'));
    for (const node of styledNodes) {
      expect(node.getAttribute('style') ?? '').not.toContain('color-mix(');
    }
  });
});
