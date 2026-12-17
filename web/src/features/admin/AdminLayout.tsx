import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, Outlet, useLocation, useNavigate } from 'react-router';
import {
  HidePageTitleProvider,
  LangThemeBtns,
  NotifPopover,
  OfflineBanner,
  UserAccountMenu,
} from '@/components/shell/chrome';
import { useConfigs, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { fetchList } from '@/lib/api';
import { formatDateTime } from '@/lib/format';
import { prefetchRoute } from '@/lib/prefetch';
import { safeStorage } from '@/lib/storage';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;
const SIDEBAR_KEY = 'omi_admin_sidebar_collapsed';
const camel = (s: string) => s.replace(/-([a-z])/g, (_, c: string) => c.toUpperCase());
const NAV_ICONS: Record<string, IconCmp> = {
  dashboard: I.BarChart3,
  users: I.Users,
  groups: I.ShieldCheck,
  storages: I.HardDrive,
  'driver-handle': I.Sliders,
  'driver-process': I.CloudCog,
  'driver-scan': I.ShieldAlert,
  'driver-ai': I.Sparkles,
  'driver-payment': I.CreditCard,
  'driver-mail': I.Mail,
  'driver-sms': I.MessageSquare,
  'driver-oauth': I.KeyRound,
  photos: I.Image,
  'photo-exports': I.Archive,
  albums: I.FolderOpen,
  shares: I.Share2,
  violations: I.MessageSquareWarning,
  reports: I.Flag,
  plans: I.Package,
  coupons: I.Tag,
  orders: I.Receipt,
  tickets: I.Ticket,
  notices: I.Bell,
  pages: I.FileText,
  feedbacks: I.MessageSquare,
  themes: I.Palette,
  settings: I.Settings,
  tiering: I.Layers,
  queues: I.Activity,
};
const NAV_GROUPS = (
  [
    ['overview', 'dashboard'],
    ['users-access', 'users groups'],
    [
      'storage-drivers',
      'storages driver-handle driver-process driver-scan driver-ai driver-payment driver-mail driver-sms driver-oauth',
    ],
    ['media-moderation', 'photos photo-exports albums shares violations reports'],
    ['commerce-support', 'plans coupons orders tickets'],
    ['content-ops', 'notices pages feedbacks'],
    ['system-lakehouse', 'themes settings tiering queues'],
  ] as const
).map(([gid, raw]) => ({
  gid,
  gKey: camel(gid),
  items: raw.split(' ').map((id) => ({
    id,
    Icon: NAV_ICONS[id] ?? I.Settings,
    to:
      id === 'dashboard'
        ? '/admin'
        : id.startsWith('driver-')
          ? `/admin/drivers/${id.slice(7)}`
          : `/admin/${id}`,
    lKey: camel(id),
    end: id === 'dashboard',
  })),
}));
const ALL_NAV = NAV_GROUPS.flatMap((g) => g.items);
const ALIASES: Record<string, string> = {
  '/admin/dashboard': 'dashboard',
  '/admin/settings/tiering': 'tiering',
  '/admin/settings/queues': 'queues',
};
const findNav = (pathname: string) => {
  const clean = pathname.replace(/\/+$/, '') || '/admin';
  const alias = ALIASES[clean];
  return alias
    ? ALL_NAV.find((i) => i.id === alias)
    : (ALL_NAV.find((i) => i.to === clean) ??
        ALL_NAV.find((i) => !i.end && clean.startsWith(`${i.to}/`)));
};

const readSidebarCollapsed = () => safeStorage.get(SIDEBAR_KEY) === 'true';

const Sidebar = React.memo(function Sidebar(p: {
  collapsed: boolean;
  siteName: string;
  logoUrl?: string;
  onNav?: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex h-full flex-col bg-background text-foreground">
      <div
        className={cn(
          'flex h-16 shrink-0 items-center border-b border-border in-data-[admin-style=compact]:h-12',
          p.collapsed ? 'justify-center px-2' : 'justify-between px-4',
        )}
      >
        <K.Tooltip content={p.siteName} side="right" disabled={!p.collapsed}>
          <Link
            to="/admin"
            aria-label={p.collapsed ? p.siteName : undefined}
            onClick={p.onNav}
            className={cn(
              'hit-target flex min-w-0 items-center gap-2 rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
              p.collapsed && 'h-8 w-8 justify-center',
            )}
          >
            <K.BrandLogo src={p.logoUrl} className="h-5 w-5 shrink-0" />
            {!p.collapsed && (
              <span className="text-box-trim truncate py-1 text-sm font-medium tracking-[-0.01em] text-foreground">
                {p.siteName}
              </span>
            )}
          </Link>
        </K.Tooltip>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
        <nav
          aria-label="Admin navigation"
          className={cn(
            'py-4 in-data-[admin-style=compact]:space-y-4 in-data-[admin-style=compact]:py-3',
            p.collapsed ? 'space-y-4 px-2' : 'space-y-6 px-3',
          )}
        >
          {NAV_GROUPS.map(({ gid, gKey, items }) => (
            <div key={gid} className="space-y-2">
              {!p.collapsed && (
                <p className="type-vercel-mono text-box-trim px-3 text-muted-foreground">
                  {t(`admin.groups.${gKey}`)}
                </p>
              )}
              <div className="gap-bridge-col flex flex-col gap-1">
                {items.map(({ id, to, lKey, Icon, end }) => {
                  const lbl = t(`admin.nav.${lKey}`);
                  return (
                    <K.Tooltip key={id} content={lbl} side="right" disabled={!p.collapsed}>
                      <NavLink
                        to={to}
                        end={end}
                        aria-label={p.collapsed ? lbl : undefined}
                        onClick={p.onNav}
                        onPointerEnter={() => prefetchRoute(to)}
                        onFocus={() => prefetchRoute(to)}
                        className={({ isActive }) =>
                          cn(
                            'hit-target group flex items-center rounded-md text-sm font-normal transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                            p.collapsed
                              ? 'mx-auto h-8 w-8 justify-center'
                              : 'min-h-8 gap-2 px-3 py-1 in-data-[admin-style=compact]:text-xs',
                            isActive
                              ? 'bg-muted text-foreground shadow-[inset_0_0_0_1px_var(--border)]'
                              : 'text-secondary-foreground hover:bg-muted/60 hover:text-foreground',
                          )
                        }
                      >
                        {({ isActive }) => (
                          <>
                            <Icon
                              className={cn(
                                'h-4 w-4 shrink-0 transition-colors duration-150',
                                isActive
                                  ? 'text-foreground'
                                  : 'text-muted-foreground group-hover:text-foreground',
                              )}
                            />
                            {!p.collapsed && (
                              <span className="text-box-trim min-w-0 flex-1 truncate py-1">
                                {lbl}
                              </span>
                            )}
                          </>
                        )}
                      </NavLink>
                    </K.Tooltip>
                  );
                })}
              </div>
            </div>
          ))}
        </nav>
      </div>
    </div>
  );
});

const ExportsPopover = React.memo(function ExportsPopover({ userId }: { userId?: string }) {
  const { t, i18n } = useTranslation();
  const { open, triggerProps, popoverProps, panelClassName } = K.useAnchorPopover('end');
  const exportsQ = useQuery({
    queryKey: ['admin', 'exports', userId ?? 'guest'],
    enabled: open && Boolean(userId),
    queryFn: ({ signal }) =>
      fetchList<T.AdminExportItem>('/api/v2/admin/exports', undefined, signal),
    refetchInterval: (q) =>
      (q.state.data ?? []).some((e) => e.status === 'pending' || e.status === 'running')
        ? 3000
        : false,
  });
  const rows = exportsQ.data ?? [];

  return (
    <>
      <K.Button
        {...triggerProps}
        variant="ghost"
        size="icon-sm"
        icon={<K.MorphIcon swapped={open} a={I.FileDown} b={I.X} />}
        label={t('admin.exportsCenter.title')}
        className="hit-target"
      />
      <div
        {...popoverProps}
        className={cn(panelClassName, 'vercel-elevated w-80 rounded-card border-0 p-0 sm:w-96')}
      >
        {open && (
          <>
            <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-3">
              <span className="type-vercel-mono text-box-trim text-foreground">
                {t('admin.exportsCenter.title')}
              </span>
              {rows.length > 0 && (
                <span className="font-mono text-xs text-muted-foreground tabular-nums">
                  {rows.length}
                </span>
              )}
            </div>
            <div className="max-h-72 overflow-y-auto overscroll-contain">
              {!rows.length ? (
                <p className="py-12 text-center text-xs text-muted-foreground">
                  {t('admin.exportsCenter.noExports')}
                </p>
              ) : (
                <div className="divide-y divide-border">
                  {rows.map((e) => (
                    <div
                      key={e.id}
                      className="stagger-item flex items-center justify-between gap-3 px-4 py-3 text-xs"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-medium text-foreground">{e.resource_type}</span>
                          <K.Badge
                            variant="outline"
                            className="type-vercel-mono text-box-trim rounded-inset-1"
                          >
                            {e.format}
                          </K.Badge>
                          <K.Badge
                            variant={
                              e.status === 'failed'
                                ? 'destructive'
                                : e.status === 'completed'
                                  ? 'success'
                                  : 'secondary'
                            }
                            className="type-vercel-mono text-box-trim rounded-inset-1"
                          >
                            {e.status}
                          </K.Badge>
                        </div>
                        <p className="font-mono text-xs text-muted-foreground tabular-nums">
                          {formatDateTime(e.created_at, i18n.language)}
                        </p>
                      </div>
                      {e.status === 'completed' && (
                        <a
                          href={`/api/v2/admin/exports/${e.id}/download`}
                          target="_blank"
                          rel="noopener noreferrer"
                          aria-label={t('common.download')}
                          className={K.btnClass('outline', 'icon-sm', 'hit-target shrink-0')}
                        >
                          <I.Download className="h-4 w-4" />
                        </a>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </>
  );
});

export function AdminLayout() {
  const { t } = useTranslation();
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const [sidebarCollapsed, setSidebarCollapsed] = React.useState(readSidebarCollapsed);
  const [mobileSidebarOpen, setMobileSidebarOpen] = React.useState(false);

  const toggleSidebarCollapsed = React.useCallback(() => {
    setSidebarCollapsed((prev) => !prev);
  }, []);
  const didMountRef = React.useRef(false);
  React.useEffect(() => {
    if (!didMountRef.current) {
      didMountRef.current = true;
      return;
    }
    safeStorage.set(SIDEBAR_KEY, String(sidebarCollapsed));
  }, [sidebarCollapsed]);
  const closeMobile = React.useCallback(() => setMobileSidebarOpen(false), []);

  const siteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const logoUrl =
    configs?.site?.logo && isSafeUrl(configs.site.logo) ? configs.site.logo : undefined;
  const compact = configs?.appearance?.admin_style === 'compact';
  const active = findNav(pathname);
  const menuItems = React.useMemo(
    () => [
      {
        label: t('common.profile'),
        icon: I.User,
        onClick: () => void navigate('/profile'),
      },
      {
        label: t('common.backToPortal'),
        icon: I.ArrowUpRight,
        href: '/',
        external: true,
      },
    ],
    [navigate, t],
  );

  return (
    <div
      data-admin-style={compact ? 'compact' : 'comfortable'}
      className="relative flex h-dvh w-full overflow-hidden bg-background text-foreground"
    >
      {/* Rule 1: intentional instant width snap (no transition-[width] on structural sidebar). */}
      <aside
        className={cn(
          'hidden shrink-0 border-r border-border bg-background lg:block',
          sidebarCollapsed ? 'w-16' : 'w-60',
        )}
      >
        <Sidebar collapsed={sidebarCollapsed} siteName={siteName} logoUrl={logoUrl} />
      </aside>
      <K.Modal
        side="left"
        open={mobileSidebarOpen}
        onOpenChange={setMobileSidebarOpen}
        hideClose
        srHeader
        title={t('admin.title')}
        className="vercel-elevated w-60 rounded-none p-0"
      >
        <Sidebar collapsed={false} siteName={siteName} logoUrl={logoUrl} onNav={closeMobile} />
      </K.Modal>
      <div className="flex min-w-0 flex-1 flex-col overflow-hidden bg-background">
        <header className="sticky top-0 z-20 flex h-16 shrink-0 items-center justify-between gap-4 border-b border-border bg-background/80 px-page-x backdrop-blur-xl sm:px-page-x-lg in-data-[admin-style=compact]:h-12">
          <div className="flex min-w-0 items-center gap-3">
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={<K.MorphIcon swapped={mobileSidebarOpen} a={I.Menu} b={I.X} />}
              label={t(mobileSidebarOpen ? 'admin.collapseSidebar' : 'admin.expandSidebar')}
              className="hit-target lg:hidden"
              onClick={() => setMobileSidebarOpen((prev) => !prev)}
            />
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={
                <K.MorphIcon swapped={sidebarCollapsed} a={I.PanelLeftClose} b={I.PanelLeftOpen} />
              }
              label={t(sidebarCollapsed ? 'admin.expandSidebar' : 'admin.collapseSidebar')}
              className="hit-target hidden lg:inline-flex"
              onClick={toggleSidebarCollapsed}
            />
            <h1 className="type-vercel-heading-sm text-box-trim min-w-0 truncate py-1 text-foreground">
              {active ? t(`admin.nav.${active.lKey}`) : t('admin.title')}
            </h1>
          </div>
          <div className="gap-bridge-row flex shrink-0 items-center gap-2">
            <a
              href="/"
              target="_blank"
              rel="noopener noreferrer"
              className={K.btnClass(
                'ghost',
                'sm',
                'hit-target hidden gap-1 text-xs font-normal text-secondary-foreground hover:text-foreground sm:inline-flex',
              )}
            >
              <span className="text-box-trim">{t('common.backToPortal')}</span>
              <I.ArrowUpRight className="h-4 w-4 shrink-0" />
            </a>
            <ExportsPopover userId={user?.id} />
            <NotifPopover scope="admin" userId={user?.id} />
            <LangThemeBtns />
            <UserAccountMenu user={user} fallbackName="Admin" items={menuItems} />
          </div>
        </header>
        <OfflineBanner />
        <main className="relative flex-1 overflow-y-auto overscroll-y-contain bg-background">
          <div className="mx-auto max-w-[1280px] px-page-x py-6 sm:px-page-x-lg sm:py-8 in-data-[admin-style=compact]:py-4">
            <HidePageTitleProvider value>
              <Outlet />
            </HidePageTitleProvider>
          </div>
        </main>
      </div>
    </div>
  );
}
