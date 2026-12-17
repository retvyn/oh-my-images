import * as React from 'react';
import { createIdempotencyKey } from '@/components/shell/queries';
import { ApiError, api } from '@/lib/api';
import { PhotoItemSchema, UploadPrecheckResponseSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';
import { getCookie } from '@/lib/utils';

type PendingStatus = 'queued' | 'hashing' | 'prechecking' | 'uploading' | 'cancelled';
export type Status = PendingStatus | 'completed' | 'error';
type ItemBase = {
  id: string;
  file: File;
  previewUrl: string;
  progress: number;
};
export type Item =
  | (ItemBase & { status: PendingStatus; instantHit?: never; error?: never })
  | (ItemBase & { status: 'completed'; instantHit: boolean; error?: never })
  | (ItemBase & { status: 'error'; error: string; instantHit?: never });
export type ItemPatch =
  | { status: PendingStatus; progress?: number }
  | { status: 'completed'; progress?: number; instantHit: boolean }
  | { status: 'error'; progress?: number; error: string }
  | { progress: number };
export type UploadOpts = {
  storage_id?: string;
  visibility?: 'public' | 'private';
  album_id?: string;
  expires_in_hours?: number;
};

interface QueueState {
  aborts: Map<string, AbortController>;
  cancelled: Set<string>;
  pending: string[];
  active: number;
  hashing: number;
  hashQ: Array<() => void>;
  thumbing: number;
  thumbQ: Array<() => void>;
  liveFiles: Map<string, File>;
  previewUrls: Map<string, string>;
  pendingProgress: Map<string, number>;
  progressTimer: number | null;
  mounted: boolean;
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null;

function applyPatch(it: Item, u: ItemPatch): Item {
  if (!('status' in u)) return { ...it, progress: u.progress };
  const base: ItemBase = {
    id: it.id,
    file: it.file,
    previewUrl: it.previewUrl,
    progress: u.progress ?? it.progress,
  };
  if (u.status === 'completed') return { ...base, status: 'completed', instantHit: u.instantHit };
  if (u.status === 'error') return { ...base, status: 'error', error: u.error };
  return { ...base, status: u.status };
}

export const ACTIVE = new Set<Status>(['hashing', 'prechecking', 'uploading']);
export const startable = (it: Item, editId: string | null) =>
  (it.status === 'queued' || it.status === 'error') && it.id !== editId;
const FATAL_PRECHECK = [401, 403, 413, 422, 429];
const PROGRESS_FLUSH_MS = 50;

async function computeFileSha256(file: Blob): Promise<string> {
  if (typeof crypto === 'undefined' || !crypto.subtle)
    throw new Error('WebCrypto SHA-256 is unavailable in this browser context');
  const digest = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
}

async function createThumbUrl(file: File): Promise<string> {
  if (typeof createImageBitmap === 'function' && typeof document !== 'undefined') {
    let bmp: ImageBitmap | null = null;
    try {
      bmp = await createImageBitmap(file, { resizeWidth: 96, resizeQuality: 'low' });
      const canvas = document.createElement('canvas');
      canvas.width = bmp.width;
      canvas.height = bmp.height;
      const ctx = canvas.getContext('2d');
      if (ctx) {
        ctx.drawImage(bmp, 0, 0);
        const blob = await new Promise<Blob | null>((r) => canvas.toBlob(r, 'image/webp', 0.75));
        if (blob) return URL.createObjectURL(blob);
      }
    } catch {
      /* fallback to object URL */
    } finally {
      bmp?.close();
    }
  }
  return URL.createObjectURL(file);
}

const revokeIfSet = (url: string) => {
  if (url) URL.revokeObjectURL(url);
};

/** Native multipart upload (no auto-retry). Resolves `null` once aborted via `signal`. */
function xhrUpload(
  file: File,
  meta: Record<string, string>,
  signal: AbortSignal,
  onFrac: (f: number) => void,
  idempotencyKey?: string,
) {
  return new Promise<T.PhotoItem | null>((resolve, reject) => {
    if (signal.aborted) return resolve(null);
    const xhr = new XMLHttpRequest();
    const fd = new FormData();
    for (const [k, v] of Object.entries(meta)) fd.append(k, v);
    fd.append('file', file, file.name);
    xhr.open('POST', '/api/v2/upload');
    xhr.withCredentials = true;
    xhr.setRequestHeader('Accept', 'application/json');
    if (idempotencyKey) xhr.setRequestHeader('Idempotency-Key', idempotencyKey);
    const csrf = getCookie('omi_csrf');
    if (csrf) xhr.setRequestHeader('X-CSRF-Token', csrf);
    const abort = () => xhr.abort();
    signal.addEventListener('abort', abort, { once: true });
    xhr.upload.onprogress = (e) => onFrac(e.total > 0 ? e.loaded / e.total : 0);
    xhr.onloadend = () => signal.removeEventListener('abort', abort);
    xhr.onabort = () => resolve(null);
    xhr.onerror = () => reject(new Error('Upload failed'));
    xhr.onload = () => {
      let parsed: unknown = null;
      try {
        parsed = JSON.parse(xhr.responseText || '{}');
      } catch {
        parsed = { message: xhr.statusText };
      }
      const body = isRecord(parsed) ? parsed : {};
      const candidate = isRecord(body.data) ? body.data : body;
      const ok = xhr.status >= 200 && xhr.status < 300;
      if (ok) {
        const photo = PhotoItemSchema.safeParse(candidate);
        if (photo.success) return resolve(photo.data);
      }
      const msg = typeof body.message === 'string' ? body.message : '';
      reject(
        new Error(msg || (ok ? 'Unexpected upload response' : `Upload failed (${xhr.status})`)),
      );
    };
    xhr.send(fd);
  });
}

/**
 * Upload queue engine: SHA-256 precheck (max 2 concurrent hashes) + XHR upload with a
 * `conc`-sized slot pool. Cancel aborts in flight and frees the slot; unmount cancels all.
 */
export function useUploadQueue(p: {
  opts: UploadOpts | null;
  conc: number;
  onDone: (photo: T.PhotoItem, instantHit: boolean) => void;
}) {
  const [queue, setQueue] = React.useState<Item[]>([]);
  const queueRef = React.useRef(queue);
  const propsRef = React.useRef(p);
  React.useEffect(() => {
    queueRef.current = queue;
    propsRef.current = p;
  });

  const stRef = React.useRef<QueueState>({
    aborts: new Map(),
    cancelled: new Set(),
    pending: [],
    active: 0,
    hashing: 0,
    hashQ: [],
    thumbing: 0,
    thumbQ: [],
    liveFiles: new Map(),
    previewUrls: new Map(),
    pendingProgress: new Map(),
    progressTimer: null,
    mounted: true,
  });

  React.useEffect(() => {
    const st = stRef.current;
    st.mounted = true;
    return () => {
      st.mounted = false;
      st.pending = [];
      st.thumbQ = [];
      st.liveFiles.clear();
      st.pendingProgress.clear();
      if (st.progressTimer !== null) {
        window.clearTimeout(st.progressTimer);
        st.progressTimer = null;
      }
      for (const c of st.aborts.values()) c.abort();
      for (const url of st.previewUrls.values()) revokeIfSet(url);
      st.previewUrls.clear();
    };
  }, []);

  const attachThumb = React.useCallback((id: string, file: File) => {
    if (typeof createImageBitmap !== 'function') return;
    const run = async () => {
      const st = stRef.current;
      if (st.thumbing >= 2) await new Promise<void>((r) => st.thumbQ.push(r));
      if (!st.mounted || st.liveFiles.get(id) !== file) {
        st.thumbQ.shift()?.();
        return;
      }
      st.thumbing += 1;
      let url = '';
      try {
        url = await createThumbUrl(file);
      } finally {
        st.thumbing -= 1;
        st.thumbQ.shift()?.();
      }
      if (!st.mounted || st.liveFiles.get(id) !== file) {
        revokeIfSet(url);
        return;
      }
      const prevUrl = st.previewUrls.get(id) ?? '';
      st.previewUrls.set(id, url);
      setQueue((prev) =>
        prev.map((it) => (it.id === id && it.file === file ? { ...it, previewUrl: url } : it)),
      );
      if (prevUrl && prevUrl !== url) revokeIfSet(prevUrl);
    };
    void run();
  }, []);

  const addFiles = React.useCallback(
    (files: FileList | File[]) => {
      const list = Array.from(files).filter((f) => f.size > 0);
      if (!list.length) return;
      const st = stRef.current;
      const syncPreview = typeof createImageBitmap !== 'function';
      const added = list.map((file): Item => {
        const id = createIdempotencyKey();
        const previewUrl = syncPreview ? URL.createObjectURL(file) : '';
        st.liveFiles.set(id, file);
        if (previewUrl) st.previewUrls.set(id, previewUrl);
        return { id, file, previewUrl, status: 'queued', progress: 0 };
      });
      setQueue((prev) => [...prev, ...added]);
      if (!syncPreview) {
        for (const it of added) attachThumb(it.id, it.file);
      }
    },
    [attachThumb],
  );

  const replaceFile = React.useCallback(
    (id: string, file: File) => {
      const st = stRef.current;
      const syncPreview = typeof createImageBitmap !== 'function';
      const prevUrl = st.previewUrls.get(id) ?? '';
      const nextPreview = syncPreview ? URL.createObjectURL(file) : '';
      st.liveFiles.set(id, file);
      if (nextPreview) st.previewUrls.set(id, nextPreview);
      else st.previewUrls.delete(id);
      setQueue((prev) =>
        prev.map((it) => (it.id === id ? { ...it, file, previewUrl: nextPreview } : it)),
      );
      if (prevUrl && prevUrl !== nextPreview) revokeIfSet(prevUrl);
      if (!syncPreview) attachThumb(id, file);
    },
    [attachThumb],
  );

  const patch = React.useCallback((id: string, u: ItemPatch) => {
    const st = stRef.current;
    if ('status' in u || 'progress' in u) st.pendingProgress.delete(id);
    if (st.mounted) {
      setQueue((prev) => prev.map((it) => (it.id === id ? applyPatch(it, u) : it)));
    }
  }, []);

  const scheduleProgress = React.useCallback((id: string, progress: number) => {
    const st = stRef.current;
    if (!st.mounted) return;
    st.pendingProgress.set(id, progress);
    if (st.progressTimer !== null) return;
    st.progressTimer = window.setTimeout(() => {
      st.progressTimer = null;
      if (!st.mounted || !st.pendingProgress.size) return;
      const batch = new Map(st.pendingProgress);
      st.pendingProgress.clear();
      setQueue((prev) => {
        let changed = false;
        const next = prev.map((it) => {
          if (it.status !== 'uploading') return it;
          const pVal = batch.get(it.id);
          if (pVal === undefined || pVal <= it.progress) return it;
          changed = true;
          return { ...it, progress: pVal };
        });
        return changed ? next : prev;
      });
    }, PROGRESS_FLUSH_MS);
  }, []);

  const processItem = React.useCallback(
    async (id: string) => {
      const st = stRef.current;
      const item = queueRef.current.find((q) => q.id === id);
      if (!item || st.cancelled.has(id) || !st.mounted) return;
      const ctrl = new AbortController();
      st.aborts.set(id, ctrl);
      const dead = () => ctrl.signal.aborted || st.cancelled.has(id) || !st.mounted;
      const cancelled: ItemPatch = { status: 'cancelled', progress: 0 };
      const { opts } = propsRef.current;
      try {
        // Non-HTTPS LAN origins lack WebCrypto: skip the SHA-256 instant-dedup precheck.
        if (opts && typeof crypto !== 'undefined' && crypto.subtle) {
          patch(id, { status: 'hashing', progress: 5 });
          if (st.hashing >= 2) await new Promise<void>((r) => st.hashQ.push(r));
          if (dead()) {
            st.hashQ.shift()?.();
            return patch(id, cancelled);
          }
          st.hashing += 1;
          const sha256 = await computeFileSha256(item.file)
            .catch(() => null)
            .finally(() => {
              st.hashing -= 1;
              st.hashQ.shift()?.();
            });
          if (dead()) return patch(id, cancelled);
          if (sha256) {
            patch(id, { status: 'prechecking', progress: 15 });
            const { size: size_bytes, name: original_name } = item.file;
            const runPrecheck = () =>
              api.post<unknown>(
                '/api/v2/upload/precheck',
                { sha256, size_bytes, original_name, ...opts },
                { signal: ctrl.signal, headers: { 'Idempotency-Key': id } },
              );
            let rawPre: unknown;
            try {
              rawPre = await runPrecheck();
            } catch (err) {
              const fatal = err instanceof ApiError && FATAL_PRECHECK.includes(err.httpStatus);
              if (fatal || dead()) throw err;
              // M03: never treat a lost precheck response as hit=false; retry once with the
              // same Idempotency-Key so a committed instant-hit replays cleanly, or surface error.
              rawPre = await runPrecheck();
            }
            if (dead()) return patch(id, cancelled);
            const parsed = UploadPrecheckResponseSchema.safeParse(rawPre);
            if (!parsed.success) {
              throw new Error('Unexpected precheck response');
            }
            const pre: T.UploadPrecheckResponse = parsed.data;
            if (pre.hit) {
              patch(id, { status: 'completed', progress: 100, instantHit: true });
              return propsRef.current.onDone(pre.photo, true);
            }
          }
        }
        if (dead()) return patch(id, cancelled);
        patch(id, { status: 'uploading', progress: 20 });
        const meta = Object.fromEntries(
          Object.entries(opts ?? {}).map(([k, v]) => [k, v === undefined ? '' : String(v)]),
        );
        let last = 20;
        const photo = await xhrUpload(
          item.file,
          meta,
          ctrl.signal,
          (f) => {
            const n = Math.min(99, Math.round(20 + f * 79));
            if (n <= last || dead()) return;
            last = n;
            scheduleProgress(id, n);
          },
          id,
        );
        if (!photo) return patch(id, cancelled);
        patch(id, { status: 'completed', progress: 100, instantHit: false });
        propsRef.current.onDone(photo, false);
      } catch (err) {
        const error = err instanceof Error ? err.message : String(err);
        patch(id, dead() ? cancelled : { status: 'error', progress: 0, error });
      } finally {
        st.aborts.delete(id);
      }
    },
    [patch, scheduleProgress],
  );
  const pump = React.useCallback(
    function runPump() {
      const st = stRef.current;
      while (st.active < propsRef.current.conc && st.pending.length) {
        const id = st.pending.shift();
        if (id === undefined) break;
        if (st.cancelled.has(id)) continue;
        st.active += 1;
        void processItem(id).finally(() => {
          st.active -= 1;
          if (st.mounted) runPump();
        });
      }
    },
    [processItem],
  );
  const cancel = React.useCallback(
    (id: string) => {
      const st = stRef.current;
      st.cancelled.add(id);
      st.pending = st.pending.filter((x) => x !== id);
      st.aborts.get(id)?.abort();
      patch(id, { status: 'cancelled', progress: 0 });
    },
    [patch],
  );
  const drop = React.useCallback((pred: (it: Item) => boolean) => {
    const st = stRef.current;
    const doomed = queueRef.current.filter(pred);
    for (const it of doomed) {
      st.liveFiles.delete(it.id);
      const url = st.previewUrls.get(it.id) ?? it.previewUrl;
      st.previewUrls.delete(it.id);
      revokeIfSet(url);
    }
    setQueue((prev) => prev.filter((it) => !pred(it)));
  }, []);
  const cancelAll = React.useCallback(() => {
    stRef.current.pending = [];
    for (const it of queueRef.current)
      if (it.status === 'queued' || ACTIVE.has(it.status)) cancel(it.id);
  }, [cancel]);
  const start = React.useCallback(
    (editId: string | null) => {
      const st = stRef.current;
      for (const it of queueRef.current)
        if (startable(it, editId)) {
          st.cancelled.delete(it.id);
          if (!st.pending.includes(it.id)) st.pending.push(it.id);
        }
      pump();
    },
    [pump],
  );
  return {
    queue,
    addFiles,
    replaceFile,
    patch,
    cancel,
    drop,
    cancelAll,
    start,
  };
}
