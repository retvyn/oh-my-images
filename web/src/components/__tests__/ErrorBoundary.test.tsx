import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ErrorBoundary } from '@/components/ErrorBoundary';
import { i18n } from '@/lib/i18n';

const Boom = ({ message }: { message: string }): never => {
  throw new Error(message);
};

describe('ErrorBoundary behavioral crash recovery', () => {
  const origLoc = window.location;
  afterEach(() => {
    cleanup();
    Object.defineProperty(window, 'location', { configurable: true, value: origLoc });
    vi.restoreAllMocks();
  });

  it('passes through healthy children untouched', () => {
    render(
      <ErrorBoundary>
        <div data-testid="healthy-child">All good</div>
      </ErrorBoundary>,
    );
    expect(screen.getByTestId('healthy-child').textContent).toBe('All good');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('catches render errors, shows alert, and wires Go Home & Reload recovery actions', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const [assign, reload] = [vi.fn(), vi.fn()];
    Object.defineProperty(window, 'location', {
      configurable: true,
      value: { ...origLoc, assign, reload },
    });
    render(
      <ErrorBoundary>
        <Boom message="Boom render crash" />
      </ErrorBoundary>,
    );
    expect(screen.getByRole('alert').textContent).toContain('Boom render crash');
    fireEvent.click(screen.getByRole('button', { name: i18n.t('common.reloadPage') }));
    fireEvent.click(screen.getByRole('button', { name: i18n.t('common.goHome') }));
    expect(reload).toHaveBeenCalledTimes(1);
    expect(assign).toHaveBeenCalledWith('/');
  });

  it('falls back to localized description when thrown error has an empty message', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    render(
      <ErrorBoundary>
        <Boom message="" />
      </ErrorBoundary>,
    );
    expect(screen.getByRole('alert').textContent).toContain(i18n.t('common.errorBoundaryDesc'));
  });

  it('recovers automatically when resetKey changes (e.g. browser Back navigation)', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { rerender } = render(
      <ErrorBoundary resetKey="/broken">
        <Boom message="Route crash" />
      </ErrorBoundary>,
    );
    expect(screen.getByRole('alert')).toBeTruthy();
    rerender(
      <ErrorBoundary resetKey="/healthy">
        <div data-testid="recovered">Back on track</div>
      </ErrorBoundary>,
    );
    expect(screen.getByTestId('recovered').textContent).toBe('Back on track');
    expect(screen.queryByRole('alert')).toBeNull();
  });
});
