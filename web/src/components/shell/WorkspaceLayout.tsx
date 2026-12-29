import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, Outlet, useLocation, useNavigate } from 'react-router';
import { CommandPalette } from '@/components/shell/CommandPalette';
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
import { ADMIN_EXPORT_PERMS, hasAdminPerm } from '@/lib/admin-permissions';
import { isAndroidApp, openServerSettings } from '@/lib/android-bridge';
import { api, fetchList } from '@/lib/api';
import { formatDateTime } from '@/lib/format';
import { loadLocaleSlice } from '@/lib/i18n';
import { useMediaQuery } from '@/lib/media-query';
import { prefetchRoute } from '@/lib/prefetch';
import { safeStorage } from '@/lib/storage';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;
type AdminZone = 'manage' | 'settings';

interface NavEntry {
  id: string;
  to: string;
  labelKey: string;
  Icon: IconCmp;
  end?: boolean;
  requiredPerm?: readonly string[];
}

interface NavGroup {
  id: string;
  titleKey: string;
  items: readonly NavEntry[];
}

const SIDEBAR_KEY = 'omi_admin_sidebar_collapsed';

const MANAGE_GROUPS: readonly NavGroup[] = [
  {
    id: 'overview',
    titleKey: 'admin.console.secOverview',
    items: [
      {
        id: 'dashboard',
        to: '/admin',
        labelKey: 'admin.nav.dashboard',
        Icon: I.BarChart3,
        end: true,
        requiredPerm: ['dashboard:read'],
      },
    ],
  },
  {
    id: 'content',
    titleKey: 'admin.console.secContent',
    items: [
      {
        id: 'photos',
        to: '/admin/photos',
        labelKey: 'admin.nav.photos',
        Icon: I.Image,
        requiredPerm: ['photos:read', 'photos:write', 'photos:delete'],
      },
      {
        id: 'albums',
        to: '/admin/albums',
        labelKey: 'admin.nav.albums',
        Icon: I.FolderOpen,
        requiredPerm: ['albums:read', 'albums:manage'],
      },
      {
        id: 'shares',
        to: '/admin/shares',
        labelKey: 'admin.nav.shares',
        Icon: I.Share2,
        requiredPerm: ['shares:read', 'shares:manage'],
      },
      {
        id: 'violations',
        to: '/admin/violations',
        labelKey: 'admin.nav.violations',
        Icon: I.MessageSquareWarning,
        requiredPerm: ['violations:manage'],
      },
      {
        id: 'blocked-hashes',
        to: '/admin/blocked-hashes',
        labelKey: 'admin.console.blockedHashes',
        Icon: I.ShieldAlert,
        requiredPerm: ['blocked_hashes:manage'],
      },
      {
        id: 'reports',
        to: '/admin/reports',
        labelKey: 'admin.nav.reports',
        Icon: I.Flag,
        requiredPerm: ['reports:manage'],
      },
      {
        id: 'photo-exports',
        to: '/admin/photo-exports',
        labelKey: 'admin.nav.photoExports',
        Icon: I.Archive,
        requiredPerm: ['photos:read', 'photos:write'],
      },
    ],
  },
  {
    id: 'users',
    titleKey: 'admin.console.secUsers',
    items: [
      {
        id: 'users',
        to: '/admin/users',
        labelKey: 'admin.nav.users',
        Icon: I.Users,
        requiredPerm: ['users:read', 'users:manage'],
      },
      {
        id: 'groups',
        to: '/admin/groups',
        labelKey: 'admin.nav.groups',
        Icon: I.ShieldCheck,
        requiredPerm: ['groups:manage'],
      },
      {
        id: 'roles',
        to: '/admin/roles',
        labelKey: 'admin.console.adminRoles',
        Icon: I.Shield,
        requiredPerm: ['roles:manage'],
      },
    ],
  },
  {
    id: 'commerce',
    titleKey: 'admin.console.secCommerce',
    items: [
      {
        id: 'plans',
        to: '/admin/plans',
        labelKey: 'admin.nav.plans',
        Icon: I.Package,
        requiredPerm: ['plans:manage'],
      },
      {
        id: 'coupons',
        to: '/admin/coupons',
        labelKey: 'admin.nav.coupons',
        Icon: I.Tag,
        requiredPerm: ['coupons:manage'],
      },
      {
        id: 'redeem-codes',
        to: '/admin/redeem-codes',
        labelKey: 'admin.console.redeemCodes',
        Icon: I.KeyRound,
        requiredPerm: ['coupons:manage'],
      },
      {
        id: 'orders',
        to: '/admin/orders',
        labelKey: 'admin.nav.orders',
        Icon: I.Receipt,
        requiredPerm: ['orders:manage'],
      },
      {
        id: 'referrals',
        to: '/admin/referrals',
        labelKey: 'admin.console.referrals',
        Icon: I.UserPlus,
        requiredPerm: ['referrals:manage'],
      },
    ],
  },
  {
    id: 'ops',
    titleKey: 'admin.console.secOps',
    items: [
      {
        id: 'tickets',
        to: '/admin/tickets',
        labelKey: 'admin.nav.tickets',
        Icon: I.Ticket,
        requiredPerm: ['tickets:manage'],
      },
      {
        id: 'notices',
        to: '/admin/notices',
        labelKey: 'admin.nav.notices',
        Icon: I.Bell,
        requiredPerm: ['notices:manage'],
      },
      {
        id: 'notifications-ops',
        to: '/admin/notifications-ops',
        labelKey: 'admin.console.notifOps',
        Icon: I.Send,
        requiredPerm: ['notices:manage'],
      },
      {
        id: 'feedbacks',
        to: '/admin/feedbacks',
        labelKey: 'admin.nav.feedbacks',
        Icon: I.MessageSquare,
        requiredPerm: ['feedbacks:manage'],
      },
    ],
  },
];

