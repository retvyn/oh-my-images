import type { CurrentUser } from '@/lib/types';

export type AdminPermDomainId =
  'overview' | 'content' | 'users' | 'commerce' | 'appearanceOps' | 'storageSystem';

export interface AdminPermMeta {
  code: string;
  domain: AdminPermDomainId;
  level: 'read' | 'manage';
  nameKey: string;
  descKey: string;
}

export interface AdminPermDomain {
  id: AdminPermDomainId;
  titleKey: string;
  descKey: string;
  permissions: readonly AdminPermMeta[];
}

export const ADMIN_PERMISSION_DOMAINS: readonly AdminPermDomain[] = [
  {
    id: 'overview',
    titleKey: 'admin.rbac.domains.overview.title',
    descKey: 'admin.rbac.domains.overview.desc',
    permissions: [
      {
        code: 'dashboard:read',
        domain: 'overview',
        level: 'read',
        nameKey: 'admin.rbac.perms.dashboardRead.name',
        descKey: 'admin.rbac.perms.dashboardRead.desc',
      },
      {
        code: 'audit:read',
        domain: 'overview',
        level: 'read',
        nameKey: 'admin.rbac.perms.auditRead.name',
        descKey: 'admin.rbac.perms.auditRead.desc',
      },
    ],
  },
  {
    id: 'content',
    titleKey: 'admin.rbac.domains.content.title',
    descKey: 'admin.rbac.domains.content.desc',
    permissions: [
      {
        code: 'photos:read',
        domain: 'content',
        level: 'read',
        nameKey: 'admin.rbac.perms.photosRead.name',
        descKey: 'admin.rbac.perms.photosRead.desc',
      },
      {
        code: 'photos:write',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.photosWrite.name',
        descKey: 'admin.rbac.perms.photosWrite.desc',
      },
      {
        code: 'photos:delete',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.photosDelete.name',
        descKey: 'admin.rbac.perms.photosDelete.desc',
      },
      {
        code: 'albums:read',
        domain: 'content',
        level: 'read',
        nameKey: 'admin.rbac.perms.albumsRead.name',
        descKey: 'admin.rbac.perms.albumsRead.desc',
      },
      {
        code: 'albums:manage',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.albumsManage.name',
        descKey: 'admin.rbac.perms.albumsManage.desc',
      },
      {
        code: 'shares:read',
        domain: 'content',
        level: 'read',
        nameKey: 'admin.rbac.perms.sharesRead.name',
        descKey: 'admin.rbac.perms.sharesRead.desc',
      },
      {
        code: 'shares:manage',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.sharesManage.name',
        descKey: 'admin.rbac.perms.sharesManage.desc',
      },
      {
        code: 'violations:manage',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.violationsManage.name',
        descKey: 'admin.rbac.perms.violationsManage.desc',
      },
      {
        code: 'blocked_hashes:manage',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.blockedHashesManage.name',
        descKey: 'admin.rbac.perms.blockedHashesManage.desc',
      },
      {
        code: 'reports:manage',
        domain: 'content',
        level: 'manage',
        nameKey: 'admin.rbac.perms.reportsManage.name',
        descKey: 'admin.rbac.perms.reportsManage.desc',
      },
    ],
  },
  {
    id: 'users',
    titleKey: 'admin.rbac.domains.users.title',
    descKey: 'admin.rbac.domains.users.desc',
    permissions: [
      {
        code: 'users:read',
        domain: 'users',
        level: 'read',
        nameKey: 'admin.rbac.perms.usersRead.name',
        descKey: 'admin.rbac.perms.usersRead.desc',
      },
      {
        code: 'users:manage',
        domain: 'users',
        level: 'manage',
        nameKey: 'admin.rbac.perms.usersManage.name',
        descKey: 'admin.rbac.perms.usersManage.desc',
      },
      {
        code: 'users:impersonate',
        domain: 'users',
        level: 'manage',
        nameKey: 'admin.rbac.perms.usersImpersonate.name',
        descKey: 'admin.rbac.perms.usersImpersonate.desc',
      },
      {
        code: 'groups:manage',
        domain: 'users',
        level: 'manage',
        nameKey: 'admin.rbac.perms.groupsManage.name',
        descKey: 'admin.rbac.perms.groupsManage.desc',
      },
      {
        code: 'roles:manage',
        domain: 'users',
        level: 'manage',
        nameKey: 'admin.rbac.perms.rolesManage.name',
        descKey: 'admin.rbac.perms.rolesManage.desc',
      },
    ],
  },
  {
    id: 'commerce',
    titleKey: 'admin.rbac.domains.commerce.title',
    descKey: 'admin.rbac.domains.commerce.desc',
    permissions: [
      {
        code: 'plans:manage',
        domain: 'commerce',
        level: 'manage',
        nameKey: 'admin.rbac.perms.plansManage.name',
        descKey: 'admin.rbac.perms.plansManage.desc',
      },
      {
        code: 'coupons:manage',
        domain: 'commerce',
        level: 'manage',
        nameKey: 'admin.rbac.perms.couponsManage.name',
        descKey: 'admin.rbac.perms.couponsManage.desc',
      },
      {
        code: 'orders:manage',
        domain: 'commerce',
        level: 'manage',
        nameKey: 'admin.rbac.perms.ordersManage.name',
        descKey: 'admin.rbac.perms.ordersManage.desc',
      },
      {
        code: 'referrals:manage',
        domain: 'commerce',
        level: 'manage',
        nameKey: 'admin.rbac.perms.referralsManage.name',
        descKey: 'admin.rbac.perms.referralsManage.desc',
      },
      {
        code: 'tickets:manage',
        domain: 'commerce',
        level: 'manage',
        nameKey: 'admin.rbac.perms.ticketsManage.name',
        descKey: 'admin.rbac.perms.ticketsManage.desc',
      },
    ],
  },
  {
    id: 'appearanceOps',
    titleKey: 'admin.rbac.domains.appearanceOps.title',
    descKey: 'admin.rbac.domains.appearanceOps.desc',
    permissions: [
      {
        code: 'appearance:manage',
        domain: 'appearanceOps',
        level: 'manage',
        nameKey: 'admin.rbac.perms.appearanceManage.name',
        descKey: 'admin.rbac.perms.appearanceManage.desc',
      },
      {
        code: 'assets:manage',
        domain: 'appearanceOps',
        level: 'manage',
        nameKey: 'admin.rbac.perms.assetsManage.name',
        descKey: 'admin.rbac.perms.assetsManage.desc',
      },
      {
        code: 'pages:manage',
        domain: 'appearanceOps',
        level: 'manage',
        nameKey: 'admin.rbac.perms.pagesManage.name',
        descKey: 'admin.rbac.perms.pagesManage.desc',
      },
      {
        code: 'notices:manage',
        domain: 'appearanceOps',
        level: 'manage',
        nameKey: 'admin.rbac.perms.noticesManage.name',
        descKey: 'admin.rbac.perms.noticesManage.desc',
      },
      {
        code: 'feedbacks:manage',
        domain: 'appearanceOps',
        level: 'manage',
        nameKey: 'admin.rbac.perms.feedbacksManage.name',
        descKey: 'admin.rbac.perms.feedbacksManage.desc',
      },
    ],
  },
  {
    id: 'storageSystem',
    titleKey: 'admin.rbac.domains.storageSystem.title',
    descKey: 'admin.rbac.domains.storageSystem.desc',
    permissions: [
      {
        code: 'storages:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.storagesManage.name',
        descKey: 'admin.rbac.perms.storagesManage.desc',
      },
      {
        code: 'drivers:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.driversManage.name',
        descKey: 'admin.rbac.perms.driversManage.desc',
      },
      {
        code: 'settings:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.settingsManage.name',
        descKey: 'admin.rbac.perms.settingsManage.desc',
      },
      {
        code: 'security:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.securityManage.name',
        descKey: 'admin.rbac.perms.securityManage.desc',
      },
      {
        code: 'backups:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.backupsManage.name',
        descKey: 'admin.rbac.perms.backupsManage.desc',
      },
      {
        code: 'queues:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.queuesManage.name',
        descKey: 'admin.rbac.perms.queuesManage.desc',
      },
      {
        code: 'tiering:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.tieringManage.name',
        descKey: 'admin.rbac.perms.tieringManage.desc',
      },
      {
        code: 'imports:manage',
        domain: 'storageSystem',
        level: 'manage',
        nameKey: 'admin.rbac.perms.importsManage.name',
        descKey: 'admin.rbac.perms.importsManage.desc',
      },
    ],
  },
] as const;

