import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { act, renderHook } from '@testing-library/react';
import postcss from 'postcss';
import { build } from 'vite';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  copyText,
  getAppVersion,
  isAndroidApp,
  type OmiAndroidBridge,
  openServerSettings,
  setOverlayOpen,
  shareWithBridge,
} from '@/lib/android-bridge';
import { useMediaQuery } from '@/lib/media-query';
import { copyToClipboard, resolveAbsoluteUrl } from '@/lib/utils';

describe('android-bridge, clipboard priority, useMediaQuery & Chrome 95 CSS build', () => {
  const origBridge = window.__OMI_ANDROID__;
  const origClipboard = navigator.clipboard;
  const origMatchMedia = window.matchMedia;

  afterEach(() => {
    if (origBridge === undefined) {
      delete window.__OMI_ANDROID__;
    } else {
      window.__OMI_ANDROID__ = origBridge;
    }
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: origClipboard,
    });
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: origMatchMedia,
    });
    vi.restoreAllMocks();
  });

  it('safely returns defaults when __OMI_ANDROID__ is absent and delegates when present', () => {
    delete window.__OMI_ANDROID__;
    expect(isAndroidApp()).toBe(false);
    expect(getAppVersion()).toBeNull();
    expect(copyText('hello')).toBe(false);
    expect(shareWithBridge('Title', 'https://example.com')).toBe(false);
    expect(openServerSettings()).toBe(false);
    expect(() => setOverlayOpen(true)).not.toThrow();

    const bridge: OmiAndroidBridge = {
      isAndroidApp: vi.fn(() => true),
      getAppVersion: vi.fn(() => '1.2.0'),
      copyText: vi.fn(() => true),
      shareText: vi.fn(() => true),
      openServerSettings: vi.fn(),
      setOverlayOpen: vi.fn(),
    };
    window.__OMI_ANDROID__ = bridge;

    expect(isAndroidApp()).toBe(true);
    expect(getAppVersion()).toBe('1.2.0');
    expect(copyText('abc')).toBe(true);
    expect(bridge.copyText).toHaveBeenCalledWith('abc');
    expect(shareWithBridge('Photo', 'https://img.example/a.png')).toBe(true);
    expect(bridge.shareText).toHaveBeenCalledWith('Photo', 'https://img.example/a.png');
    expect(openServerSettings()).toBe(true);
    expect(bridge.openServerSettings).toHaveBeenCalledTimes(1);
    setOverlayOpen(true);
    expect(bridge.setOverlayOpen).toHaveBeenCalledWith(true);
  });

  it('prioritizes AndroidBridge.copyText over navigator.clipboard in copyToClipboard', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });

    const bridgeCopy = vi.fn(() => true);
    window.__OMI_ANDROID__ = {
      isAndroidApp: () => true,
      getAppVersion: () => '1.0.0',
      copyText: bridgeCopy,
      shareText: () => false,
      openServerSettings: () => {},
      setOverlayOpen: () => {},
    };

    await expect(copyToClipboard('https://omi.dev/p/1')).resolves.toBe(true);
    expect(bridgeCopy).toHaveBeenCalledWith('https://omi.dev/p/1');
    expect(writeText).not.toHaveBeenCalled();

    // Falls back to navigator.clipboard when bridge returns false
    bridgeCopy.mockReturnValueOnce(false);
    await expect(copyToClipboard('https://omi.dev/p/2')).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledWith('https://omi.dev/p/2');

    expect(resolveAbsoluteUrl(undefined)).toBe('');
    expect(resolveAbsoluteUrl(null)).toBe('');
    expect(resolveAbsoluteUrl(123 as unknown as string)).toBe('');
  });

  it('useMediaQuery defaults to true when matchMedia is absent and tracks media changes', () => {
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: undefined,
    });
    const noMq = renderHook(() => useMediaQuery('(min-width: 768px)'));
    expect(noMq.result.current).toBe(true);

    let matches = false;
    const listeners = new Set<() => void>();
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: vi.fn(() => ({
        get matches() {
          return matches;
        },
        media: '(min-width: 768px)',
        addEventListener: (_ev: string, cb: () => void) => listeners.add(cb),
        removeEventListener: (_ev: string, cb: () => void) => listeners.delete(cb),
      })),
    });

    const { result } = renderHook(() => useMediaQuery('(min-width: 768px)'));
    expect(result.current).toBe(false);

    act(() => {
      matches = true;
      for (const cb of listeners) cb();
    });
    expect(result.current).toBe(true);
  });

  it('compiles Vite CSS output with Chrome 95 compatibility (no @layer, light-dark, standalone scale/translate, and fallbacks before color-mix and dvh)', async () => {
    const tmpOut = fs.mkdtempSync(path.join(os.tmpdir(), 'omi-c95-css-'));
    try {
      await build({
        configFile: path.resolve(import.meta.dirname, '../../../vite.config.ts'),
        logLevel: 'silent',
        build: {
          outDir: tmpOut,
          emptyOutDir: true,
        },
      });
      const assetsDir = path.join(tmpOut, 'assets');
      const cssFiles = fs.readdirSync(assetsDir).filter((f) => f.endsWith('.css'));
      expect(cssFiles.length).toBeGreaterThan(0);

      for (const file of cssFiles) {
        const css = fs.readFileSync(path.join(assetsDir, file), 'utf8');
        expect(css).not.toMatch(/@layer\b/);
        expect(css).not.toContain('light-dark(');
        expect(css).not.toMatch(/[;{]\s*(?:scale|translate|rotate)\s*:/);

        const root = postcss.parse(css);
        root.walkDecls((decl) => {
          if (decl.value.toLowerCase().includes('color-mix(')) {
            const prev = decl.prev();
            expect(
              prev &&
                prev.type === 'decl' &&
                prev.prop === decl.prop &&
                !prev.value.toLowerCase().includes('color-mix('),
              `Missing fallback before ${decl.prop}: ${decl.value}`,
            ).toBe(true);
          }
          if (/(\d+(?:\.\d+)?)dvh\b/.test(decl.value)) {
            const prev = decl.prev();
            expect(
              prev &&
                prev.type === 'decl' &&
                prev.prop === decl.prop &&
                !/(\d+(?:\.\d+)?)dvh\b/.test(prev.value),
              `Missing vh fallback before ${decl.prop}: ${decl.value}`,
            ).toBe(true);
          }
        });
      }
    } finally {
      fs.rmSync(tmpOut, { recursive: true, force: true });
    }
  }, 30_000);
});