const SETTINGS_GROUPS: readonly NavGroup[] = [
  {
    id: 'site',
    titleKey: 'admin.console.setSite',
    items: [
      {
        id: 'set-general',
        to: '/admin/settings/general',
        labelKey: 'admin.settingsAdmin.tabGeneral',
        Icon: I.Settings,
        requiredPerm: ['settings:manage'],
      },
      {
        id: 'set-appearance-studio',
        to: '/admin/appearance',
        labelKey: 'admin.console.appearanceStudio',
        Icon: I.Palette,
        requiredPerm: ['appearance:manage', 'assets:manage', 'pages:manage'],
      },
      {
        id: 'set-auth',
        to: '/admin/settings/auth',
        labelKey: 'admin.settingsAdmin.tabAuth',
        Icon: I.KeyRound,
        requiredPerm: ['settings:manage'],
      },
      {
        id: 'agreements',
        to: '/admin/agreements',
        labelKey: 'admin.console.agreements',
        Icon: I.FileText,
        requiredPerm: ['pages:manage', 'appearance:manage'],
      },
      {
        id: 'set-control',
        to: '/admin/settings/control',
        labelKey: 'admin.settingsAdmin.tabControl',
        Icon: I.Sliders,
        requiredPerm: ['settings:manage'],
      },
      {
        id: 'set-security',
        to: '/admin/settings/security',
        labelKey: 'admin.settingsAdmin.tabSecurity',
        Icon: I.Shield,
        requiredPerm: ['security:manage', 'settings:manage'],
      },
    ],
  },
  {
    id: 'storage',
    titleKey: 'admin.console.setStorage',
    items: [
      {
        id: 'storages',
        to: '/admin/storages',
        labelKey: 'admin.nav.storages',
        Icon: I.HardDrive,
        requiredPerm: ['storages:manage'],
      },
      {
        id: 'delivery-ops',
        to: '/admin/delivery-ops',
        labelKey: 'admin.console.deliveryOps',
        Icon: I.Globe,
        requiredPerm: ['storages:manage'],
      },
      {
        id: 'set-storage',
        to: '/admin/settings/storage',
        labelKey: 'admin.settingsAdmin.tabStorage',
        Icon: I.Database,
        requiredPerm: ['settings:manage'],
      },
    ],
  },
  {
    id: 'drivers',
    titleKey: 'admin.console.setDrivers',
    items: [
      {
        id: 'driver-handle',
        to: '/admin/drivers/handle',
        labelKey: 'admin.nav.driverHandle',
        Icon: I.Sliders,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-process',
        to: '/admin/drivers/process',
        labelKey: 'admin.nav.driverProcess',
        Icon: I.CloudCog,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-scan',
        to: '/admin/drivers/scan',
        labelKey: 'admin.nav.driverScan',
        Icon: I.ShieldAlert,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-ai',
        to: '/admin/drivers/ai',
        labelKey: 'admin.nav.driverAi',
        Icon: I.Sparkles,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-payment',
        to: '/admin/drivers/payment',
        labelKey: 'admin.nav.driverPayment',
        Icon: I.CreditCard,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-mail',
        to: '/admin/drivers/mail',
        labelKey: 'admin.nav.driverMail',
        Icon: I.Mail,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-sms',
        to: '/admin/drivers/sms',
        labelKey: 'admin.nav.driverSms',
        Icon: I.MessageSquare,
        requiredPerm: ['drivers:manage'],
      },
      {
        id: 'driver-oauth',
        to: '/admin/drivers/oauth',
        labelKey: 'admin.nav.driverOauth',
        Icon: I.KeyRound,
        requiredPerm: ['drivers:manage'],
      },
    ],
  },
  {
    id: 'system',
    titleKey: 'admin.console.setSystem',
    items: [
      {
        id: 'maintenance',
        to: '/admin/maintenance',
        labelKey: 'admin.console.maintenance',
        Icon: I.Database,
        requiredPerm: ['backups:manage'],
      },
      {
        id: 'imports',
        to: '/admin/imports',
        labelKey: 'admin.console.imports',
        Icon: I.Upload,
        requiredPerm: ['imports:manage'],
      },
      {
        id: 'tiering',
        to: '/admin/tiering',
        labelKey: 'admin.nav.tiering',
        Icon: I.Layers,
        requiredPerm: ['tiering:manage'],
      },
      {
        id: 'queues',
        to: '/admin/queues',
        labelKey: 'admin.nav.queues',
        Icon: I.Activity,
        requiredPerm: ['queues:manage'],
      },
      {
        id: 'impersonations',
        to: '/admin/impersonations',
        labelKey: 'admin.console.impersonations',
        Icon: I.Eye,
        requiredPerm: ['users:impersonate', 'audit:read'],
      },
    ],
  },
];

