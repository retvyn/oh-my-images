import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { BrowserRouter, Navigate, Route, Routes, useLocation } from 'react-router';
import { ErrorBoundary } from '@/components/ErrorBoundary';
import { RequireAdmin, RequireAuth, RequireGuest } from '@/components/shell/chrome';
import { configsQueryOptions, useConfigs } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { HomePage } from '@/features/portal/HomePage';
import { PortalLayout } from '@/features/portal/PortalLayout';
import { safeDecodeURIComponent } from '@/lib/utils';
import {
  ADMIN_ROUTES,
  AdminDashboardPage,
  AdminDriverPage,
  AdminLayoutPage,
  DRIVER_ROUTES,
  InstallerLazyPage,
  PORTAL_ROUTES,
  prefetchRoute,
  type RouteGuard,
} from '@/routes';
import { applyThemeTokens, useUiStore } from '@/stores/ui-store';

type Comp = React.ComponentType;

const qc = new QueryClient({
  defaultOptions: { queries: { refetchOnWindowFocus: false, retry: 1, staleTime: 30_000 } },
});
void qc.prefetchQuery(configsQueryOptions);
if (typeof window !== 'undefined') prefetchRoute(window.location.pathname);

const ADMIN_SKELETON_KEYS = ['s1', 's2', 's3', 's4', 's5', 's6'] as const;

const Centered = ({ cls, children }: { cls: string; children: React.ReactNode }) => (
  <div className={`flex items-center justify-center p-6 ${cls}`}>{children}</div>
);

const pageGroupKey = (pathname: string) =>
  pathname.startsWith('/admin/settings') &&
  pathname !== '/admin/settings/tiering' &&
  pathname !== '/admin/settings/queues'
    ? '/admin/settings'
    : pathname;

function BootstrapShellSkeleton({ isAdmin }: { isAdmin: boolean }) {
  if (isAdmin) {
    return (
      <div className="flex min-h-dvh bg-background">
        <aside className="hidden w-56 shrink-0 border-r border-border bg-card p-4 lg:block">
          <K.Skeleton className="mb-6 h-6 w-28" />
          <div className="space-y-3">
            {ADMIN_SKELETON_KEYS.map((k) => (
              <K.Skeleton key={k} className="h-8 w-full" />
            ))}
          </div>
        </aside>
        <div className="flex min-w-0 flex-1 flex-col">
          <header className="flex h-14 items-center justify-between border-b border-border bg-card px-6">
            <K.Skeleton className="h-5 w-32" />
            <K.Skeleton className="h-7 w-24" />
          </header>
          <main className="flex-1 p-6">
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <K.Skeleton className="h-44 w-full rounded-card" />
              <K.Skeleton className="h-44 w-full rounded-card" />
            </div>
          </main>
        </div>
      </div>
    );
  }
  return (
    <div className="flex min-h-dvh flex-col bg-background">
      <header className="glass-nav sticky top-0 z-40 w-full">
        <div className="mx-auto flex h-14 max-w-[1200px] items-center justify-between gap-2 px-4 sm:px-6">
          <K.Skeleton className="h-6 w-28" />
          <div className="flex items-center gap-3">
            <K.Skeleton className="hidden h-6 w-40 md:block" />
            <K.Skeleton className="h-8 w-20 rounded-full" />
          </div>
        </div>
      </header>
      <main className="mx-auto flex w-full max-w-[1200px] flex-1 flex-col items-start gap-5 px-4 pt-14 pb-12 sm:px-6 sm:pt-20">
        <K.Skeleton className="h-14 w-96 max-w-full" />
        <K.Skeleton className="h-5 w-80 max-w-full" />
        <div className="flex items-center gap-4 pt-1">
          <K.Skeleton className="h-10 w-32" />
          <K.Skeleton className="h-5 w-28" />
        </div>
        <K.Skeleton className="mt-6 aspect-[16/10] w-full rounded-card" />
      </main>
    </div>
  );
}

const guard = (El: Comp, g: RouteGuard) => {
  const Wrap = g === 'auth' ? RequireAuth : g === 'guest' ? RequireGuest : React.Fragment;
  return (
    <Wrap>
      <El />
    </Wrap>
  );
};