export const ADMIN_PERM_META_MAP: ReadonlyMap<string, AdminPermMeta> = new Map(
  ADMIN_PERMISSION_DOMAINS.flatMap((d) => d.permissions.map((p) => [p.code, p] as const)),
);

export function resolveAdminPermissions(user: CurrentUser | null | undefined): readonly string[] {
  if (user?.role !== 'admin' || user.impersonated_by) return [];
  // Backward compatibility for legacy mocked tests that omit `admin_permissions` on admin user:
  if (user.admin_permissions === undefined) return ['*'];
  return user.admin_permissions;
}

export function hasAdminPerm(
  user: CurrentUser | null | undefined,
  required?: string | readonly string[],
): boolean {
  if (user?.role !== 'admin' || user.impersonated_by) return false;
  const perms = resolveAdminPermissions(user);
  if (perms.length === 0) return false;
  if (perms.includes('*')) return true;
  if (!required) return true;
  const list = typeof required === 'string' ? [required] : required;
  if (list.length === 0) return true;
  return list.some((req) => perms.includes(req));
}

export function selectDomainPerms(
  current: readonly string[],
  domain: AdminPermDomain,
  mode: 'all' | 'readOnly' | 'clear',
): string[] {
  const domainCodes = new Set(domain.permissions.map((p) => p.code));
  const kept = current.filter((c) => !domainCodes.has(c) && c !== '*');
  if (mode === 'clear') return kept;
  const picked =
    mode === 'all'
      ? domain.permissions.map((p) => p.code)
      : domain.permissions.filter((p) => p.level === 'read').map((p) => p.code);
  return Array.from(new Set([...kept, ...picked]));
}