const SETTINGS_PREFIXES = [
  '/admin/settings',
  '/admin/appearance',
  '/admin/storages',
  '/admin/delivery-ops',
  '/admin/drivers',
  '/admin/tiering',
  '/admin/queues',
  '/admin/maintenance',
  '/admin/agreements',
  '/admin/imports',
  '/admin/impersonations',
];

function detectAdminZone(pathname: string): AdminZone {
  const clean = pathname.replace(/\/+$/, '') || '/admin';
  return SETTINGS_PREFIXES.some((pfx) => clean === pfx || clean.startsWith(`${pfx}/`))
    ? 'settings'
    : 'manage';
}

function filterGroupsByPerms(
  groups: readonly NavGroup[],
  user: T.CurrentUser | null | undefined,
): NavGroup[] {
  const out: NavGroup[] = [];
  for (const grp of groups) {
    const visible = grp.items.filter((it) => hasAdminPerm(user, it.requiredPerm));
    if (visible.length > 0) {
      out.push({ ...grp, items: visible });
    }
  }
  return out;
}

function findActiveAdminItem(
  pathname: string,
  adminGroups: readonly NavGroup[],
): NavEntry | undefined {
  const clean = pathname.replace(/\/+$/, '') || '/admin';
  const pool = adminGroups.flatMap((g) => g.items);
  if (clean === '/admin/dashboard') return pool.find((i) => i.id === 'dashboard') ?? pool[0];
  if (clean === '/admin/settings') {
    return (
      pool.find((i) => i.id === 'set-general') ??
      pool.find((i) => i.to.startsWith('/admin/settings/')) ??
      pool[0]
    );
  }
  if (clean === '/admin/settings/tiering') return pool.find((i) => i.id === 'tiering');
  if (clean === '/admin/settings/queues') return pool.find((i) => i.id === 'queues');
  return (
    pool.find((i) => i.to === clean) ?? pool.find((i) => !i.end && clean.startsWith(`${i.to}/`))
  );
}

const readSidebarCollapsed = () => safeStorage.get(SIDEBAR_KEY) === 'true';

