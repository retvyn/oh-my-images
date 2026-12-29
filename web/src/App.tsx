import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { BrowserRouter, Navigate, Route, Routes, useLocation } from 'react-router';
import { ErrorBoundary } from '@/components/ErrorBoundary';
import { RequireAdmin, RequireAuth, RequireGuest } from '@/components/shell/chrome';
import { configsQueryOptions, useConfigs, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { HomePage } from '@/features/portal/HomePage';
import { PortalLayout } from '@/features/portal/PortalLayout';
import { firstPermittedAdminRoute, hasAdminPerm } from '@/lib/admin-permissions';
import { isAndroidApp, openServerSettings } from '@/lib/android-bridge';
import { safeDecodeURIComponent } from '@/lib/utils';
import {
  ADMIN_ROUTES,
  AdminDashboardPage,
  AdminDriverPage,
  AUTH_STAGE_ROUTES,
  AuthStageLayoutPage,
  DRIVER_ROUTES,
  InstallerLazyPage,
  PUBLIC_PORTAL_ROUTES,
  prefetchRoute,
  type RouteGuard,
  WORKSPACE_USER_ROUTES,
  WorkspaceLayoutPage,
} from '@/routes';
import { applyModularAppearance, useUiStore } from '@/stores/ui-store';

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

function AdminIndexRoute() {
  const user = useCurrentUser();
  if (hasAdminPerm(user, 'dashboard:read')) {
    return <AdminDashboardPage />;
  }
  const fallback = firstPermittedAdminRoute(user);
  if (fallback && fallback !== '/admin' && fallback !== '/admin/dashboard') {
    return <Navigate to={fallback} replace />;
  }
  return (
    <RequireAdmin requiredPerm="dashboard:read">
      <AdminDashboardPage />
    </RequireAdmin>
  );
}

function BootstrapShellSkeleton({ isAdmin }: { isAdmin: boolean }) {
  if (isAdmin) {
    return (
      <div className="flex min-h-dvh bg-background">
        <aside className="hidden w-60 shrink-0 border-r border-border bg-card p-4 lg:block">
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
    <div className="flex min-h-dvh flex-col bg-stage-bg text-stage-fg">
      <header className="sticky top-0 z-40 w-full border-b border-stage-hairline bg-stage-bg/85">
        <div className="mx-auto flex h-16 max-w-[1280px] items-center justify-between gap-2 px-4 sm:px-6">
          <K.Skeleton className="h-6 w-28" />
          <div className="flex items-center gap-3">
            <K.Skeleton className="hidden h-6 w-40 md:block" />
            <K.Skeleton className="h-9 w-24 rounded-button" />
          </div>
        </div>
      </header>
      <main className="mx-auto flex w-full max-w-[1280px] flex-1 flex-col items-start gap-5 px-4 pt-14 pb-12 sm:px-6 sm:pt-20">
        <K.Skeleton className="h-16 w-96 max-w-full" />
        <K.Skeleton className="h-5 w-80 max-w-full" />
        <div className="flex items-center gap-4 pt-2">
          <K.Skeleton className="h-11 w-36 rounded-button" />
          <K.Skeleton className="h-5 w-28" />
        </div>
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
  const resolvedTheme = useUiStore((s) => s.resolvedTheme);

  React.useLayoutEffect(() => {
    void pathname;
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
      document.querySelector('[data-admin-shell="true"] main')?.scrollTo(0, 0);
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
    applyDefault(cfg.appearance?.default_color_mode);
    applyModularAppearance(cfg.appearance?.modular_config, resolvedTheme);
  }, [cfg, applyDefault, resolvedTheme]);

  const title = cfg?.site?.name || cfg?.site?.title;

  if (isLoading) {
    return <BootstrapShellSkeleton isAdmin={pathname.startsWith('/admin')} />;
  }
  if (isError || !cfg)
    return (
      <Centered cls="min-h-dvh bg-background">
        <div className="key-card w-full max-w-md space-y-4 rounded-card bg-card p-6">
          <K.ErrAlert
            title={t('common.connectionErrorTitle')}
            msg={error?.message || t('common.connectionErrorDesc')}
          />
          <div className="space-y-2">
            <K.Button className="w-full" icon={I.RefreshCw} onClick={() => void refetch()}>
              {t('common.retry')}
            </K.Button>
            {isAndroidApp() && (
              <K.Button
                variant="outline"
                className="w-full"
                icon={I.ArrowLeftRight}
                onClick={() => {
                  openServerSettings();
                }}
              >
                {t('common.switchServer')}
              </K.Button>
            )}
          </div>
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

          {/* Dedicated Constellation Auth Stage (persistent Canvas across /login /register /reset-password /oauth/callback) */}
          <Route element={layoutBoundary(<AuthStageLayoutPage />)}>
            {AUTH_STAGE_ROUTES.map(({ path, Component, guard: g }) => (
              <Route key={path} path={path} element={pageBoundary(guard(Component, g))} />
            ))}
          </Route>

          {/* Smooth User Ablation Redirects -> Unified /settings/* Hub */}
          <Route path="/profile" element={<Navigate to="/settings/profile" replace />} />
          <Route path="/user/profile" element={<Navigate to="/settings/profile" replace />} />
          <Route path="/tokens" element={<Navigate to="/settings/tokens" replace />} />
          <Route path="/user/tokens" element={<Navigate to="/settings/tokens" replace />} />

          {/* Frontend Portal Shell (Public Pages + Upload + Personal Library + User Settings — strictly separated from /admin) */}
          <Route element={layoutBoundary(<PortalLayout />)}>
            <Route index element={pageBoundary(<HomePage />)} />
            {PUBLIC_PORTAL_ROUTES.map(({ path, Component, guard: g }) => (
              <Route key={path} path={path} element={pageBoundary(guard(Component, g))} />
            ))}
            {WORKSPACE_USER_ROUTES.map(({ path, Component, guard: g }) => (
              <Route key={path} path={path} element={pageBoundary(guard(Component, g))} />
            ))}
          </Route>

          {/* Dedicated Admin Backend Console Shell (strictly /admin/* only) */}
          <Route
            path="/admin"
            element={layoutBoundary(
              <RequireAdmin>
                <WorkspaceLayoutPage />
              </RequireAdmin>,
            )}
          >
            <Route index element={pageBoundary(<AdminIndexRoute />)} />

            {/* Smooth Admin Ablation Redirects -> Modular Appearance Studio SSOT */}
            <Route
              path="themes"
              element={<Navigate to="/admin/appearance?tab=appearance" replace />}
            />
            <Route path="pages" element={<Navigate to="/admin/appearance?tab=blocks" replace />} />
            <Route
              path="settings/appearance"
              element={<Navigate to="/admin/appearance?tab=appearance" replace />}
            />
            <Route
              path="site-assets"
              element={<Navigate to="/admin/appearance?tab=assets" replace />}
            />

            {DRIVER_ROUTES.map(({ category, titleKey, supportsTestSend }) => (
              <Route
                key={category}
                path={`drivers/${category}`}
                element={pageBoundary(
                  <RequireAdmin requiredPerm="drivers:manage">
                    <AdminDriverPage key={category} {...{ category, titleKey, supportsTestSend }} />
                  </RequireAdmin>,
                )}
              />
            ))}
            {ADMIN_ROUTES.map(({ path, Component, requiredPerm }) => (
              <Route
                key={path}
                path={path}
                element={pageBoundary(
                  <RequireAdmin requiredPerm={requiredPerm}>
                    <Component />
                  </RequireAdmin>,
                )}
              />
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
