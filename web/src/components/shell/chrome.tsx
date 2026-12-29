import { onlineManager, useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, Navigate, useLocation, useNavigate } from 'react-router';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { hasAdminPerm } from '@/lib/admin-permissions';
import { isAndroidApp, openServerSettings } from '@/lib/android-bridge';
import { ApiError, api, type CurrentUser, fetchList } from '@/lib/api';
import { formatDateTime } from '@/lib/format';
import { setAppLanguage } from '@/lib/i18n';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';
import { useUiStore } from '@/stores/ui-store';
import {
  configsQueryOptions,
  resetAuthQueryCache,
  useApiMutation,
  useCurrentUser,
  useOptimisticMutation,
} from './queries';

type RN = React.ReactNode;

const HidePageTitleCtx = React.createContext(false);
export const HidePageTitleProvider = HidePageTitleCtx.Provider;

export const PageHeader = (p: { title: RN; actions?: RN; className?: string; children?: RN }) => {
  const hideTitle = React.useContext(HidePageTitleCtx);
  const head = hideTitle ? (
    p.actions ? (
      <div
        className={cn(
          'gap-bridge-row flex flex-wrap items-center justify-end gap-2',
          p.children === undefined && p.className,
        )}
      >
        {p.actions}
      </div>
    ) : null
  ) : (
    <div
      className={cn(
        'flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between',
        p.children === undefined && p.className,
      )}
    >
      <h1 className="type-vercel-heading text-box-trim text-foreground">{p.title}</h1>
      {p.actions && (
        <div className="gap-bridge-row flex flex-wrap items-center gap-2">{p.actions}</div>
      )}
    </div>
  );
  return p.children !== undefined ? (
    <div className={cn('space-y-stack-group', p.className)}>
      {head}
      {p.children}
    </div>
  ) : (
    head
  );
};

const ViewerChunk = React.lazy(async () => ({
  default: (await import('@/components/photo-viewer/PhotoViewer')).NavViewer,
}));
export const NavViewer = (p: React.ComponentProps<typeof ViewerChunk>) =>
  p.index === null ? null : (
    <React.Suspense
      fallback={
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-overlay">
          <I.Loader2 className="h-6 w-6 animate-spin text-foreground" />
        </div>
      }
    >
      <ViewerChunk {...p} />
    </React.Suspense>
  );

const subscribeOnline = (cb: () => void) => onlineManager.subscribe(() => cb());
const getOnlineSnapshot = () => onlineManager.isOnline();
const getServerOnlineSnapshot = () => true;

export function OfflineBanner({ className }: { className?: string }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const online = React.useSyncExternalStore(
    subscribeOnline,
    getOnlineSnapshot,
    getServerOnlineSnapshot,
  );
  React.useEffect(
    () =>
      onlineManager.subscribe((isOnline) => {
        if (isOnline) void qc.invalidateQueries({ refetchType: 'active' });
      }),
    [qc],
  );
  if (online) return null;
  return (
    <div
      role="status"
      aria-live="polite"
      className={cn(
        'animate-omi-fade-in flex items-center justify-center gap-2 border-b border-border bg-card px-4 py-2 text-xs font-medium text-foreground',
        className,
      )}
    >
      <I.WifiOff className="h-4 w-4 shrink-0 text-warning" />
      <span>{t('common.offlineNotice')}</span>
    </div>
  );
}

export const CenterCard = ({
  minH = 'min-h-[60vh]',
  className,
  ...p
}: React.ComponentProps<typeof K.Box> & { minH?: string }) => (
  <div className={cn('mx-auto flex max-w-md items-center justify-center py-8', minH, className)}>
    <K.Box {...p} className="w-full" />
  </div>
);

export const LoginGateCard = (p: {
  title: string;
  btnLabel: string;
  from?: string;
  asH1?: boolean;
  btnIcon?: K.IconLike;
}) => (
  <div className="mx-auto max-w-md py-12">
    <K.Card className="flex flex-col items-center space-y-4 p-8 text-center">
      <I.Lock className="h-6 w-6 text-muted-foreground" />
      {p.asH1 ? (
        <h1 className="type-vercel-heading text-box-trim text-foreground">{p.title}</h1>
      ) : (
        <h2 className="type-vercel-heading-sm text-box-trim text-foreground">{p.title}</h2>
      )}
      <Link
        to="/login"
        state={p.from ? { from: p.from } : undefined}
        className={K.btnClass('default', 'default', 'hit-target text-box-trim h-10 px-6')}
      >
        {K.renderIcon(p.btnIcon)}
        {p.btnLabel}
      </Link>
    </K.Card>
  </div>
);