const AdminSidebar = React.memo(function AdminSidebar(p: {
  collapsed: boolean;
  zone: AdminZone;
  groups: readonly NavGroup[];
  siteName: string;
  logoUrl?: string;
  manageEntry?: string;
  settingsEntry?: string;
  currentLocation: string;
  onOpenSearch: () => void;
  onNav?: () => void;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex h-full flex-col bg-card/70 text-foreground">
      <div
        className={cn(
          'flex h-14 shrink-0 items-center border-b border-border',
          p.collapsed ? 'justify-center px-2' : 'justify-between gap-2 px-4',
        )}
      >
        <K.Tooltip content={p.siteName} side="right" disabled={!p.collapsed}>
          <Link
            to={p.manageEntry ?? p.settingsEntry ?? '/admin'}
            onClick={p.onNav}
            className="hit-target flex min-w-0 items-center gap-2 rounded-md"
          >
            <K.BrandLogo src={p.logoUrl} className="h-5 w-5 shrink-0" />
            {!p.collapsed && (
              <span className="truncate text-sm font-semibold tracking-tight text-foreground">
                {p.siteName}
              </span>
            )}
          </Link>
        </K.Tooltip>
        {!p.collapsed && (
          <K.Badge variant="secondary" className="shrink-0 text-xs">
            {t('admin.title')}
          </K.Badge>
        )}
      </div>

      <div className={cn('shrink-0 pt-3', p.collapsed ? 'px-2' : 'px-3')}>
        <button
          type="button"
          onClick={p.onOpenSearch}
          className={cn(
            'hit-target text-box-trim flex w-full items-center rounded-button border border-border bg-subtle/80 text-xs text-muted-foreground [background-clip:padding-box] transition-[border-color,color,transform] duration-150 ease-snappy hover:border-border-strong hover:text-foreground active:scale-[0.98]',
            p.collapsed ? 'h-9 justify-center px-0' : 'h-9 justify-between px-3',
          )}
          aria-label={t('cmd.placeholder')}
        >
          <span className="flex items-center gap-2">
            <I.Search className="h-4 w-4 shrink-0" />
            {!p.collapsed && <span>{t('common.search')}</span>}
          </span>
          {!p.collapsed && (
            <kbd className="rounded-xs bg-card px-2 font-mono text-xs text-muted-foreground">
              ⌘K
            </kbd>
          )}
        </button>
      </div>

      {/* Dedicated Admin Zone Switcher: Manage vs Settings */}
      {(p.manageEntry || p.settingsEntry) && (
        <nav
          aria-label={t('admin.title')}
          className={cn(
            'shrink-0 border-b border-border py-3',
            p.collapsed
              ? 'gap-bridge-col flex flex-col items-center gap-1 px-2'
              : 'gap-bridge-row flex items-center gap-2 px-3',
          )}
        >
          {p.manageEntry && (
            <K.Tooltip content={t('admin.console.wsManage')} side="right" disabled={!p.collapsed}>
              <Link
                to={p.manageEntry}
                state={
                  p.manageEntry === '/admin/appearance' ? { from: p.currentLocation } : undefined
                }
                onClick={p.onNav}
                onPointerEnter={() => prefetchRoute(p.manageEntry ?? '/admin')}
                aria-current={p.zone === 'manage' ? 'page' : undefined}
                className={cn(
                  'hit-target text-box-trim flex items-center justify-center rounded-button text-xs font-medium transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                  p.collapsed ? 'h-9 w-9' : 'h-8 flex-1 gap-1 px-2',
                  p.zone === 'manage'
                    ? 'bg-primary text-primary-foreground'
                    : 'bg-muted text-secondary-foreground hover:text-foreground',
                )}
              >
                <I.Shield className="h-4 w-4 shrink-0" />
                {!p.collapsed && <span className="truncate">{t('admin.console.wsManage')}</span>}
              </Link>
            </K.Tooltip>
          )}
          {p.settingsEntry && (
            <K.Tooltip content={t('admin.console.wsSettings')} side="right" disabled={!p.collapsed}>
              <Link
                to={p.settingsEntry}
                state={
                  p.settingsEntry === '/admin/appearance' ? { from: p.currentLocation } : undefined
                }
                onClick={p.onNav}
                onPointerEnter={() => prefetchRoute(p.settingsEntry ?? '/admin/settings/general')}
                aria-current={p.zone === 'settings' ? 'page' : undefined}
                className={cn(
                  'hit-target text-box-trim flex items-center justify-center rounded-button text-xs font-medium transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                  p.collapsed ? 'h-9 w-9' : 'h-8 flex-1 gap-1 px-2',
                  p.zone === 'settings'
                    ? 'bg-primary text-primary-foreground'
                    : 'bg-muted text-secondary-foreground hover:text-foreground',
                )}
              >
                <I.Settings className="h-4 w-4 shrink-0" />
                {!p.collapsed && <span className="truncate">{t('admin.console.wsSettings')}</span>}
              </Link>
            </K.Tooltip>
          )}
        </nav>
      )}

      <nav
        data-workspace-rail="admin-sub"
        aria-label={
          p.zone === 'settings' ? t('admin.console.wsSettings') : t('admin.console.wsManage')
        }
        className="min-h-0 flex-1 space-y-5 overflow-y-auto px-2 py-4"
      >
        {p.groups.map((grp) => (
          <div key={grp.id} className="space-y-1">
            {!p.collapsed && (
              <p className="px-2 pb-1 text-xs font-medium text-muted-foreground">
                {t(grp.titleKey)}
              </p>
            )}
            <div className="gap-bridge-col flex flex-col gap-1">
              {grp.items.map(({ id, to, labelKey, Icon, end }) => {
                const label = t(labelKey);
                return (
                  <K.Tooltip key={id} content={label} side="right" disabled={!p.collapsed}>
                    <NavLink
                      to={to}
                      end={end}
                      state={to === '/admin/appearance' ? { from: p.currentLocation } : undefined}
                      onClick={p.onNav}
                      onPointerEnter={() => prefetchRoute(to)}
                      onFocus={() => prefetchRoute(to)}
                      className={({ isActive }) =>
                        cn(
                          'hit-target text-box-trim flex items-center rounded-inset-1 text-sm font-medium transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                          p.collapsed
                            ? 'mx-auto h-9 w-9 justify-center'
                            : 'min-h-8 gap-2 px-2 py-1',
                          isActive
                            ? 'bg-primary/14 text-primary'
                            : 'text-secondary-foreground hover:bg-muted/60 hover:text-foreground',
                        )
                      }
                    >
                      <Icon className="h-4 w-4 shrink-0 opacity-85" />
                      {!p.collapsed && <span className="truncate">{label}</span>}
                    </NavLink>
                  </K.Tooltip>
                );
              })}
            </div>
          </div>
        ))}
      </nav>

      {/* Bottom pinned explicit boundary return to Public Frontend */}
      <div
        className={cn(
          'shrink-0 space-y-1 border-t border-border py-3',
          p.collapsed ? 'px-2' : 'px-3',
        )}
      >
        <K.Tooltip content={t('common.backToPortal')} side="right" disabled={!p.collapsed}>
          <Link
            to="/"
            onClick={p.onNav}
            className={cn(
              'hit-target text-box-trim flex items-center rounded-inset-1 text-xs font-medium text-muted-foreground transition-[background-color,color,transform] duration-150 ease-snappy hover:bg-muted/60 hover:text-foreground active:scale-[0.98]',
              p.collapsed ? 'mx-auto h-9 w-9 justify-center' : 'h-9 gap-2 px-3',
            )}
          >
            <I.ArrowLeft className="h-4 w-4 shrink-0" />
            {!p.collapsed && <span className="truncate">{t('common.backToPortal')}</span>}
          </Link>
        </K.Tooltip>
        {isAndroidApp() && !p.collapsed && (
          <K.Button
            variant="outline"
            size="sm"
            icon={I.ArrowLeftRight}
            className="mt-2 w-full"
            onClick={() => {
              p.onNav?.();
              openServerSettings();
            }}
          >
            {t('common.switchServer')}
          </K.Button>
        )}
      </div>
    </div>
  );
});

