import * as React from 'react';
import { matchRoutes, type RouteObject } from 'react-router';
import { type LocaleSlice, loadLocaleSlice } from '@/lib/i18n';
import { registerPrefetch } from '@/lib/prefetch';
import type { DriverCategory } from '@/lib/types';

type Comp = React.ComponentType;
export type RouteGuard = 'auth' | 'guest' | undefined;

export const load = {
  upl: () => import('@/features/portal/UploadPage'),
  auth: () => import('@/features/portal/AuthPages'),
  explore: () => import('@/features/portal/ExplorePage'),
  pub: () => import('@/features/portal/PublicViewPages'),
  inst: () => import('@/features/portal/InstallerPage'),
  'usr-photos': () => import('@/features/portal/PhotosPage'),
  'usr-albums': () => import('@/features/portal/AlbumsSharesPages'),
  'usr-billing': () => import('@/features/portal/BillingPages'),
  'usr-tickets': () => import('@/features/portal/TicketsPages'),
  'usr-account': () => import('@/features/portal/AccountPages'),
  'adm-layout': () => import('@/features/admin/AdminLayout'),
  dash: () => import('@/features/admin/AdminDashboard'),
  'adm-settings': () => import('@/features/admin/SettingsPage'),
  'adm-drivers': () => import('@/features/admin/DriversStoragesPages'),
  'adm-queues': () => import('@/features/admin/QueuesPage'),
  'adm-users': () => import('@/features/admin/UsersGroupsPages'),
  'adm-photos': () => import('@/features/admin/PhotosAdminPage'),
  'adm-themes': () => import('@/features/admin/ThemesAdminPage'),
  'adm-content': () => import('@/features/admin/ContentAdminPages'),
  'adm-commerce': () => import('@/features/admin/CommerceAdminPages'),
  'adm-site': () => import('@/features/admin/SiteAdminPages'),
  'adm-tiering': () => import('@/features/admin/TieringPage'),
} as const;
export type Chunk = keyof typeof load;
type ChunkModule<C extends Chunk> = Awaited<ReturnType<(typeof load)[C]>>;

const CHUNK_SLICES: Partial<Record<Chunk, readonly LocaleSlice[]>> = {
  inst: ['installer'],
  'adm-layout': ['admin'],
  dash: ['admin'],
  'adm-settings': ['admin'],
  'adm-drivers': ['admin', 'drivers'],
  'adm-queues': ['admin'],
  'adm-users': ['admin'],
  'adm-photos': ['admin'],
  'adm-themes': ['admin'],
  'adm-content': ['admin'],
  'adm-commerce': ['admin'],
  'adm-site': ['admin'],
  'adm-tiering': ['admin'],
};

function slicesFor(c: Chunk, extra?: readonly LocaleSlice[]): LocaleSlice[] {
  const base = CHUNK_SLICES[c] ?? [];
  return extra?.length ? Array.from(new Set([...base, ...extra])) : [...base];
}

function lazyPage<M extends object, P extends object = Record<string, never>>(
  loader: () => Promise<M>,
  pick: (mod: M) => React.ComponentType<P>,
  slices?: readonly LocaleSlice[],
): React.LazyExoticComponent<React.ComponentType<P>> {
  return React.lazy(async () => {
    const [mod] = slices?.length
      ? await Promise.all([loader(), ...slices.map((s) => loadLocaleSlice(s))])
      : [await loader()];
    return { default: pick(mod) };
  });
}

function chunkPage<C extends Chunk, P extends object = Record<string, never>>(
  c: C,
  pick: (mod: ChunkModule<C>) => React.ComponentType<P>,
  extraSlices?: readonly LocaleSlice[],
): React.LazyExoticComponent<React.ComponentType<P>> {
  const loader = load[c] as () => Promise<ChunkModule<C>>;
  return lazyPage(loader, pick, slicesFor(c, extraSlices));
}

export interface PortalRouteDef {
  path: string;
  chunk: Chunk;
  Component: Comp;
  guard?: RouteGuard;
  slices?: readonly LocaleSlice[];
}

export interface AdminRouteDef {
  path: string;
  chunk: Chunk;
  Component: Comp;
}

export interface DriverRouteDef {
  category: DriverCategory;
  titleKey: string;
  supportsTestSend?: 'mail' | 'sms';
}

const Unlock = chunkPage('pub', (m) => m.AlbumUnlockPage);
function userRoute<C extends Chunk>(
  p: string,
  chunk: C,
  pick: (mod: ChunkModule<C>) => Comp,
  slices?: readonly LocaleSlice[],
): readonly PortalRouteDef[] {
  const Component = chunkPage(chunk, pick, slices);
  return [
    { path: `/${p}`, chunk, Component, guard: 'auth', slices },
    { path: `/user/${p}`, chunk, Component, guard: 'auth', slices },
  ] as const;
}

