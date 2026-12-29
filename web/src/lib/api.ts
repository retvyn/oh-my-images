import type { PaginationMeta } from '@/lib/types';
import { getCookie } from '@/lib/utils';

export type {
  AdminExportResponse,
  CheckDBRequest,
  CheckDBResponse,
  CurrentUser,
  DriverCategory,
  InstallSSEEvent,
  InstallStatusResponse,
  OAuthProviderPublic,
  PaginationMeta,
  ProviderSchema,
  SchemaField,
  SiteConfigs,
} from '@/lib/types';

export class ApiError extends Error {
  readonly httpStatus: number;
  readonly code: string;
  readonly details?: unknown;
  readonly requestId?: string;
  constructor(
    message: string,
    httpStatus: number,
    code = 'API_ERROR',
    details?: unknown,
    requestId?: string,
  ) {
    super(message);
    this.name = 'ApiError';
    this.httpStatus = httpStatus;
    this.code = code;
    this.details = details;
    this.requestId = requestId;
  }
}

export interface ResponseSchema<T> {
  parse(v: unknown): T;
}

const MUTATING = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);
const isRecord = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v);
const isFormish = (b: unknown) =>
  (typeof FormData !== 'undefined' && b instanceof FormData) ||
  (typeof Blob !== 'undefined' && b instanceof Blob) ||
  (typeof URLSearchParams !== 'undefined' && b instanceof URLSearchParams);
const isRaw = (b: unknown): b is BodyInit =>
  typeof b === 'string' || b instanceof ArrayBuffer || isFormish(b);
const serBody = (b: unknown): BodyInit | undefined =>
  b == null ? undefined : isRaw(b) ? b : JSON.stringify(b);

function buildHeaders(
  method: string,
  body: BodyInit | undefined,
  custom?: HeadersInit,
  idempotencyKey?: string,
): Headers {
  const h = new Headers(custom);
  if (!h.has('Accept')) h.set('Accept', 'application/json');
  if (MUTATING.has(method.toUpperCase())) {
    const csrf = getCookie('omi_csrf');
    if (csrf && !h.has('X-CSRF-Token')) h.set('X-CSRF-Token', csrf);
  }
  if (idempotencyKey && !h.has('Idempotency-Key')) h.set('Idempotency-Key', idempotencyKey);
  if (body !== undefined && !isFormish(body) && !h.has('Content-Type'))
    h.set('Content-Type', 'application/json');
  return h;
}

export interface ApiRequestOptions<T = unknown> extends Omit<RequestInit, 'body'> {
  body?: unknown;
  query?: Record<string, string | number | boolean | null | undefined>;
  timeoutMs?: number;
  schema?: ResponseSchema<T>;
  idempotencyKey?: string;
}

function appendQuery(path: string, query?: ApiRequestOptions['query']): string {
  if (!query) return path;
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) if (v != null && v !== '') p.set(k, String(v));
  const qs = p.toString();
  return qs ? `${path}${path.includes('?') ? '&' : '?'}${qs}` : path;
}

function resolveSignal(
  callerSignal: AbortSignal | null | undefined,
  timeoutMs: number | undefined,
): AbortSignal | undefined {
  if (
    timeoutMs == null ||
    timeoutMs <= 0 ||
    typeof AbortSignal === 'undefined' ||
    typeof AbortSignal.timeout !== 'function'
  ) {
    return callerSignal ?? undefined;
  }
  const timeoutSignal = AbortSignal.timeout(timeoutMs);
  if (callerSignal && typeof AbortSignal.any === 'function') {
    return AbortSignal.any([callerSignal, timeoutSignal]);
  }
  return timeoutSignal;
}

function extractErrorFields(raw: unknown): { message?: string; code?: string; details?: unknown } {
  if (!isRecord(raw)) return {};
  return {
    message: typeof raw.message === 'string' && raw.message.trim() ? raw.message : undefined,
    code: typeof raw.code === 'string' && raw.code ? raw.code : undefined,
    details: raw.details,
  };
}

async function apiFetchEnvelope<T, TMeta = PaginationMeta>(
  path: string,
  options: ApiRequestOptions<T> = {},
): Promise<{ data: T; meta?: TMeta; message: string }> {
  const {
    query,
    body: rawBody,
    timeoutMs,
    schema,
    idempotencyKey,
    signal: callerSignal,
    headers,
    method: rawMethod,
    ...restInit
  } = options;
  const method = (rawMethod ?? 'GET').toUpperCase();
  const body = serBody(rawBody);
  const res = await fetch(appendQuery(path, query), {
    ...restInit,
    method,
    headers: buildHeaders(method, body, headers, idempotencyKey),
    body,
    signal: resolveSignal(callerSignal, timeoutMs),
    credentials: 'include',
  });
  let parsed: unknown = null;
  if (res.status !== 204) {
    if ((res.headers.get('content-type') ?? '').includes('application/json'))
      parsed = await res.json().catch(() => null);
    else {
      const text = await res.text();
      if (text)
        try {
          parsed = JSON.parse(text);
        } catch {
          parsed = { message: text };
        }
    }
  }
  const requestId = res.headers.get('x-request-id')?.trim() || undefined;
  if (!res.ok) {
    const e = extractErrorFields(parsed);
    throw new ApiError(
      e.message ?? `HTTP ${res.status} ${res.statusText}`,
      res.status,
      e.code ?? `HTTP_${res.status}`,
      e.details,
      requestId,
    );
  }
  if (isRecord(parsed)) {
    const st = parsed.status;
    if (st === 'error' || (st === false && typeof parsed.message === 'string')) {
      const e = extractErrorFields(parsed);
      throw new ApiError(
        e.message ?? 'Request failed',
        res.status,
        e.code ?? 'API_ERROR',
        e.details,
        requestId,
      );
    }
    if ((st === 'success' || st === 'ok') && 'data' in parsed) {
      const data = schema ? schema.parse(parsed.data) : (parsed.data as T);
      const message = typeof parsed.message === 'string' ? parsed.message : 'ok';
      return { data, meta: parsed.meta as TMeta | undefined, message };
    }
  }
  const data = schema ? schema.parse(parsed) : (parsed as T);
  return { data, message: 'ok' };
}

