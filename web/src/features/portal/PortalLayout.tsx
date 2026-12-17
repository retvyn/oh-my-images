import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, Outlet, useLocation } from 'react-router';
import { PortalFooter } from '@/components/portal-footer';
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
import * as A from '@/lib/api';
import { prefetchRoute } from '@/lib/prefetch';
import { safeStorage } from '@/lib/storage';
import type * as T from '@/lib/types';
import { cn, isSafeHttpUrl, isSafeUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;
type NavItem = [to: string, key: string, icon: IconCmp, authOnly?: boolean, end?: boolean];

const NAV: NavItem[] = [
  ['/', 'portal.nav.home', I.Home, false, true],
  ['/#home-features', 'portal.nav.features', I.LayoutGrid],
  ['/upload', 'portal.nav.upload', I.Upload],
  ['/explore', 'portal.nav.explore', I.Compass],
  ['/plans', 'portal.nav.plans', I.Package],
  ['/photos', 'portal.nav.photos', I.Image, true],
  ['/albums', 'portal.nav.albums', I.FolderOpen, true],
];
const USER_LINKS: NavItem[] = [
  ['/profile', 'common.profile', I.User],
  ['/shares', 'portal.nav.shares', I.Share2],
  ['/user/orders', 'portal.nav.orders', I.Receipt],
  ['/user/tickets', 'portal.nav.tickets', I.Ticket],
  ['/tokens', 'portal.nav.tokens', I.KeyRound],
];
const NOTICE_PREFIX = 'omi_dismissed_notice_';
const noticeKey = (id: string) => `${NOTICE_PREFIX}${id}`;

const usePublicList = <R,>(k: string) =>
  useQuery({
    queryKey: ['public', k],
    queryFn: ({ signal }) => A.fetchList<R>(`/api/v2/${k}`, undefined, signal),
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
        {!p.onClick && <I.ArrowUpRight className="h-3 w-3 shrink-0 text-muted-foreground" />}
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
      className="max-w-md"
      title={t('ops.feedbackTitle')}
      busy={fbMut.isPending}
      disabled={!fbText.content}
      submitLabel={t('common.submit')}
      onSubmit={() => {
        if (!fbText.content) return;
        fbMut.fire(
          () => A.api.post('/api/v2/feedback', fbText),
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
    'hit-target text-box-trim flex min-h-11 items-center gap-2 rounded-md px-3 py-2 text-sm font-normal transition-colors duration-150',
    on
      ? 'bg-muted text-foreground'
      : 'text-secondary-foreground hover:bg-muted/60 hover:text-foreground',
  );

const desktopNavCls = (on: boolean) =>
  cn(
    'hit-target text-box-trim inline-flex items-center whitespace-nowrap rounded-xs px-2 py-2 text-sm font-normal transition-colors duration-150 hover:text-foreground',
    on ? 'text-foreground' : 'text-muted-foreground',
  );

export function PortalLayout() {
  const { t } = useTranslation();
  const { pathname } = useLocation();
  const isHome = pathname === '/';
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const [mobileOpen, setMobileOpen] = React.useState(false);
  const [dismissed, setDismissed] = React.useState<Set<string>>(() => new Set());
  const [dismissedPopups, setDismissedPopups] = React.useState<Set<string>>(() => new Set());
  const [syncedNotices, setSyncedNotices] = React.useState<T.NoticeItem[] | undefined>(undefined);
  const [fbOpen, setFbOpen] = React.useState(false);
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
  const homeCfg = configs?.theme?.payload?.home;
  const hasHomeFeatures = homeCfg?.layout !== 'hero_only' && homeCfg?.show_features !== false;
  const nav = React.useMemo(
    () =>
      NAV.filter(
        ([to, , , authOnly]) =>
          !(authOnly && !user) &&
          !(to === '/explore' && !allowExplore) &&
          !(to === '/upload' && !user && !allowGuest) &&
          !(to === '/#home-features' && !hasHomeFeatures),
      ),
    [user, allowExplore, allowGuest, hasHomeFeatures],
  );
  const closePopup = () => {
    if (!popup) return;
    safeStorage.set(noticeKey(popup.id), '1');
    setDismissedPopups((prev) => new Set([...prev, popup.id]));
  };

  const authPrimaryTo = allowReg ? '/register' : '/login';

  return (
    <div className="flex min-h-screen flex-col bg-background text-foreground">
      <header className="sticky top-0 z-40 w-full bg-background/80 backdrop-blur-xl">
        <div className="mx-auto flex h-16 max-w-[1280px] items-center justify-between gap-4 px-page-x sm:px-page-x-lg">
          <div className="flex min-w-0 items-center gap-6">
            <div className="flex min-w-0 items-center gap-2 sm:gap-3 md:shrink-0">
              {(nav.length > 0 || (!user && allowReg)) && (
                <>
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={<K.MorphIcon swapped={mobileOpen} a={I.Menu} b={I.X} />}
                    label={t('admin.expandSidebar')}
                    className={cn('hit-target', nav.length > 0 ? 'md:hidden' : 'sm:hidden')}
                    onClick={() => setMobileOpen((open) => !open)}
                  />
                  <K.Modal
                    open={mobileOpen}
                    onOpenChange={setMobileOpen}
                    side="left"
                    className="vercel-elevated w-72 rounded-none"
                    title={
                      <span className="flex w-full items-center gap-2 border-b border-border px-4 py-3 text-sm font-medium">
                        <K.BrandLogo src={logoSrc} className="h-5 w-5 shrink-0" />
                        <span className="text-box-trim truncate">{siteName}</span>
                      </span>
                    }
                  >
                    <nav className="flex flex-col px-3 py-3">
                      <div className="gap-bridge-col flex flex-col gap-1">
                        <NavLinks items={nav} cls={drawerCls} onClick={closeMobile} />
                      </div>
                      {navCustomPages.length > 0 && (
                        <>
                          <hr className="my-2 border-border" />
                          <div className="gap-bridge-col flex flex-col gap-1">
                            <CustomPageNavLinks
                              pages={navCustomPages}
                              cls={drawerCls}
                              onClick={closeMobile}
                            />
                          </div>
                        </>
                      )}
                      {user ? (
                        <>
                          <hr className="my-2 border-border" />
                          <div className="gap-bridge-col flex flex-col gap-1">
                            <NavLinks items={USER_LINKS} cls={drawerCls} onClick={closeMobile} />
                          </div>
                        </>
                      ) : (
                        allowReg && (
                          <>
                            {(nav.length > 0 || navCustomPages.length > 0) && (
                              <hr className="my-2 border-border" />
                            )}
                            <Link
                              to="/login"
                              {...prefetchProps('/login')}
                              onClick={closeMobile}
                              className={drawerCls(pathname === '/login')}
                            >
                              <I.LogIn className="h-4 w-4 shrink-0" />
                              <span className="text-box-trim">{t('common.login')}</span>
                            </Link>
                          </>
                        )
                      )}
                    </nav>
                  </K.Modal>
                </>
              )}
              <Link to="/" className="hit-target flex min-w-0 items-center gap-2">
                <K.BrandLogo src={logoSrc} className="h-5 w-5 shrink-0" />
                <span className="text-box-trim truncate text-sm font-medium tracking-[-0.01em] text-foreground">
                  {siteName}
                </span>
              </Link>
            </div>
            {(nav.length > 0 || navCustomPages.length > 0) && (
              <nav
                className="gap-bridge-row hidden min-h-11 min-w-0 items-center gap-2 overflow-x-auto md:flex"
                aria-label="Primary navigation"
              >
                <NavLinks items={nav} cls={desktopNavCls} />
                {navCustomPages.length > 0 && (
                  <CustomPageNavLinks pages={navCustomPages} cls={desktopNavCls} />
                )}
              </nav>
            )}
          </div>
          <div className="gap-bridge-row flex shrink-0 items-center gap-2">
            <LangThemeBtns />
            {user ? (
              <>
                <NotifPopover scope="user" userId={user.id} />
                <Link
                  to="/upload"
                  {...prefetchProps('/upload')}
                  className={K.btnClass(
                    'default',
                    'sm',
                    'hit-target text-box-trim hidden h-8 rounded-full px-3 py-0 text-sm font-normal shadow-none active:scale-[0.98] sm:inline-flex',
                  )}
                >
                  <I.Upload className="h-4 w-4 shrink-0" />
                  <span className="text-box-trim">{t('portal.home.quickUpload')}</span>
                </Link>
                <UserAccountMenu
                  user={user}
                  items={[
                    ...USER_LINKS.map(([to, key, icon]) => ({
                      label: t(key),
                      icon,
                      href: to,
                    })),
                    ...(user.role === 'admin'
                      ? [
                          {
                            label: t('common.adminConsole'),
                            icon: I.Shield,
                            sep: true,
                            href: '/admin',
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
                    className={K.btnClass(
                      'outline',
                      'sm',
                      'hit-target text-box-trim hidden h-8 rounded-md border-border bg-transparent px-3 py-0 text-sm font-normal text-secondary-foreground hover:bg-muted hover:text-foreground active:scale-[0.98] sm:inline-flex',
                    )}
                  >
                    {t('common.login')}
                  </Link>
                )}
                <Link
                  to={authPrimaryTo}
                  {...prefetchProps(authPrimaryTo)}
                  className={K.btnClass(
                    'default',
                    'sm',
                    'hit-target text-box-trim h-8 rounded-full px-3 py-0 text-sm font-normal shadow-none active:scale-[0.98]',
                  )}
                >
                  {t(allowReg ? 'common.register' : 'common.login')}
                </Link>
              </>
            )}
          </div>
        </div>
      </header>
      <OfflineBanner />
      <main
        className={cn(
          'relative w-full flex-1',
          !isHome &&
            'mx-auto min-h-[calc(100dvh-var(--space-16))] max-w-[1280px] px-page-x py-page-y sm:px-page-x-lg',
        )}
      >
        {pinned && (
          <div
            className={
              isHome
                ? 'mx-auto w-full max-w-[1280px] px-page-x pt-stack sm:px-page-x-lg'
                : 'mb-stack-group'
            }
          >
            <div className="vercel-card flex items-center justify-between gap-3 rounded-card px-4 py-2 text-xs">
              <div className="flex min-w-0 items-center gap-2">
                <I.Bell className="h-4 w-4 shrink-0 text-secondary-foreground" />
                <span className="shrink-0 font-medium">{pinned.title}:</span>
                <span className="truncate text-muted-foreground">{pinned.content}</span>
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
        footerPages={footerCustomPages}
        onOpenFeedback={openFeedback}
      />
      <K.Modal
        open={Boolean(popup)}
        onOpenChange={(o) => !o && closePopup()}
        className="max-w-md"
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