export const PORTAL_ROUTES: readonly PortalRouteDef[] = [
  { path: '/upload', chunk: 'upl', Component: chunkPage('upl', (m) => m.UploadPage) },
  { path: '/explore', chunk: 'explore', Component: chunkPage('explore', (m) => m.ExplorePage) },
  { path: '/albums/:id', chunk: 'pub', Component: Unlock },
  { path: '/albums/:id/unlock', chunk: 'pub', Component: Unlock },
  { path: '/s/:slug', chunk: 'pub', Component: chunkPage('pub', (m) => m.ShareViewPage) },
  { path: '/u/:username', chunk: 'pub', Component: chunkPage('pub', (m) => m.UserPublicPage) },
  {
    path: '/oauth/callback',
    chunk: 'auth',
    Component: chunkPage('auth', (m) => m.OAuthCallbackPage),
  },
  {
    path: '/plans',
    chunk: 'usr-billing',
    Component: chunkPage('usr-billing', (m) => m.PlansPage),
  },
  { path: '/p/:slug', chunk: 'pub', Component: chunkPage('pub', (m) => m.CustomPageView) },
  ...userRoute('photos', 'usr-photos', (m) => m.PhotosPage),
  ...userRoute('albums', 'usr-albums', (m) => m.AlbumsPage),
  // SharesPage reads pre-existing admin.sharesAdmin.{slug,views,expiresAt} keys.
  ...userRoute('shares', 'usr-albums', (m) => m.SharesPage, ['admin']),
  ...userRoute('orders', 'usr-billing', (m) => m.OrdersPage),
  ...userRoute('tickets', 'usr-tickets', (m) => m.TicketsPage),
  ...userRoute('tickets/:issueNo', 'usr-tickets', (m) => m.TicketDetailPage),
  {
    path: '/tokens',
    chunk: 'usr-account',
    Component: chunkPage('usr-account', (m) => m.TokensPage),
    guard: 'auth',
  },
  {
    path: '/profile',
    chunk: 'usr-account',
    Component: chunkPage('usr-account', (m) => m.ProfilePage),
    guard: 'auth',
  },
  {
    path: '/login',
    chunk: 'auth',
    Component: chunkPage('auth', (m) => m.LoginPage),
    guard: 'guest',
  },
  {
    path: '/register',
    chunk: 'auth',
    Component: chunkPage('auth', (m) => m.RegisterPage),
    guard: 'guest',
  },
  {
    path: '/reset-password',
    chunk: 'auth',
    Component: chunkPage('auth', (m) => m.ResetPasswordPage),
  },
] as const;

export const AdminDashboardPage = chunkPage('dash', (m) => m.DashboardPage);
export const AdminDriverPage = chunkPage('adm-drivers', (m) => m.DriverCategoryPage);
export const AdminLayoutPage = chunkPage('adm-layout', (m) => m.AdminLayout);
export const InstallerLazyPage = chunkPage('inst', (m) => m.InstallerPage);

const AdminSettingsPage = chunkPage('adm-settings', (m) => m.SettingsPage);
const AdminTieringPage = chunkPage('adm-tiering', (m) => m.TieringPage);
const AdminQueuesPage = chunkPage('adm-queues', (m) => m.QueuesPage);

