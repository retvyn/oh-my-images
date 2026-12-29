import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { UserAccountMenu } from '@/components/shell/chrome';
import * as K from '@/components/ui/kit';
import { i18n } from '@/lib/i18n';
import { useToastStore } from '@/stores/toast-store';

function PopoverHarness() {
  const { open, hasPopover, triggerRef, triggerProps, popoverProps, panelClassName } =
    K.useAnchorPopover('end');
  return (
    <header data-testid="header-container">
      <button type="button" {...triggerProps}>
        Toggle Popover
      </button>
      <K.AnchorPopoverPortal triggerRef={triggerRef} enabled={!hasPopover}>
        <div {...popoverProps} data-testid="pop-panel" className={panelClassName}>
          {open ? <span>Popover Body</span> : null}
        </div>
      </K.AnchorPopoverPortal>
      <div data-testid="outside">Outside Area</div>
    </header>
  );
}

describe('UI Kit mobile & Chromium 95 compatibility fallbacks', () => {
  const origShowPopover = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'showPopover');
  const origHidePopover = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'hidePopover');
  const origTogglePopover = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'togglePopover');
  const origMatchMedia = window.matchMedia;
  const origBridge = window.__OMI_ANDROID__;

  afterEach(() => {
    cleanup();
    useToastStore.setState({ toasts: [] });
    document.body.classList.remove('omi-modal-open');
    if (origShowPopover) {
      Object.defineProperty(HTMLElement.prototype, 'showPopover', origShowPopover);
    } else {
      delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
    }
    if (origHidePopover) {
      Object.defineProperty(HTMLElement.prototype, 'hidePopover', origHidePopover);
    } else {
      delete (HTMLElement.prototype as { hidePopover?: unknown }).hidePopover;
    }
    if (origTogglePopover) {
      Object.defineProperty(HTMLElement.prototype, 'togglePopover', origTogglePopover);
    } else {
      delete (HTMLElement.prototype as { togglePopover?: unknown }).togglePopover;
    }
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: origMatchMedia,
    });
    if (origBridge === undefined) {
      delete window.__OMI_ANDROID__;
    } else {
      window.__OMI_ANDROID__ = origBridge;
    }
    vi.restoreAllMocks();
  });

  function disablePopoverApi() {
    delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
    delete (HTMLElement.prototype as { hidePopover?: unknown }).hidePopover;
    delete (HTMLElement.prototype as { togglePopover?: unknown }).togglePopover;
  }

  it('useAnchorPopover falls back cleanly without showPopover (toggle, outside pointerdown, Escape)', () => {
    disablePopoverApi();
    render(<PopoverHarness />);

    const trigger = screen.getByRole('button', { name: 'Toggle Popover' });
    const header = screen.getByTestId('header-container');
    const panel = screen.getByTestId('pop-panel');

    expect(header.contains(panel)).toBe(false);
    expect(panel.parentElement).toBe(document.body);
    expect(trigger.getAttribute('popovertarget')).toBeNull();
    expect(panel.getAttribute('popover')).toBeNull();
    expect(panel.getAttribute('data-popover-open')).toBe('false');
    expect(screen.queryByText('Popover Body')).toBeNull();

    fireEvent.click(trigger);
    expect(panel.getAttribute('data-popover-open')).toBe('true');
    expect(trigger.getAttribute('aria-expanded')).toBe('true');
    expect(screen.getByText('Popover Body')).toBeTruthy();

    fireEvent.pointerDown(screen.getByTestId('outside'));
    expect(panel.getAttribute('data-popover-open')).toBe('false');
    expect(screen.queryByText('Popover Body')).toBeNull();

    fireEvent.click(trigger);
    expect(panel.getAttribute('data-popover-open')).toBe('true');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(panel.getAttribute('data-popover-open')).toBe('false');
  });

  it('Toaster omits popover="manual" when showPopover is unsupported and renders toasts fixed', () => {
    disablePopoverApi();
    render(<K.Toaster />);

    const region = screen.getByLabelText(i18n.t('common.notifications'));
    expect(region.getAttribute('popover')).toBeNull();
    expect(region.className).toContain('fixed');

    act(() => {
      K.toast({ variant: 'success', title: 'Copied link' });
    });
    expect(screen.getByText('Copied link')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: i18n.t('common.closeNotification') }));
    expect(screen.queryByText('Copied link')).toBeNull();
  });

  it('Modal toggles body.omi-modal-open scroll lock safely across nested modals', () => {
    const { rerender } = render(
      <>
        <K.Modal open onOpenChange={vi.fn()} title="First">
          <p>One</p>
        </K.Modal>
        <K.Modal open onOpenChange={vi.fn()} title="Second">
          <p>Two</p>
        </K.Modal>
      </>,
    );
    expect(document.body.classList.contains('omi-modal-open')).toBe(true);

    rerender(
      <>
        <K.Modal open onOpenChange={vi.fn()} title="First">
          <p>One</p>
        </K.Modal>
        <K.Modal open={false} onOpenChange={vi.fn()} title="Second">
          <p>Two</p>
        </K.Modal>
      </>,
    );
    expect(document.body.classList.contains('omi-modal-open')).toBe(true);

    rerender(
      <>
        <K.Modal open={false} onOpenChange={vi.fn()} title="First">
          <p>One</p>
        </K.Modal>
        <K.Modal open={false} onOpenChange={vi.fn()} title="Second">
          <p>Two</p>
        </K.Modal>
      </>,
    );
    expect(document.body.classList.contains('omi-modal-open')).toBe(false);
  });

  it('DataCardTable mounts either stacked cards (< 768px) or table (>= 768px) with no duplicate nodes', () => {
    let isDesktop = false;
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: vi.fn(() => ({
        get matches() {
          return isDesktop;
        },
        media: '(min-width: 768px)',
        addEventListener: () => {},
        removeEventListener: () => {},
      })),
    });

    const rows = [
      { id: 'r1', name: 'Alpha Photo', size: '2.4 MB' },
      { id: 'r2', name: 'Beta Photo', size: '1.1 MB' },
    ];
    const renderTable = () =>
      render(
        <K.DataCardTable
          headers={['Name', 'Size']}
          rows={rows}
          rowKey={(r) => r.id}
          cells={(r) => [r.name, r.size]}
          empty="Empty"
        />,
      );

    const mobile = renderTable();
    expect(mobile.container.querySelector('table')).toBeNull();
    expect(screen.getAllByText('Alpha Photo')).toHaveLength(1);
    expect(screen.getAllByText('2.4 MB')).toHaveLength(1);
    mobile.unmount();

    isDesktop = true;
    const desktop = renderTable();
    expect(desktop.container.querySelector('table')).not.toBeNull();
    expect(screen.getAllByText('Alpha Photo')).toHaveLength(1);
    expect(screen.getAllByText('2.4 MB')).toHaveLength(1);
  });

  it('UserAccountMenu exposes Switch Server action only when isAndroidApp() is true', () => {
    const qc = new QueryClient();
    const user = { id: 'u1', username: 'alice', role: 'user' as const };

    delete window.__OMI_ANDROID__;
    const webView = render(
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          <UserAccountMenu user={user} items={[]} />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole('button'));
    expect(screen.queryByRole('menuitem', { name: i18n.t('common.switchServer') })).toBeNull();
    webView.unmount();

    const openServerSettings = vi.fn();
    window.__OMI_ANDROID__ = {
      isAndroidApp: () => true,
      getAppVersion: () => '1.0.0',
      copyText: () => false,
      shareText: () => false,
      openServerSettings,
      setOverlayOpen: () => {},
    };

    render(
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          <UserAccountMenu user={user} items={[]} />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole('button'));
    const switchItem = screen.getByRole('menuitem', { name: i18n.t('common.switchServer') });
    fireEvent.click(switchItem);
    expect(openServerSettings).toHaveBeenCalledTimes(1);
  });
});
