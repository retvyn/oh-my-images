import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, Outlet, useLocation, useNavigate } from 'react-router';
import { PortalFooter } from '@/components/portal-footer';
import { CommandPalette } from '@/components/shell/CommandPalette';
import {
  LangThemeBtns,
  NotifPopover,
  OfflineBanner,
  UserAccountMenu,
} from '@/components/shell/chrome';
import { useDraft } from '@/components/shell/hooks';
import { useApiMutation, useConfigs, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { firstPermittedAdminRoute } from '@/lib/admin-permissions';
import { isAndroidApp, openServerSettings } from '@/lib/android-bridge';
import * as A from '@/lib/api';
import { prefetchRoute } from '@/lib/prefetch';
import { safeStorage } from '@/lib/storage';
import type * as T from '@/lib/types';
import { cn, isSafeHttpUrl, isSafeUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;
type NavItem = [to: string, key: string, icon: IconCmp, rule?: 'upload' | 'auth', end?: boolean];

const PORTAL_NAV: NavItem[] = [
  ['/', 'portal.nav.home', I.Home, undefined, true],
  ['/#home-features', 'portal.nav.features', I.LayoutGrid],
  ['/upload', 'portal.nav.upload', I.Upload, 'upload'],
  ['/explore', 'portal.nav.explore', I.Compass],
  ['/pricing', 'portal.nav.plans', I.Package],
  ['/photos', 'portal.nav.photos', I.Image, 'auth'],
  ['/albums', 'portal.nav.albums', I.FolderOpen, 'auth'],
];

const USER_ACCOUNT_LINKS: NavItem[] = [
  ['/photos', 'portal.nav.photos', I.Image],
  ['/albums', 'portal.nav.albums', I.FolderOpen],
  ['/shares', 'portal.nav.shares', I.Share2],
  ['/trash', 'cmd.trash', I.Trash2],
  ['/user/orders', 'portal.nav.orders', I.Receipt],
  ['/user/tickets', 'portal.nav.tickets', I.Ticket],
  ['/settings/profile', 'userSettings.title', I.Settings],
  ['/settings/tokens', 'portal.nav.tokens', I.KeyRound],
];

const NOTICE_PREFIX = 'omi_dismissed_notice_';
const noticeKey = (id: string) => `${NOTICE_PREFIX}${id}`;

const usePublicList = <R,>(k: string) =>
  useQuery({
    queryKey: ['public', k],
    queryFn: ({ signal }) => A.fetchList<R>(`/api/v1/${k}`, undefined, signal),
    staleTime: 60_000,
    retry: false,
  });

const scrollBehavior = (): ScrollBehavior =>
  window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth';

function scrollElementById(id: string) {
  const el = document.getElementById(id);
  if (el && typeof el.scrollIntoView === 'function') {
    el.scrollIntoView({ behavior: scrollBehavior(), block: 'start' });
  }
}

const prefetchProps = (to: string) => ({
  onPointerEnter: () => prefetchRoute(to),
  onFocus: () => prefetchRoute(to),
});

function NavLinks(p: { items: NavItem[]; cls: (on: boolean) => string; onClick?: () => void }) {
  const { t } = useTranslation();
  const location = useLocation();
  return p.items.map(([to, key, Icon, , end]) => {
    if (to === '/#home-features') {
      const active = location.pathname === '/' && location.hash === '#home-features';
      return (
        <Link
          key={to}
          to={to}
          onClick={() => {
            p.onClick?.();
            if (location.pathname === '/') {
              scrollElementById('home-features');
            }
          }}
          className={p.cls(active)}
        >
          {p.onClick && <Icon className="h-4 w-4 shrink-0" />}
          <span className="text-box-trim">{t(key)}</span>
        </Link>
      );
    }
    if (to === '/') {
      const active = location.pathname === '/' && location.hash !== '#home-features';
      return (
        <Link
          key={to}
          to={to}
          onClick={() => {
            p.onClick?.();
            if (location.pathname === '/') {
              window.scrollTo({ top: 0, behavior: scrollBehavior() });
            }
          }}
          className={p.cls(active)}
        >
          {p.onClick && <Icon className="h-4 w-4 shrink-0" />}
          <span className="text-box-trim">{t(key)}</span>
        </Link>
      );
    }
    if (to === '/pricing') {
      const active = location.pathname === '/pricing' || location.pathname === '/plans';
      return (
        <Link key={to} to={to} onClick={p.onClick} {...prefetchProps(to)} className={p.cls(active)}>
          {p.onClick && <Icon className="h-4 w-4 shrink-0" />}
          <span className="text-box-trim">{t(key)}</span>
        </Link>
      );
    }
    if (to === '/photos' || to === '/albums' || to === '/shares' || to === '/trash') {
      const active =
        location.pathname === to ||
        location.pathname === `/user${to}` ||
        location.pathname.startsWith(`${to}/`);
      return (
        <Link key={to} to={to} onClick={p.onClick} {...prefetchProps(to)} className={p.cls(active)}>
          {p.onClick && <Icon className="h-4 w-4 shrink-0" />}
          <span className="text-box-trim">{t(key)}</span>
        </Link>
      );
    }
    return (
      <NavLink
        key={to}
        to={to}
        end={end}
        onClick={p.onClick}
        {...prefetchProps(to)}
        className={({ isActive }) => p.cls(isActive)}
      >
        {p.onClick && <Icon className="h-4 w-4 shrink-0" />}
        <span className="text-box-trim">{t(key)}</span>
      </NavLink>
    );
  });
}

function CustomPageNavLinks(p: {
  pages: T.CustomPageItem[];
  cls: (on: boolean) => string;
  onClick?: () => void;
}) {
  return p.pages.map((pg) =>
    pg.type === 'external' && isSafeHttpUrl(pg.url) ? (
      <a
        key={pg.id}
        href={pg.url}
        target="_blank"
        rel="noopener noreferrer"
        onClick={p.onClick}
        className={cn(p.cls(false), 'inline-flex items-center gap-1')}
      >
        {p.onClick && <I.ExternalLink className="h-4 w-4 shrink-0" />}
        <span className="text-box-trim">{pg.name}</span>
        {!p.onClick && <I.ArrowUpRight className="h-3 w-3 shrink-0 text-stage-fg-subtle" />}
      </a>
    ) : (
      <NavLink
        key={pg.id}
        to={`/p/${pg.slug}`}
        onClick={p.onClick}
        {...prefetchProps(`/p/${pg.slug}`)}
        className={({ isActive }) => p.cls(isActive)}
      >
        {p.onClick && <I.FileText className="h-4 w-4 shrink-0" />}
        <span className="text-box-trim">{pg.name}</span>
      </NavLink>
    ),
  );
}

function FeedbackModal(p: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useTranslation();
  const fbMut = useApiMutation();
  const fb = useDraft(() => ({ contact: '', content: '' }));
  const fbText = { contact: fb.v.contact.trim(), content: fb.v.content.trim() };

  return (
    <K.Modal
      open={p.open}
      onOpenChange={p.onOpenChange}
      className="w-[calc(100%-1.5rem)] max-w-md"
      title={t('ops.feedbackTitle')}
      busy={fbMut.isPending}
      disabled={!fbText.content}
      submitLabel={t('common.submit')}
      onSubmit={() => {
        if (!fbText.content) return;
        fbMut.fire(
          () => A.api.post('/api/v1/feedback', fbText),
          t('ops.feedbackSubmitted'),
          () => {
            p.onOpenChange(false);
            fb.reset();
          },
        );
      }}
    >
      <K.TextField
        id="fb-contact"
        label={t('ops.contactLabel')}
        value={fb.v.contact}
        onValue={(v) => fb.set('contact', v)}
      />
      <K.TextField
        id="fb-content"
        label={t('ops.contentLabel')}
        multiline
        rows={4}
        required
        value={fb.v.content}
        onValue={(v) => fb.set('content', v)}
      />
    </K.Modal>
  );
}

const drawerCls = (on: boolean) =>
  cn(
    'hit-target text-box-trim flex min-h-11 items-center gap-2 rounded-full px-4 py-2 text-sm font-normal transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
    on
      ? 'bg-electric-iris text-bone-white'
      : 'text-stage-fg-subtle hover:bg-stage-elevated hover:text-stage-fg',
  );

const stageDesktopNavCls = (on: boolean) =>
  cn(
    'hit-target text-box-trim type-dala-nav inline-flex items-center whitespace-nowrap rounded-full px-2 py-2 transition-[color,transform] duration-150 ease-snappy hover:text-stage-fg active:scale-[0.98] xl:px-3',
    on ? 'text-stage-fg' : 'text-stage-fg-subtle',
  );

const defaultDesktopNavCls = (on: boolean) =>
  cn(
    'hit-target text-box-trim type-dala-nav inline-flex items-center whitespace-nowrap rounded-full px-2 py-2 transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98] xl:px-3',
    on ? 'text-foreground' : 'text-muted-foreground',
  );

export function PortalLayout() {
  const { t } = useTranslation();
  const { pathname, search } = useLocation();
  const navigate = useNavigate();
  const currentLocation = `${pathname}${search}`;
  const isHome = pathname === '/';
  const isStageRoute =
    isHome || pathname === '/explore' || pathname === '/pricing' || pathname === '/plans';
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const [mobileOpen, setMobileOpen] = React.useState(false);
  const [dismissed, setDismissed] = React.useState<Set<string>>(() => new Set());
  const [dismissedPopups, setDismissedPopups] = React.useState<Set<string>>(() => new Set());
  const [syncedNotices, setSyncedNotices] = React.useState<T.NoticeItem[] | undefined>(undefined);
  const [fbOpen, setFbOpen] = React.useState(false);
  const [cmdOpen, setCmdOpen] = React.useState(false);
  const openFeedback = React.useCallback(() => setFbOpen(true), []);
  const closeMobile = React.useCallback(() => setMobileOpen(false), []);

  const notices = usePublicList<T.NoticeItem>('notices').data;
  const pages = usePublicList<T.CustomPageItem>('pages').data;
  const { navCustomPages, footerCustomPages } = React.useMemo(() => {
    const active = [...(pages ?? [])]
      .filter((p) => p.is_show)
      .sort((a, b) => (a.sort_order ?? 0) - (b.sort_order ?? 0));
    return {
      navCustomPages: active.filter((p) => p.show_in_nav === true),
      footerCustomPages: active.filter((p) => p.show_in_footer !== false),
    };
  }, [pages]);
  const pinned = notices?.find((n) => n.is_enabled && n.is_pinned && !dismissed.has(n.id));
  const popupCandidates = React.useMemo(
    () => (notices ?? []).filter((n) => n.is_enabled && n.is_popup && !dismissedPopups.has(n.id)),
    [notices, dismissedPopups],
  );
  React.useEffect(() => {
    if (!notices || syncedNotices === notices || popupCandidates.length === 0) return;
    const stored = popupCandidates
      .filter((n) => safeStorage.get(noticeKey(n.id)) === '1')
      .map((n) => n.id);
    if (stored.length > 0) {
      setDismissedPopups((prev) => new Set([...prev, ...stored]));
    }
    setSyncedNotices(notices);
  }, [notices, syncedNotices, popupCandidates]);
  const popup = syncedNotices === notices ? (popupCandidates[0] ?? null) : null;
  const hasPinned = Boolean(pinned);
  const outletContext = React.useMemo(() => ({ hasPinned }), [hasPinned]);

  const siteName = configs?.site?.name || configs?.site?.title || t('common.brand');
  const logoSrc =
    configs?.site?.logo && isSafeUrl(configs.site.logo) ? configs.site.logo : undefined;
  const allowReg = configs?.auth?.allow_register ?? true;
  const allowGuest = configs?.auth?.allow_guest_upload ?? false;
  const allowExplore = configs?.auth?.allow_public_explore !== false;
  const hasPublishedHomeBlocks =
    Array.isArray(configs?.appearance?.published_home_blocks) &&
    configs.appearance.published_home_blocks.length > 0;
  const adminEntry =
    user?.role === 'admin' && !user?.impersonated_by ? firstPermittedAdminRoute(user) : null;

  const nav = React.useMemo(
    () =>
      PORTAL_NAV.filter(
        ([to, , , rule]) =>
          !(to === '/explore' && !allowExplore) &&
          !(rule === 'upload' && !user && !allowGuest) &&
          !(rule === 'auth' && !user) &&
          !(to === '/#home-features' && hasPublishedHomeBlocks),
      ),
    [user, allowExplore, allowGuest, hasPublishedHomeBlocks],
  );

  const closePopup = () => {
    if (!popup) return;
    safeStorage.set(noticeKey(popup.id), '1');
    setDismissedPopups((prev) => new Set([...prev, popup.id]));
  };

  const authPrimaryTo = allowReg ? '/register' : '/login';
  const desktopNavCls = isStageRoute ? stageDesktopNavCls : defaultDesktopNavCls;

  return (
    <div
      data-portal-shell="true"
      data-portal-stage={isStageRoute ? 'dala-void' : 'standard'}
      className={cn(
        'flex min-h-screen flex-col pb-[env(safe-area-inset-bottom)]',
        isStageRoute ? 'bg-stage-bg text-stage-fg' : 'bg-background text-foreground',
      )}
    >
      <header
        className={cn(
          'sticky top-0 z-40 w-full pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)] pl-[env(safe-area-inset-left)] backdrop-blur-xl',
          isStageRoute
            ? 'border-b border-stage-hairline bg-stage-bg/85'
            : 'border-b border-border bg-background/85',
        )}
      >
        <div className="mx-auto flex h-16 max-w-[1280px] items-center justify-between gap-2 px-page-x sm:gap-4 sm:px-page-x-lg">
          <div className="flex min-w-0 flex-1 items-center gap-4 lg:gap-6">
            <div className="flex min-w-0 flex-1 items-center gap-2 sm:gap-3 lg:flex-initial lg:shrink-0">
              {(nav.length > 0 || (!user && allowReg) || isAndroidApp()) && (
                <>
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={<K.MorphIcon swapped={mobileOpen} a={I.Menu} b={I.X} />}
                    label={t('common.openMenu')}
                    className={cn(
                      'hit-target shrink-0',
                      isStageRoute && 'text-stage-fg hover:bg-stage-elevated',
                      nav.length > 0 || isAndroidApp() ? 'lg:hidden' : 'sm:hidden',
                    )}
                    onClick={() => setMobileOpen((open) => !open)}
                  />
                  <K.Modal
                    open={mobileOpen}
                    onOpenChange={setMobileOpen}
                    side="left"
                    className="w-72 rounded-none border-r border-stage-hairline bg-stage-bg text-stage-fg pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)]"
                    title={
                      <span className="flex w-full items-center gap-2 border-b border-stage-hairline px-4 py-3 text-sm font-semibold text-stage-fg">
                        <K.BrandLogo src={logoSrc} className="h-5 w-5 shrink-0" />
                        <span className="text-box-trim truncate">{siteName}</span>
                      </span>
                    }
                  >
                    <nav className="flex flex-col gap-4 px-3 py-3">
                      <button
                        type="button"
                        onClick={() => {
                          closeMobile();
                          setCmdOpen(true);
                        }}
                        className="hit-target text-box-trim flex h-10 w-full items-center justify-between rounded-full border border-stage-hairline bg-stage-surface px-4 text-xs text-stage-fg-subtle transition-[color,border-color,transform] duration-150 ease-snappy hover:border-stage-hairline-strong hover:text-stage-fg active:scale-[0.98]"
                      >
                        <span className="flex items-center gap-2">
                          <I.Search className="h-4 w-4 shrink-0" />
                          <span>{t('common.search')}</span>
                        </span>
                        <kbd className="rounded-sm bg-stage-elevated px-1 font-mono text-xs">
                          ⌘K
                        </kbd>
                      </button>
                      <div className="gap-bridge-col flex flex-col gap-1">
                        <NavLinks items={nav} cls={drawerCls} onClick={closeMobile} />
                      </div>
                      {navCustomPages.length > 0 && (
                        <div className="gap-bridge-col flex flex-col gap-1">
                          <CustomPageNavLinks
                            pages={navCustomPages}
                            cls={drawerCls}
                            onClick={closeMobile}
                          />
                        </div>
                      )}
                      {user ? (
                        <>
                          <div className="gap-bridge-col flex flex-col gap-1">
                            <NavLinks
                              items={USER_ACCOUNT_LINKS.filter(
                                ([to]) => to !== '/photos' && to !== '/albums',
                              )}
                              cls={drawerCls}
                              onClick={closeMobile}
                            />
                          </div>
                          {adminEntry && (
                            <Link
                              to={adminEntry}
                              state={
                                adminEntry === '/admin/appearance'
                                  ? { from: currentLocation }
                                  : undefined
                              }
                              {...prefetchProps(adminEntry)}
                              onClick={closeMobile}
                              className={drawerCls(false)}
                            >
                              <I.Shield className="h-4 w-4 shrink-0" />
                              <span className="text-box-trim">{t('common.adminConsole')}</span>
                            </Link>
                          )}
                        </>
                      ) : (
                        allowReg && (
                          <Link
                            to="/login"
                            {...prefetchProps('/login')}
                            onClick={closeMobile}
                            className={drawerCls(pathname === '/login')}
                          >
                            <I.LogIn className="h-4 w-4 shrink-0" />
                            <span className="text-box-trim">{t('common.login')}</span>
                          </Link>
                        )
                      )}
                      {isAndroidApp() && (
                        <button
                          type="button"
                          onClick={() => {
                            closeMobile();
                            openServerSettings();
                          }}
                          className={drawerCls(false)}
                        >
                          <I.ArrowLeftRight className="h-4 w-4 shrink-0" />
                          <span className="text-box-trim">{t('common.switchServer')}</span>
                        </button>
                      )}
                    </nav>
                  </K.Modal>
                </>
              )}
              <Link
                to="/"
                className="hit-target flex min-w-0 flex-1 items-center gap-2 lg:flex-initial"
              >
                <K.BrandLogo src={logoSrc} className="h-5 w-5 shrink-0" />
                <span
                  className={cn(
                    'text-box-trim truncate text-sm font-semibold tracking-tight',
                    isStageRoute ? 'text-stage-fg' : 'text-foreground',
                  )}
                >
                  {siteName}
                </span>
              </Link>
            </div>
            {(nav.length > 0 || navCustomPages.length > 0) && (
              <nav
                className="gap-bridge-row hidden min-h-11 min-w-0 items-center gap-0 overflow-x-auto lg:flex xl:gap-1"
                aria-label="Primary navigation"
              >
                <NavLinks items={nav} cls={desktopNavCls} />
                {navCustomPages.length > 0 && (
                  <CustomPageNavLinks pages={navCustomPages} cls={desktopNavCls} />
                )}
              </nav>
            )}
          </div>
          <div className="gap-bridge-row flex shrink-0 items-center gap-1 sm:gap-2">
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={I.Search}
              label={t('cmd.placeholder')}
              className={cn(
                'hit-target hidden sm:inline-flex',
                isStageRoute && 'text-stage-fg-subtle hover:bg-stage-elevated hover:text-stage-fg',
              )}
              onClick={() => setCmdOpen(true)}
            />
            <LangThemeBtns />
            {user ? (
              <>
                <NotifPopover scope="user" userId={user.id} />
                <UserAccountMenu
                  user={user}
                  items={[
                    ...USER_ACCOUNT_LINKS.map(([to, key, icon]) => ({
                      label: t(key),
                      icon,
                      href: to,
                    })),
                    ...(adminEntry
                      ? [
                          adminEntry === '/admin/appearance'
                            ? {
                                label: t('common.adminConsole'),
                                icon: I.Shield,
                                sep: true,
                                onClick: () =>
                                  void navigate(adminEntry, {
                                    state: { from: currentLocation },
                                  }),
                              }
                            : {
                                label: t('common.adminConsole'),
                                icon: I.Shield,
                                sep: true,
                                href: adminEntry,
                              },
                        ]
                      : []),
                  ]}
                />
              </>
            ) : (
              <>
                {allowReg && (
                  <Link
                    to="/login"
                    {...prefetchProps('/login')}
                    className={cn(
                      'hit-target text-box-trim type-dala-nav hidden h-9 items-center justify-center rounded-full px-4 transition-colors duration-150 sm:inline-flex',
                      isStageRoute
                        ? 'text-stage-fg-subtle hover:text-stage-fg'
                        : 'text-secondary-foreground hover:text-foreground',
                    )}
                  >
                    {t('common.login')}
                  </Link>
                )}
                <Link
                  to={authPrimaryTo}
                  {...prefetchProps(authPrimaryTo)}
                  className="dala-btn-primary hit-target text-box-trim h-9 rounded-full px-4 text-xs"
                >
                  {t(allowReg ? 'common.register' : 'common.login')}
                </Link>
              </>
            )}
          </div>
        </div>
      </header>
      <OfflineBanner />
      <CommandPalette scope="portal" open={cmdOpen} onOpenChange={setCmdOpen} />
      {user?.impersonated_by && (
        <div className="flex items-center justify-between gap-3 border-b border-border bg-warning/15 px-4 py-2 text-xs text-foreground">
          <span>{t('cmd.impersonatingNotice', { username: user.username })}</span>
          <K.Button
            size="sm"
            variant="outline"
            onClick={async () => {
              await A.api.post('/api/v1/user/impersonation/end');
              window.location.href = '/admin/users';
            }}
          >
            {t('cmd.exitImpersonation')}
          </K.Button>
        </div>
      )}
      <main
        className={cn(
          'relative w-full flex-1 pr-[env(safe-area-inset-right)] pl-[env(safe-area-inset-left)]',
          !isStageRoute &&
            'mx-auto min-h-[calc(100dvh-var(--space-16))] max-w-[1280px] px-page-x py-page-y sm:px-page-x-lg',
        )}
      >
        {pinned && (
          <div
            className={
              isStageRoute
                ? 'mx-auto w-full max-w-[1280px] px-page-x pt-stack sm:px-page-x-lg'
                : 'mb-stack-group'
            }
          >
            <div
              className={cn(
                'flex items-center justify-between gap-2 px-4 py-2 text-xs sm:gap-3',
                isStageRoute
                  ? 'stage-card text-stage-fg'
                  : 'vercel-card rounded-card bg-card text-foreground',
              )}
            >
              <div className="flex min-w-0 flex-1 items-center gap-2">
                <I.Bell className="h-4 w-4 shrink-0 text-stage-accent-link" />
                <span className="shrink-0 font-semibold">{pinned.title}:</span>
                <span
                  className={cn(
                    'truncate',
                    isStageRoute ? 'text-stage-fg-subtle' : 'text-muted-foreground',
                  )}
                >
                  {pinned.content}
                </span>
              </div>
              <K.Button
                variant="ghost"
                size="icon-sm"
                icon={I.X}
                label={t('common.close')}
                className="hit-target shrink-0 text-muted-foreground"
                onClick={() => setDismissed((p) => new Set([...p, pinned.id]))}
              />
            </div>
          </div>
        )}
        <Outlet context={outletContext} />
      </main>
      <PortalFooter
        configs={configs}
        siteName={siteName}
        logoSrc={logoSrc}
        allowExplore={allowExplore}
        compactOnly={!isHome}
        stageMode={isStageRoute}
        footerPages={footerCustomPages}
        onOpenFeedback={openFeedback}
      />
      <K.Modal
        open={Boolean(popup)}
        onOpenChange={(o) => !o && closePopup()}
        className="w-[calc(100%-1.5rem)] max-w-md"
        icon={<I.Bell className="h-4 w-4 text-foreground" />}
        title={popup?.title || t('ops.noticePopupTitle')}
        footer={
          <K.Button variant="neutral" onClick={closePopup}>
            {t('ops.gotIt')}
          </K.Button>
        }
      >
        <div className="whitespace-pre-wrap text-sm leading-relaxed">{popup?.content}</div>
      </K.Modal>
      <FeedbackModal open={fbOpen} onOpenChange={setFbOpen} />
    </div>
  );
}