export const ADMIN_ROUTES: readonly AdminRouteDef[] = [
  { path: 'dashboard', chunk: 'dash', Component: AdminDashboardPage },
  {
    path: 'storages',
    chunk: 'adm-drivers',
    Component: chunkPage('adm-drivers', (m) => m.StoragesPage),
  },
  { path: 'users', chunk: 'adm-users', Component: chunkPage('adm-users', (m) => m.UsersPage) },
  { path: 'groups', chunk: 'adm-users', Component: chunkPage('adm-users', (m) => m.GroupsPage) },
  { path: 'photos', chunk: 'adm-photos', Component: chunkPage('adm-photos', (m) => m.PhotosPage) },
  {
    path: 'photo-exports',
    chunk: 'adm-content',
    Component: chunkPage('adm-content', (m) => m.PhotoExportsPage),
  },
  {
    path: 'albums',
    chunk: 'adm-content',
    Component: chunkPage('adm-content', (m) => m.AlbumsPage),
  },
  {
    path: 'shares',
    chunk: 'adm-content',
    Component: chunkPage('adm-content', (m) => m.SharesPage),
  },
  {
    path: 'violations',
    chunk: 'adm-content',
    Component: chunkPage('adm-content', (m) => m.ViolationsPage),
  },
  {
    path: 'reports',
    chunk: 'adm-content',
    Component: chunkPage('adm-content', (m) => m.ReportsPage),
  },
  {
    path: 'plans',
    chunk: 'adm-commerce',
    Component: chunkPage('adm-commerce', (m) => m.PlansPage),
  },
  {
    path: 'coupons',
    chunk: 'adm-commerce',
    Component: chunkPage('adm-commerce', (m) => m.CouponsPage),
  },
  {
    path: 'orders',
    chunk: 'adm-commerce',
    Component: chunkPage('adm-commerce', (m) => m.OrdersPage),
  },
  {
    path: 'tickets',
    chunk: 'adm-commerce',
    Component: chunkPage('adm-commerce', (m) => m.TicketsPage),
  },
  {
    path: 'notices',
    chunk: 'adm-site',
    Component: chunkPage('adm-site', (m) => m.NoticesPage),
  },
  { path: 'pages', chunk: 'adm-site', Component: chunkPage('adm-site', (m) => m.PagesPage) },
  {
    path: 'feedbacks',
    chunk: 'adm-site',
    Component: chunkPage('adm-site', (m) => m.FeedbacksPage),
  },
  {
    path: 'themes',
    chunk: 'adm-themes',
    Component: chunkPage('adm-themes', (m) => m.ThemesPage),
  },
  { path: 'settings', chunk: 'adm-settings', Component: AdminSettingsPage },
  { path: 'settings/tiering', chunk: 'adm-tiering', Component: AdminTieringPage },
  { path: 'settings/queues', chunk: 'adm-queues', Component: AdminQueuesPage },
  { path: 'settings/:tab', chunk: 'adm-settings', Component: AdminSettingsPage },
  { path: 'tiering', chunk: 'adm-tiering', Component: AdminTieringPage },
  { path: 'queues', chunk: 'adm-queues', Component: AdminQueuesPage },
] as const;

export const DRIVER_ROUTES: readonly DriverRouteDef[] = (
  ['handle', 'process', 'scan', 'ai', 'oauth', 'mail', 'sms', 'payment'] as const
).map((category) => ({
  category,
  titleKey:
    category === 'payment' ? 'admin.paymentAdmin.title' : `admin.driversPage.${category}Title`,
  supportsTestSend: category === 'mail' || category === 'sms' ? category : undefined,
}));

type ChunkHandle = { chunks: readonly Chunk[]; slices?: readonly LocaleSlice[] };
type ChunkRoute = RouteObject & { handle?: ChunkHandle; children?: ChunkRoute[] };

const PREFETCH_ROUTES: ChunkRoute[] = [
  { path: '/install/*', handle: { chunks: ['inst'] } },
  ...PORTAL_ROUTES.map(
    (r): ChunkRoute => ({ path: r.path, handle: { chunks: [r.chunk], slices: r.slices } }),
  ),
  {
    path: '/admin',
    handle: { chunks: ['adm-layout'] },
    children: [
      { index: true, handle: { chunks: ['dash'] } },
      { path: 'drivers/:category', handle: { chunks: ['adm-drivers'] } },
      ...ADMIN_ROUTES.map((r): ChunkRoute => ({ path: r.path, handle: { chunks: [r.chunk] } })),
    ],
  },
];

function isChunkHandle(v: unknown): v is ChunkHandle {
  return v !== null && typeof v === 'object' && 'chunks' in v && Array.isArray(v.chunks);
}

function matchRouteTarget(path: string): { chunks: Chunk[]; slices: LocaleSlice[] } {
  const pathname = path.split(/[?#]/, 1)[0] || '/';
  const matches = matchRoutes(PREFETCH_ROUTES, pathname) ?? [];
  const chunks = new Set<Chunk>();
  const slices = new Set<LocaleSlice>();
  for (const m of matches) {
    const h = m.route.handle;
    if (!isChunkHandle(h)) continue;
    for (const c of h.chunks) {
      chunks.add(c);
      for (const s of CHUNK_SLICES[c] ?? []) slices.add(s);
    }
    for (const s of h.slices ?? []) slices.add(s);
  }
  return { chunks: Array.from(chunks), slices: Array.from(slices) };
}

export function matchRouteChunks(path: string): Chunk[] {
  return matchRouteTarget(path).chunks;
}

const warmed = new Set<Chunk>();

export function prefetchRoute(path: string): void {
  const { chunks, slices } = matchRouteTarget(path);
  for (const s of slices) void loadLocaleSlice(s).catch(() => {});
  for (const c of chunks) {
    if (warmed.has(c)) continue;
    warmed.add(c);
    void load[c]().catch(() => {
      warmed.delete(c);
    });
  }
}

registerPrefetch(prefetchRoute);
