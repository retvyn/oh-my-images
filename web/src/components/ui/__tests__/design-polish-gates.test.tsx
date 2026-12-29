import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { OpticalSpecimenStage } from '@/components/dala/OpticalSpecimenStage';
import * as I from '@/components/ui/icons';
import { Button, Tooltip } from '@/components/ui/kit-primitives';
import { MorphIcon } from '@/components/ui/motion';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('Frontend design-engineering behavioral gates (Tooltips, MorphIcon, Button stability, Programmatic Canvas)', () => {
  it('delays the first Tooltip by 300ms, switches adjacent Tooltips instantaneously (0ms), cools down on leave, and blocks touch', () => {
    vi.useFakeTimers();
    const origMatchMedia = window.matchMedia;
    let isTouchDevice = false;
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query === '(hover: none)' ? isTouchDevice : false,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));

    try {
      render(
        <div>
          <Tooltip content="First Action">
            <button type="button">A</button>
          </Tooltip>
          <Tooltip content="Second Action">
            <button type="button">B</button>
          </Tooltip>
        </div>,
      );

      // Ensure module warm-up state starts cold
      act(() => {
        vi.advanceTimersByTime(600);
      });

      const btnA = screen.getByRole('button', { name: 'A' });
      const btnB = screen.getByRole('button', { name: 'B' });

      // Touch pointer MUST NOT open hover tooltips even on desktop media query
      fireEvent.pointerEnter(btnA, { pointerType: 'touch' });
      act(() => {
        vi.advanceTimersByTime(400);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();

      // Mouse hover waits ~300ms before opening first tooltip
      fireEvent.pointerEnter(btnA, { pointerType: 'mouse' });
      act(() => {
        vi.advanceTimersByTime(250);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();

      act(() => {
        vi.advanceTimersByTime(60);
      });
      const tipA = screen.getByRole('tooltip');
      expect(tipA.textContent).toBe('First Action');
      expect(tipA.getAttribute('data-instant')).toBeNull();

      // Moving to adjacent tooltip within warm-up window opens IMMEDIATELY with transition-duration: 0ms
      fireEvent.pointerLeave(btnA, { pointerType: 'mouse' });
      fireEvent.pointerEnter(btnB, { pointerType: 'mouse' });
      const tipB = screen.getByRole('tooltip');
      expect(tipB.textContent).toBe('Second Action');
      expect(tipB.getAttribute('data-instant')).toBe('true');
      expect(tipB.style.transitionDuration).toBe('0ms');

      // Leaving and waiting past cool-down resets delay back to 300ms
      fireEvent.pointerLeave(btnB, { pointerType: 'mouse' });
      expect(screen.queryByRole('tooltip')).toBeNull();
      act(() => {
        vi.advanceTimersByTime(500);
      });

      fireEvent.pointerEnter(btnA, { pointerType: 'mouse' });
      act(() => {
        vi.advanceTimersByTime(200);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();
      act(() => {
        vi.advanceTimersByTime(120);
      });
      expect(screen.getByRole('tooltip').getAttribute('data-instant')).toBeNull();

      // Clean close & cooldown, verify touch tap suppresses immediate focus yet recovers for later keyboard focus
      fireEvent.pointerLeave(btnA, { pointerType: 'mouse' });
      act(() => {
        vi.advanceTimersByTime(500);
      });
      fireEvent.pointerDown(btnA, { pointerType: 'touch' });
      fireEvent.focus(btnA);
      act(() => {
        vi.advanceTimersByTime(350);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();

      // After touch focus guard expires and user blurs + focuses via keyboard, tooltip works again
      fireEvent.blur(btnA);
      fireEvent.focus(btnA);
      act(() => {
        vi.advanceTimersByTime(320);
      });
      expect(screen.getByRole('tooltip').textContent).toBe('First Action');
      fireEvent.blur(btnA);
      act(() => {
        vi.advanceTimersByTime(500);
      });

      // Verify touch-only media query (hover: none) disables tooltips
      isTouchDevice = true;
      fireEvent.pointerEnter(btnA, { pointerType: 'mouse' });
      act(() => {
        vi.advanceTimersByTime(400);
      });
      expect(screen.queryByRole('tooltip')).toBeNull();
    } finally {
      window.matchMedia = origMatchMedia;
    }
  });

  it('morphs icons via stacked morph-icon-slot layers and keeps text Button loading state layout-stable', () => {
    const { container, rerender } = render(<MorphIcon swapped={false} a={I.Sun} b={I.Moon} />);
    const layers = container.querySelectorAll('.morph-icon-layer');
    expect(layers).toHaveLength(2);
    expect(layers[0]?.getAttribute('data-active')).toBe('true');
    expect(layers[1]?.getAttribute('data-active')).toBe('false');

    rerender(<MorphIcon swapped={true} a={I.Sun} b={I.Moon} />);
    expect(layers[0]?.getAttribute('data-active')).toBe('false');
    expect(layers[1]?.getAttribute('data-active')).toBe('true');

    // Text-only Button with loading prop stacks label & spinner inside a single morph-icon-slot
    // so toggling loading never inserts an extra sibling column or shifts button width.
    const btnRender = render(
      <Button label="Save Changes" loading={false}>
        Save Changes
      </Button>,
    );
    const btn = screen.getByRole('button', { name: 'Save Changes' });
    expect(btn.children).toHaveLength(1);
    expect(btn.firstElementChild?.className).toContain('morph-icon-slot');

    // Tooltip.disabled toggling on loading MUST preserve the exact same <button> DOM node
    // so CSS morph transitions and focus are never destroyed by an unmount/remount.
    btnRender.rerender(
      <Button label="Save Changes" loading={true}>
        Save Changes
      </Button>,
    );
    expect(screen.getByRole('button', { name: 'Save Changes' })).toBe(btn);
    expect(btn.children).toHaveLength(1);
    expect(btn.firstElementChild?.className).toContain('morph-icon-slot');
    const btnLayers = btn.querySelectorAll('.morph-icon-layer');
    expect(btnLayers[0]?.getAttribute('data-active')).toBe('false');
    expect(btnLayers[1]?.getAttribute('data-active')).toBe('true');
  });

  it('renders OpticalSpecimenStage programmatically via canvas with zero raster img or inline svg', () => {
    const { container, rerender } = render(
      <OpticalSpecimenStage theme="light" ariaLabel="Optical Specimen" />,
    );
    const canvas = screen.getByRole('img', { name: 'Optical Specimen' });
    expect(canvas.tagName).toBe('CANVAS');
    expect(canvas.getAttribute('data-specimen-theme')).toBe('light');
    expect(container.querySelectorAll('img')).toHaveLength(0);
    expect(container.querySelectorAll('svg')).toHaveLength(0);

    rerender(<OpticalSpecimenStage theme="dark" ariaLabel="Optical Specimen" />);
    expect(canvas.getAttribute('data-specimen-theme')).toBe('dark');

    // Re-rendering without theme change must not overwrite a painted canvas's data-drawn state
    canvas.dataset.drawn = 'true';
    rerender(<OpticalSpecimenStage theme="dark" ariaLabel="Optical Specimen" className="extra" />);
    expect(canvas.dataset.drawn).toBe('true');
  });
});
