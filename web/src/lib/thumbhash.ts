import { thumbHashToApproximateAspectRatio, thumbHashToDataURL } from 'thumbhash';

type Entry = {
  bytes?: Uint8Array | null;
  url?: string | null;
  ratio?: number | null;
};

const CACHE = new Map<string, Entry>();
const MAX = 600;

function getOrCreateEntry(key: string): Entry {
  const existing = CACHE.get(key);
  if (existing) return existing;
  if (CACHE.size >= MAX) {
    const oldest = CACHE.keys().next().value;
    if (oldest !== undefined) CACHE.delete(oldest);
  }
  const entry: Entry = {};
  CACHE.set(key, entry);
  return entry;
}

function toBytes(b64?: string | null): Uint8Array | null {
  const c = b64?.trim().replace(/-/g, '+').replace(/_/g, '/');
  if (!c) return null;
  try {
    const bin = atob(c.padEnd(c.length + ((4 - (c.length % 4)) % 4), '='));
    const out = Uint8Array.from(bin, (ch) => ch.charCodeAt(0));
    return out.length >= 5 ? out : null;
  } catch {
    return null;
  }
}

function getBytes(key: string, entry: Entry): Uint8Array | null {
  if (entry.bytes === undefined) {
    entry.bytes = toBytes(key);
    if (!entry.bytes) {
      entry.url = null;
      entry.ratio = null;
    }
  }
  return entry.bytes;
}

export function decodeThumbHashToDataURL(thumbhash?: string | null): string | null {
  if (!thumbhash) return null;
  const entry = getOrCreateEntry(thumbhash);
  if (entry.url !== undefined) return entry.url;
  const bytes = getBytes(thumbhash, entry);
  if (!bytes) return null;
  try {
    entry.url = thumbHashToDataURL(bytes);
  } catch {
    entry.url = null;
  }
  if (entry.ratio !== undefined) entry.bytes = undefined;
  return entry.url;
}

export function getThumbHashAspectRatio(thumbhash?: string | null): number | null {
  if (!thumbhash) return null;
  const entry = getOrCreateEntry(thumbhash);
  if (entry.ratio !== undefined) return entry.ratio;
  const bytes = getBytes(thumbhash, entry);
  if (!bytes) return null;
  try {
    const r = thumbHashToApproximateAspectRatio(bytes);
    entry.ratio = Number.isFinite(r) && r > 0 ? r : null;
  } catch {
    entry.ratio = null;
  }
  if (entry.url !== undefined) entry.bytes = undefined;
  return entry.ratio;
}