function BootstrapRouter() {
  const { t } = useTranslation();
  const { pathname, hash } = useLocation();
  const { data: cfg, isLoading, isError, error, refetch } = useConfigs();
  const sync = useUiStore((s) => s.syncSystemTheme);
  const applyDefault = useUiStore((s) => s.applyServerDefaultTheme);

  React.useLayoutEffect(() => {
    if (hash) {
      const targetId = safeDecodeURIComponent(hash.slice(1));
      const jump = () => {
        const el = document.getElementById(targetId);
        if (el && typeof el.scrollIntoView === 'function') {
          el.scrollIntoView({ behavior: 'smooth', block: 'start' });
          return true;
        }
        return false;
      };
      if (!jump()) {
        const raf = window.requestAnimationFrame(() => {
          jump();
        });
        return () => window.cancelAnimationFrame(raf);
      }
      return undefined;
    }
    window.scrollTo(0, 0);
    if (pathname.startsWith('/admin')) {
      document.querySelector('[data-admin-style] main')?.scrollTo(0, 0);
    }
    return undefined;
  }, [pathname, hash]);

  React.useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    mq.addEventListener('change', sync);
    return () => mq.removeEventListener('change', sync);
  }, [sync]);

  React.useLayoutEffect(() => {
    if (!cfg) return;
    applyThemeTokens(cfg.theme?.payload?.css_vars);
    applyDefault(cfg.appearance?.default_color_mode);
  }, [cfg, applyDefault]);

  const title = cfg?.site?.name || cfg?.site?.title;

  if (isLoading) return <BootstrapShellSkeleton isAdmin={pathname.startsWith('/admin')} />;
  if (isError || !cfg)
    return (
      <Centered cls="min-h-screen bg-background">
        <div className="key-card w-full max-w-md space-y-4 rounded-card bg-card p-6">
          <K.ErrAlert
            title={t('common.connectionErrorTitle')}
            msg={error?.message || t('common.connectionErrorDesc')}
          />
          <K.Button className="w-full" icon={I.RefreshCw} onClick={() => void refetch()}>
            {t('common.retry')}
          </K.Button>
        </div>
      </Centered>
    );

  const isInst = pathname === '/install' || pathname.startsWith('/install/');
  if (!cfg.installed && !isInst) return <Navigate to="/install" replace />;
  if (cfg.installed && isInst) return <Navigate to="/" replace />;

  const layoutBoundary = (el: React.ReactNode) => (
    <ErrorBoundary resetKey={pathname}>{el}</ErrorBoundary>
  );
  const pageKey = pageGroupKey(pathname);
  const pageBoundary = (el: React.ReactNode) => (
    <ErrorBoundary key={pageKey} resetKey={pathname}>
      {el}
    </ErrorBoundary>
  );

  return (
    <>
      {title && <title>{title}</title>}
      <React.Suspense
        fallback={
          <Centered cls="min-h-[60vh]">
            <K.Skeleton className="h-28 w-full max-w-md rounded-card" />
          </Centered>
        }
      >
        <Routes>
          <Route path="/install/*" element={pageBoundary(<InstallerLazyPage />)} />
          <Route element={layoutBoundary(<PortalLayout />)}>
            <Route index element={pageBoundary(<HomePage />)} />
            {PORTAL_ROUTES.map(({ path, Component, guard: g }) => (
              <Route key={path} path={path} element={pageBoundary(guard(Component, g))} />
            ))}
          </Route>
          <Route
            path="/admin"
            element={layoutBoundary(
              <RequireAdmin>
                <AdminLayoutPage />
              </RequireAdmin>,
            )}
          >
            <Route index element={pageBoundary(<AdminDashboardPage />)} />
            {DRIVER_ROUTES.map(({ category, titleKey, supportsTestSend }) => (
              <Route
                key={category}
                path={`drivers/${category}`}
                element={pageBoundary(
                  <AdminDriverPage key={category} {...{ category, titleKey, supportsTestSend }} />,
                )}
              />
            ))}
            {ADMIN_ROUTES.map(({ path, Component }) => (
              <Route key={path} path={path} element={pageBoundary(<Component />)} />
            ))}
            <Route path="*" element={<Navigate to="/admin" replace />} />
          </Route>
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes>
      </React.Suspense>
    </>
  );
}

export const App = () => (
  <ErrorBoundary>
    <QueryClientProvider client={qc}>
      <BrowserRouter>
        <BootstrapRouter />
      </BrowserRouter>
      <K.Toaster />
    </QueryClientProvider>
  </ErrorBoundary>
);
