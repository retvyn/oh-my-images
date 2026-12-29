import * as React from 'react';
import { ApiError } from '@/lib/api';
import { toggleSet } from '@/lib/utils';

type Rec = Record<string, unknown>;

export function useDebouncedValue<T>(value: T, delay = 300): T {
  const [debounced, setDebounced] = React.useState(value);
  React.useEffect(() => {
    const id = window.setTimeout(() => setDebounced(value), delay);
    return () => window.clearTimeout(id);
  }, [value, delay]);
  return debounced;
}

export function useSelection(initial?: Iterable<string>) {
  const [selected, setSelected] = React.useState<Set<string>>(() =>
    initial ? new Set(initial) : new Set(),
  );
  const toggle = React.useCallback((id: string) => setSelected((prev) => toggleSet(prev, id)), []);
  const toggleAll = React.useCallback((ids: readonly string[]) => {
    setSelected((prev) =>
      ids.length > 0 && ids.every((id) => prev.has(id)) ? new Set() : new Set(ids),
    );
  }, []);
  const clear = React.useCallback(() => setSelected((prev) => (prev.size ? new Set() : prev)), []);
  return { selected, setSelected, toggle, toggleAll, clear, count: selected.size };
}

export type SubmitState =
  { status: 'idle' } | { status: 'submitting' } | { status: 'error'; error: string };

export function useSubmit() {
  const [state, setState] = React.useState<SubmitState>({ status: 'idle' });
  const busyRef = React.useRef(false);
  const setError = React.useCallback((msg: string | null) => {
    setState(msg ? { status: 'error', error: msg } : { status: 'idle' });
  }, []);
  const run = React.useCallback(
    async <R>(fn: () => Promise<R>, onErr?: (err: unknown) => void): Promise<R | undefined> => {
      if (busyRef.current) return undefined;
      busyRef.current = true;
      setState({ status: 'submitting' });
      try {
        const res = await fn();
        setState({ status: 'idle' });
        return res;
      } catch (err) {
        setState({ status: 'error', error: err instanceof ApiError ? err.message : String(err) });
        onErr?.(err);
        return undefined;
      } finally {
        busyRef.current = false;
      }
    },
    [],
  );
  return {
    state,
    busy: state.status === 'submitting',
    error: state.status === 'error' ? state.error : null,
    setError,
    run,
  };
}

function isInitFn<D extends Rec>(init: D | (() => D)): init is () => D {
  return typeof init === 'function';
}

export function useDraft<D extends Rec>(init: D | (() => D)) {
  const initRef = React.useRef(init);
  const [v, setV] = React.useState<D>(() => (isInitFn(init) ? init() : init));
  const set = React.useCallback(
    <K extends keyof D>(k: K, val: D[K]) => setV((p) => ({ ...p, [k]: val })),
    [],
  );
  const setRaw = React.useCallback(
    (k: string, val: unknown) => setV((p) => ({ ...p, [k]: val })),
    [],
  );
  const patch = React.useCallback((u: Partial<D>) => setV((p) => ({ ...p, ...u })), []);
  const reset = React.useCallback((next?: D) => {
    if (next !== undefined) {
      setV(next);
      return;
    }
    const base = initRef.current;
    setV(isInitFn(base) ? base() : base);
  }, []);
  return { v, set, patch, reset, setV, bind: { values: v, onChange: setRaw } };
}

export type EntityModalState<TItem> =
  { status: 'closed' } | { status: 'create' } | { status: 'edit'; item: TItem };

export function useEntityModal<TItem, D extends Rec>(init: (row: TItem | null) => D) {
  const [state, setState] = React.useState<EntityModalState<TItem>>({ status: 'closed' });
  const initRef = React.useRef(init);
  React.useEffect(() => {
    initRef.current = init;
  });
  const draft = useDraft<D>(() => init(null));
  const { setV } = draft;
  const openFor = React.useCallback(
    (row: TItem | null) => {
      setV(initRef.current(row));
      setState(row === null ? { status: 'create' } : { status: 'edit', item: row });
    },
    [setV],
  );
  const close = React.useCallback(() => setState({ status: 'closed' }), []);
  const setOpen = React.useCallback((next: boolean) => {
    setState((prev) =>
      !next ? { status: 'closed' } : prev.status === 'closed' ? { status: 'create' } : prev,
    );
  }, []);
  const open = state.status !== 'closed';
  const editing = state.status === 'edit' ? state.item : null;
  return {
    state,
    open,
    setOpen,
    editing,
    draft,
    openFor,
    close,
    modalProps: { open, onOpenChange: setOpen },
  };
}
