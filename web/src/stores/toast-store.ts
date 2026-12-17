import { create } from 'zustand';
import { ApiError } from '@/lib/api';

export type ToastItem = {
  id: string;
  title?: string;
  description?: string;
  variant?: 'default' | 'success' | 'destructive';
  duration?: number;
};

let toastSeq = 0;
const timers = new Map<string, number>();

const clearToastTimer = (id: string) => {
  const handle = timers.get(id);
  if (handle !== undefined) {
    window.clearTimeout(handle);
    timers.delete(id);
  }
};

export const useToastStore = create<{
  toasts: ToastItem[];
  push: (it: Omit<ToastItem, 'id'>) => string;
  dismiss: (id: string) => void;
}>((set, get) => ({
  toasts: [],
  push: (it) => {
    const id = `omi-toast-${++toastSeq}`;
    set((s) => {
      const dropped = s.toasts.slice(0, -4);
      for (const old of dropped) clearToastTimer(old.id);
      return { toasts: [...s.toasts.slice(-4), { ...it, id }] };
    });
    const handle = window.setTimeout(() => {
      timers.delete(id);
      get().dismiss(id);
    }, it.duration ?? 4000);
    timers.set(id, handle);
    return id;
  },
  dismiss: (id) => {
    clearToastTimer(id);
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
  },
}));

export const toast = (it: Omit<ToastItem, 'id'>) => useToastStore.getState().push(it);
export const showErrorToast = (title: string, err: unknown) =>
  toast({
    variant: 'destructive',
    title,
    description: err instanceof ApiError ? err.message : String(err),
  });