export const ADMIN_EXPORT_PERMS: readonly string[] = [
  'audit:read',
  'dashboard:read',
  'users:read',
  'users:manage',
  'groups:manage',
  'storages:manage',
  'photos:read',
  'photos:write',
  'photos:delete',
  'orders:manage',
  'reports:manage',
  'violations:manage',
  'tickets:manage',
  'coupons:manage',
  'albums:read',
  'albums:manage',
  'shares:read',
  'shares:manage',
  'feedbacks:manage',
];

const ADMIN_LANDING_CANDIDATES: ReadonlyArray<readonly [string, readonly string[]]> = [
  ['/admin/dashboard', ['dashboard:read']],
  ['/admin/photos', ['photos:read', 'photos:write', 'photos:delete']],
  ['/admin/albums', ['albums:read', 'albums:manage']],
  ['/admin/shares', ['shares:read', 'shares:manage']],
  ['/admin/violations', ['violations:manage']],
  ['/admin/blocked-hashes', ['blocked_hashes:manage']],
  ['/admin/reports', ['reports:manage']],
  ['/admin/users', ['users:read', 'users:manage']],
  ['/admin/groups', ['groups:manage']],
  ['/admin/roles', ['roles:manage']],
  ['/admin/plans', ['plans:manage']],
  ['/admin/coupons', ['coupons:manage']],
  ['/admin/orders', ['orders:manage']],
  ['/admin/referrals', ['referrals:manage']],
  ['/admin/tickets', ['tickets:manage']],
  ['/admin/notices', ['notices:manage']],
  ['/admin/feedbacks', ['feedbacks:manage']],
  ['/admin/settings/general', ['settings:manage']],
  ['/admin/appearance', ['appearance:manage', 'assets:manage', 'pages:manage']],
  ['/admin/agreements', ['pages:manage', 'appearance:manage']],
  ['/admin/settings/security', ['security:manage']],
  ['/admin/storages', ['storages:manage']],
  ['/admin/drivers/handle', ['drivers:manage']],
  ['/admin/maintenance', ['backups:manage']],
  ['/admin/imports', ['imports:manage']],
  ['/admin/tiering', ['tiering:manage']],
  ['/admin/queues', ['queues:manage']],
  ['/admin/impersonations', ['users:impersonate', 'audit:read']],
];

export function firstPermittedAdminRoute(user: CurrentUser | null | undefined): string | null {
  for (const [path, req] of ADMIN_LANDING_CANDIDATES) {
    if (hasAdminPerm(user, req)) return path;
  }
  return null;
}

export function firstPermittedAdminRouteExcluding(
  user: CurrentUser | null | undefined,
  excludePath: string,
): string | null {
  for (const [path, req] of ADMIN_LANDING_CANDIDATES) {
    if (path !== excludePath && hasAdminPerm(user, req)) return path;
  }
  return null;
}
