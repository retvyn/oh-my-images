type PrefetchFn = (path: string) => void;

let handler: PrefetchFn | null = null;

export function registerPrefetch(fn: PrefetchFn): void {
  handler = fn;
}

export function prefetchRoute(path: string): void {
  handler?.(path);
}