export function RequireAuth({ children }: { children: RN }) {
  const { pathname, search } = useLocation();
  return useCurrentUser() ? (
    children
  ) : (
    <Navigate to="/login" state={{ from: pathname + search }} replace />
  );
}
export function RequireGuest({ children }: { children: RN }) {
  return useCurrentUser() ? <Navigate to="/" replace /> : children;
}
export function RequireAdmin({
  requiredPerm,
  children,
}: {
  requiredPerm?: string | readonly string[];
  children: RN;
}) {
  const { t } = useTranslation();
  const { pathname, search } = useLocation();
  const user = useCurrentUser();
  if (!user) return <Navigate to="/login" state={{ from: pathname + search }} replace />;
  const isAdminUser = user.role === 'admin';
  if (!isAdminUser || !hasAdminPerm(user, requiredPerm))
    return (
      <div className="flex min-h-[60vh] items-center justify-center p-6">
        <div className="vercel-card w-full max-w-md space-y-4 rounded-card bg-card p-6">
          <K.AlertBox variant="destructive" icon={I.ShieldAlert} title={t('auth.forbiddenTitle')}>
            {isAdminUser ? t('auth.forbiddenPageTitle') : undefined}
          </K.AlertBox>
          <Link
            to={isAdminUser ? '/admin' : '/photos'}
            className={K.btnClass('default', 'default', 'w-full rounded-full')}
          >
            {t(isAdminUser ? 'auth.backToAdmin' : 'common.backToPortal')}
          </Link>
        </div>
      </div>
    );
  return children;
}

export function resolveAvatarUrl(
  u?: { avatar_url?: string | null; avatar_key?: string | null } | null,
) {
  if (u?.avatar_url && isSafeUrl(u.avatar_url)) return u.avatar_url.trim();
  const k = u?.avatar_key?.trim().replace(/^\/+/, '');
  return k ? `/i/${k}` : undefined;
}

export function LangThemeBtns() {
  const { t, i18n } = useTranslation();
  const resolvedTheme = useUiStore((s) => s.resolvedTheme);
  const toggleTheme = useUiStore((s) => s.toggleTheme);
  return (
    <div className="gap-bridge-row flex items-center gap-2">
      <K.Button
        variant="ghost"
        size="sm"
        icon={I.Globe}
        aria-label={t('common.language')}
        className="hit-target text-box-trim gap-2 px-2 text-xs font-normal"
        onClick={() => void setAppLanguage(i18n.language === 'zh-CN' ? 'en-US' : 'zh-CN')}
      >
        <span className="text-box-trim hidden sm:inline">
          {i18n.language === 'zh-CN' ? 'EN' : '中文'}
        </span>
      </K.Button>
      <K.Button
        variant="ghost"
        size="icon-sm"
        icon={<K.MorphIcon swapped={resolvedTheme === 'dark'} a={I.Moon} b={I.Sun} />}
        label={t(resolvedTheme === 'dark' ? 'common.lightMode' : 'common.darkMode')}
        className="hit-target"
        onClick={toggleTheme}
      />
    </div>
  );
}