const apiFetch = async <T>(path: string, options: ApiRequestOptions<T> = {}): Promise<T> =>
  (await apiFetchEnvelope<T>(path, options)).data;
type BodyOpts<T> = Omit<ApiRequestOptions<T>, 'method' | 'body'>;
type QueryOpts<T> = Omit<ApiRequestOptions<T>, 'method' | 'query'>;
const bodyReq =
  (method: string) =>
  <T>(path: string, body?: unknown, init?: BodyOpts<T>) =>
    apiFetch<T>(path, { ...init, method, body });

export const api = {
  get: <T>(path: string, query?: ApiRequestOptions['query'], init?: QueryOpts<T>) =>
    apiFetch<T>(path, { ...init, method: 'GET', query }),
  getEnvelope: <T, TMeta = PaginationMeta>(
    path: string,
    query?: ApiRequestOptions['query'],
    init?: QueryOpts<T>,
  ) => apiFetchEnvelope<T, TMeta>(path, { ...init, method: 'GET', query }),
  post: bodyReq('POST'),
  put: bodyReq('PUT'),
  patch: bodyReq('PATCH'),
  delete: bodyReq('DELETE'),
};

export async function fetchList<T>(
  path: string,
  query?: ApiRequestOptions['query'],
  signal?: AbortSignal,
  schema?: ResponseSchema<T[]>,
): Promise<T[]> {
  const init: QueryOpts<T[]> | undefined =
    signal || schema ? { ...(signal ? { signal } : {}), ...(schema ? { schema } : {}) } : undefined;
  const data = await api.get<T[]>(path, query, init);
  return Array.isArray(data) ? data : [];
}

export async function fetchPage<T>(
  path: string,
  page: number,
  perPage: number,
  query?: ApiRequestOptions['query'],
  signal?: AbortSignal,
  schema?: ResponseSchema<T[]>,
): Promise<{ items: T[]; meta: PaginationMeta }> {
  const init: QueryOpts<T[]> | undefined =
    signal || schema ? { ...(signal ? { signal } : {}), ...(schema ? { schema } : {}) } : undefined;
  const res = await api.getEnvelope<T[]>(path, { page, per_page: perPage, ...query }, init);
  const items = Array.isArray(res.data) ? res.data : [];
  return { items, meta: res.meta ?? { page, per_page: perPage, total: items.length } };
}

export interface StreamSSECallbacks<TEvent> {
  onEvent: (event: TEvent) => void;
  onComplete?: () => void;
  schema?: ResponseSchema<TEvent>;
}

export async function streamSSE<TEvent>(
  path: string,
  body: unknown,
  callbacks: StreamSSECallbacks<TEvent>,
  signal?: AbortSignal,
  extraHeaders?: HeadersInit,
): Promise<void> {
  const serialized = serBody(body);
  const merged = new Headers(extraHeaders);
  merged.set('Accept', 'text/event-stream');
  const res = await fetch(path, {
    method: 'POST',
    headers: buildHeaders('POST', serialized, merged),
    body: serialized,
    credentials: 'include',
    signal,
  });
  const requestId = res.headers.get('x-request-id')?.trim() || undefined;
  if (!res.ok || !res.body) {
    const e = res.ok ? {} : extractErrorFields(await res.json().catch(() => null));
    throw res.ok
      ? new ApiError(
          'Server did not return a readable event stream',
          500,
          'STREAM_UNAVAILABLE',
          undefined,
          requestId,
        )
      : new ApiError(
          e.message ?? `HTTP ${res.status} ${res.statusText}`,
          res.status,
          e.code ?? `HTTP_${res.status}`,
          e.details,
          requestId,
        );
  }
  const reader = res.body.getReader();
  const dec = new TextDecoder('utf-8');
  let buf = '';
  let linesBuf: string[] = [];
  const flush = () => {
    if (!linesBuf.length) return;
    const raw = linesBuf.join('\n').trim();
    linesBuf = [];
    if (!raw || raw === '[DONE]') return;
    let decoded: unknown;
    try {
      decoded = JSON.parse(raw);
    } catch {
      /* ignore non-JSON heartbeat */
      return;
    }
    const event = callbacks.schema ? callbacks.schema.parse(decoded) : (decoded as TEvent);
    callbacks.onEvent(event);
  };
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const lines = buf.split(/\r?\n/);
      buf = lines.pop() ?? '';
      for (const line of lines) {
        if (line === '') flush();
        else if (line.startsWith('data:')) linesBuf.push(line.slice(5).trimStart());
      }
    }
    buf += dec.decode();
    if (buf.startsWith('data:')) linesBuf.push(buf.slice(5).trimStart());
    flush();
    callbacks.onComplete?.();
  } catch (err) {
    if (signal?.aborted) return;
    throw err instanceof Error ? err : new Error(String(err));
  } finally {
    reader.releaseLock();
  }
}
