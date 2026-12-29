export interface OmiAndroidBridge {
  isAndroidApp(): boolean;
  getAppVersion(): string;
  copyText(text: string): boolean;
  shareText(title: string, text: string): boolean;
  openServerSettings(): void;
  setOverlayOpen(open: boolean): void;
}

declare global {
  interface Window {
    __OMI_ANDROID__?: OmiAndroidBridge;
  }
}

function getBridge(): OmiAndroidBridge | undefined {
  if (typeof window === 'undefined') return undefined;
  return window.__OMI_ANDROID__;
}

export function isAndroidApp(): boolean {
  try {
    return Boolean(getBridge()?.isAndroidApp());
  } catch {
    return false;
  }
}

export function getAppVersion(): string | null {
  try {
    if (!isAndroidApp()) return null;
    const version = getBridge()?.getAppVersion();
    return typeof version === 'string' && version ? version : null;
  } catch {
    return null;
  }
}

export function copyText(text: string): boolean {
  try {
    if (!isAndroidApp()) return false;
    return Boolean(getBridge()?.copyText(text));
  } catch {
    return false;
  }
}

export function shareWithBridge(title: string, text: string): boolean {
  try {
    if (!isAndroidApp()) return false;
    return Boolean(getBridge()?.shareText(title, text));
  } catch {
    return false;
  }
}

export function openServerSettings(): boolean {
  try {
    const bridge = getBridge();
    if (!bridge || !isAndroidApp()) return false;
    bridge.openServerSettings();
    return true;
  } catch {
    return false;
  }
}

export function setOverlayOpen(open: boolean): void {
  try {
    if (!isAndroidApp()) return;
    getBridge()?.setOverlayOpen(open);
  } catch {
    /* ignore bridge failures outside Android WebView */
  }
}