export function UserAccountMenu(p: {
  user?: CurrentUser | null;
  fallbackName?: string;
  items: K.RowMenuItem[];
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const navigate = useNavigate();
  const mut = useApiMutation();
  const label = p.user?.nickname || p.user?.username || p.fallbackName || 'User';
  const logout = () =>
    mut.fire(async () => {
      try {
        await api.post('/api/v1/logout');
      } catch (err) {
        if (!(err instanceof ApiError && err.httpStatus === 401)) {
          throw err;
        }
      }
      qc.setQueryData(configsQueryOptions.queryKey, (old) => (old ? { ...old, user: null } : old));
      await resetAuthQueryCache(qc);
      await qc.invalidateQueries({ queryKey: configsQueryOptions.queryKey });
      void navigate('/login');
    });
  return (
    <K.Menu
      className="vercel-elevated w-52"
      trigger={(tp) => (
        <K.Button
          {...tp}
          variant="ghost"
          size="sm"
          className="hit-target h-8 gap-2 rounded-full pl-1 pr-2"
        >
          <K.UserAvatar
            src={resolveAvatarUrl(p.user)}
            name={label}
            alt={p.user?.username || label}
            className="h-6 w-6"
          />
          <span className="text-box-trim hidden max-w-24 truncate text-xs font-medium text-foreground md:inline">
            {label}
          </span>
        </K.Button>
      )}
      header={
        <div className="font-normal">
          <p className="text-box-trim text-xs font-medium text-foreground">
            {p.user?.username || label}
          </p>
          {p.user?.email && (
            <p className="truncate text-xs text-muted-foreground">{p.user.email}</p>
          )}
        </div>
      }
      items={[
        ...p.items,
        ...(isAndroidApp()
          ? [
              {
                id: 'switch-server',
                label: t('common.switchServer'),
                icon: I.ArrowLeftRight,
                sep: true,
                onClick: () => {
                  openServerSettings();
                },
              } satisfies K.RowMenuItem,
            ]
          : []),
        {
          label: t('common.logout'),
          icon: I.LogOut,
          destructive: true,
          sep: true,
          onClick: logout,
        },
      ]}
    />
  );
}

export function NotifPopover({ scope, userId }: { scope: 'user' | 'admin'; userId?: string }) {
  const { t, i18n } = useTranslation();
  const base = `/api/v1/${scope}/notifications`;
  const qk = [scope, 'notifications'] as const;
  const queryKey = [...qk, userId ?? 'guest'] as const;
  const { open, hasPopover, triggerRef, triggerProps, popoverProps, panelClassName } =
    K.useAnchorPopover('end');
  const list =
    useQuery({
      queryKey,
      enabled: Boolean(userId),
      staleTime: 30_000,
      retry: false,
      queryFn: ({ signal }) =>
        fetchList<T.NotificationItem>(base, { page: 1, per_page: 20 }, signal),
    }).data ?? [];
  const markRead = useOptimisticMutation<T.NotificationItem[], void>({
    queryKey,
    invalidateKeys: [qk],
    silentError: true,
    mutationFn: () => api.put(`${base}/read`),
    update: (old) => {
      const now = new Date().toISOString();
      return old.map((n) => (n.read_at ? n : { ...n, read_at: now }));
    },
  });
  const unread = list.filter((n) => !n.read_at).length;
  return (
    <>
      <K.Button
        {...triggerProps}
        variant="ghost"
        size="icon-sm"
        label={t('notifications.title')}
        className="hit-target relative"
      >
        <I.Bell className="h-4 w-4" />
        <span
          aria-hidden="true"
          className={cn(
            'pointer-events-none absolute right-1 top-1 h-2 w-2 rounded-full bg-control-active ring-2 ring-background transition-[opacity,transform] duration-150',
            unread > 0 ? 'scale-100 opacity-100' : 'scale-0 opacity-0',
          )}
        />
      </K.Button>
      <K.AnchorPopoverPortal triggerRef={triggerRef} enabled={!hasPopover}>
        <div {...popoverProps} className={cn(panelClassName, 'vercel-elevated w-80 p-0')}>
          {open && (
            <>
              <div className="gap-bridge-row flex items-center justify-between gap-2 border-b border-border px-4 py-2">
                <div className="flex items-center gap-2">
                  <span className="text-box-trim text-xs font-medium text-foreground">
                    {t('notifications.title')}
                  </span>
                  {unread > 0 && (
                    <K.Badge variant="secondary" className="text-box-trim tabular-nums">
                      {unread}
                    </K.Badge>
                  )}
                </div>
                {unread > 0 && (
                  <button
                    type="button"
                    disabled={markRead.isPending}
                    className="hit-target text-box-trim inline-flex items-center text-xs font-normal text-muted-foreground transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98] disabled:opacity-50"
                    onClick={() => markRead.mutate()}
                  >
                    {t('notifications.markAllRead')}
                  </button>
                )}
              </div>
              <div className="max-h-72 overflow-y-auto overscroll-contain">
                {!list.length ? (
                  <p className="py-8 text-center text-xs text-muted-foreground">
                    {t('notifications.empty')}
                  </p>
                ) : (
                  <div className="divide-y divide-border">
                    {list.slice(0, 20).map((n) => {
                      const body =
                        typeof n.data?.body === 'string' && n.data.body
                          ? n.data.body
                          : typeof n.data?.message === 'string' && n.data.message
                            ? n.data.message
                            : typeof n.data?.content === 'string'
                              ? n.data.content
                              : '';
                      return (
                        <div
                          key={n.id}
                          className={cn('px-4 py-2 text-xs', !n.read_at && 'bg-accent/30')}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-box-trim font-medium text-foreground">
                              {typeof n.data?.title === 'string' && n.data.title
                                ? n.data.title
                                : n.type}
                            </span>
                            <span className="shrink-0 text-muted-foreground tabular-nums">
                              {formatDateTime(n.created_at, i18n.language)}
                            </span>
                          </div>
                          {body && (
                            <p className="mt-1 whitespace-pre-wrap text-muted-foreground">{body}</p>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </>
          )}
        </div>
      </K.AnchorPopoverPortal>
    </>
  );
}