const ExportsPopover = React.memo(function ExportsPopover({ userId }: { userId?: string }) {
  const { t, i18n } = useTranslation();
  const { open, hasPopover, triggerRef, triggerProps, popoverProps, panelClassName } =
    K.useAnchorPopover('end');
  const exportsQ = useQuery({
    queryKey: ['admin', 'exports', userId ?? 'guest'],
    enabled: open && Boolean(userId),
    queryFn: ({ signal }) =>
      fetchList<T.AdminExportItem>('/api/v1/admin/exports', undefined, signal),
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
      <K.AnchorPopoverPortal triggerRef={triggerRef} enabled={!hasPopover}>
        <div
          {...popoverProps}
          className={cn(
            panelClassName,
            'vercel-elevated w-80 max-w-[calc(100vw-1rem)] rounded-card border-0 p-0 sm:w-96',
          )}
        >
          {open && (
            <>
              <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-3">
                <span className="text-box-trim text-xs font-medium text-foreground">
                  {t('admin.exportsCenter.title')}
                </span>
                {rows.length > 0 && (
                  <span className="text-xs text-muted-foreground tabular-nums">{rows.length}</span>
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
                            <K.Badge variant="outline" className="font-mono text-xs">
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
                            href={`/api/v1/admin/exports/${e.id}/download`}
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
      </K.AnchorPopoverPortal>
    </>
  );
});

export function WorkspaceLayout() {
  const { t } = useTranslation();
  const { pathname, search } = useLocation();
  const currentLocation = `${pathname}${search}`;
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const [sidebarCollapsed, setSidebarCollapsed] = React.useState(readSidebarCollapsed);
  const [mobileSidebarOpen, setMobileSidebarOpen] = React.useState(false);
  const [cmdOpen, setCmdOpen] = React.useState(false);
  const isDesktop = useMediaQuery('(min-width: 1024px)');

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

  React.useEffect(() => {
    void loadLocaleSlice('admin').catch(() => {});
  }, []);

  const siteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const logoUrl =
    configs?.site?.logo && isSafeUrl(configs.site.logo) ? configs.site.logo : undefined;
  const compact = configs?.appearance?.admin_style === 'compact';
  const zone: AdminZone = detectAdminZone(pathname);
  const isFullBleedStudio = pathname.replace(/\/+$/, '') === '/admin/appearance';

  const visibleManageGroups = React.useMemo(() => filterGroupsByPerms(MANAGE_GROUPS, user), [user]);
  const visibleSettingsGroups = React.useMemo(
    () => filterGroupsByPerms(SETTINGS_GROUPS, user),
    [user],
  );
  const manageEntry = visibleManageGroups[0]?.items[0]?.to;
  const settingsEntry = visibleSettingsGroups[0]?.items[0]?.to;
  const activeAdminGroups = zone === 'settings' ? visibleSettingsGroups : visibleManageGroups;
  const active = findActiveAdminItem(pathname, activeAdminGroups);
  const canViewExports = hasAdminPerm(user, ADMIN_EXPORT_PERMS);

  const menuItems = React.useMemo(
    () => [
      {
        label: t('common.backToPortal'),
        icon: I.ArrowUpRight,
        href: '/',
      },
      {
        label: t('common.profile'),
        icon: I.User,
        onClick: () => void navigate('/settings/profile'),
      },
      {
        label: t('portal.nav.tokens'),
        icon: I.KeyRound,
        onClick: () => void navigate('/settings/tokens'),
      },
    ],
    [navigate, t],
  );

  if (isFullBleedStudio) {
    return (
      <div
        data-admin-shell="true"
        className="flex h-dvh min-h-dvh w-full flex-col overflow-hidden bg-background text-foreground"
      >
        <CommandPalette scope="admin" open={cmdOpen} onOpenChange={setCmdOpen} />
        <Outlet />
      </div>
    );
  }

  return (
    <div
      data-admin-shell="true"
      data-admin-zone={zone}
      data-admin-style={compact ? 'compact' : 'comfortable'}
      style={{
        paddingTop: 'env(safe-area-inset-top)',
        paddingBottom: 'env(safe-area-inset-bottom)',
        paddingLeft: 'env(safe-area-inset-left)',
        paddingRight: 'env(safe-area-inset-right)',
      }}
      className="relative flex h-dvh min-h-dvh w-full overflow-hidden bg-background text-foreground"
    >
      <CommandPalette scope="admin" open={cmdOpen} onOpenChange={setCmdOpen} />

      {/* Desktop & Tablet Dedicated Admin Console Sidebar (strictly /admin/* only) */}
      <aside
        data-admin-rail="sidebar"
        className={cn(
          'hidden shrink-0 border-r border-border md:block',
          isDesktop && sidebarCollapsed ? 'w-16' : 'w-56 lg:w-60',
        )}
      >
        <AdminSidebar
          collapsed={isDesktop ? sidebarCollapsed : false}
          zone={zone}
          groups={activeAdminGroups}
          siteName={siteName}
          logoUrl={logoUrl}
          manageEntry={manageEntry}
          settingsEntry={settingsEntry}
          currentLocation={currentLocation}
          onOpenSearch={() => setCmdOpen(true)}
        />
      </aside>

      {/* Mobile Admin Drawer */}
      <K.Modal
        side="left"
        open={mobileSidebarOpen}
        onOpenChange={setMobileSidebarOpen}
        hideClose
        srHeader
        title={siteName}
        className="vercel-elevated w-72 max-w-[85vw] rounded-none p-0"
      >
        <AdminSidebar
          collapsed={false}
          zone={zone}
          groups={activeAdminGroups}
          siteName={siteName}
          logoUrl={logoUrl}
          manageEntry={manageEntry}
          settingsEntry={settingsEntry}
          currentLocation={currentLocation}
          onOpenSearch={() => {
            closeMobile();
            setCmdOpen(true);
          }}
          onNav={closeMobile}
        />
      </K.Modal>

      <div className="flex min-w-0 flex-1 flex-col overflow-hidden bg-background">
        {user?.impersonated_by && (
          <div className="flex items-center justify-between gap-3 border-b border-border bg-warning/15 px-4 py-2 text-xs text-foreground">
            <span>{t('cmd.impersonatingNotice', { username: user.username })}</span>
            <K.Button
              size="sm"
              variant="outline"
              onClick={async () => {
                await api.post('/api/v1/user/impersonation/end');
                window.location.href = '/admin/users';
              }}
            >
              {t('cmd.exitImpersonation')}
            </K.Button>
          </div>
        )}
        <header className="sticky top-0 z-20 flex h-14 shrink-0 items-center justify-between gap-2 border-b border-border bg-background/85 px-page-x backdrop-blur-xl sm:gap-4 sm:px-page-x-lg">
          <div className="flex min-w-0 flex-1 items-center gap-2 sm:gap-3">
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={<K.MorphIcon swapped={mobileSidebarOpen} a={I.Menu} b={I.X} />}
              label={t(mobileSidebarOpen ? 'admin.collapseSidebar' : 'admin.openNav')}
              className="hit-target shrink-0 md:hidden"
              onClick={() => setMobileSidebarOpen((prev) => !prev)}
            />
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={
                <K.MorphIcon swapped={sidebarCollapsed} a={I.PanelLeftClose} b={I.PanelLeftOpen} />
              }
              label={t(sidebarCollapsed ? 'admin.expandSidebar' : 'admin.collapseSidebar')}
              className="hit-target hidden shrink-0 lg:inline-flex"
              onClick={toggleSidebarCollapsed}
            />
            <div className="flex min-w-0 items-center gap-2 overflow-hidden text-sm">
              <Link
                to={
                  zone === 'settings'
                    ? (settingsEntry ?? '/admin/settings/general')
                    : (manageEntry ?? '/admin')
                }
                className="hidden shrink-0 text-muted-foreground transition-colors hover:text-foreground xl:inline"
              >
                {zone === 'settings' ? t('admin.console.wsSettings') : t('admin.console.wsManage')}
              </Link>
              <I.ChevronRight className="hidden h-4 w-4 shrink-0 text-muted-foreground xl:inline" />
              <h1 className="truncate font-semibold text-foreground">
                {active ? t(active.labelKey) : t('admin.title')}
              </h1>
            </div>
          </div>
          <div className="gap-bridge-row flex shrink-0 items-center gap-1 sm:gap-2">
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={I.Search}
              label={t('cmd.placeholder')}
              className="hit-target hidden sm:inline-flex md:hidden"
              onClick={() => setCmdOpen(true)}
            />
            <a
              href="/"
              target="_blank"
              rel="noopener noreferrer"
              className={K.btnClass(
                'ghost',
                'sm',
                'hit-target hidden gap-1 rounded-button text-xs font-normal text-secondary-foreground hover:text-foreground lg:inline-flex',
              )}
            >
              <span>{t('common.backToPortal')}</span>
              <I.ArrowUpRight className="h-4 w-4 shrink-0" />
            </a>
            {canViewExports && <ExportsPopover userId={user?.id} />}
            <NotifPopover scope="admin" userId={user?.id} />
            <LangThemeBtns />
            <UserAccountMenu user={user} fallbackName="Admin" items={menuItems} />
          </div>
        </header>
        <OfflineBanner />
        <main className="relative flex-1 overflow-y-auto overscroll-y-contain bg-subtle/20">
          <div className="mx-auto max-w-[1240px] px-page-x py-6 sm:px-page-x-lg sm:py-8 in-data-[admin-style=compact]:py-4">
            <HidePageTitleProvider value>
              <Outlet />
            </HidePageTitleProvider>
          </div>
        </main>
      </div>
    </div>
  );
}
