import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { useLocation, useNavigate } from 'react-router';
import { useConfigs, useCurrentUser } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { firstPermittedAdminRoute, hasAdminPerm } from '@/lib/admin-permissions';
import { fetchList } from '@/lib/api';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;

interface CmdEntry {
  id: string;
  group: string;
  label: string;
  keywords: string;
  to: string;
  Icon: IconCmp;
}

export function CommandPalette({
  open,
  onOpenChange,
  scope = 'portal',
}: {
  open: boolean;
  onOpenChange: (v: boolean) => void;
  scope?: 'portal' | 'admin';
}) {
  const { t } = useTranslation();
  const { pathname, search } = useLocation();
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const [query, setQuery] = React.useState('');
  const [activeIdx, setActiveIdx] = React.useState(0);
  const inputRef = React.useRef<HTMLInputElement | null>(null);

  React.useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        onOpenChange(!open);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, onOpenChange]);

  React.useEffect(() => {
    if (open) {
      setQuery('');
      setActiveIdx(0);
      window.setTimeout(() => inputRef.current?.focus(), 30);
    }
  }, [open]);

  const trimmed = query.trim();
  const photosQ = useQuery({
    queryKey: ['cmd', 'photos', trimmed],
    enabled: scope === 'portal' && open && Boolean(user) && trimmed.length >= 2,
    staleTime: 10_000,
    queryFn: ({ signal }) =>
      fetchList<T.PhotoItem>('/api/v1/user/photos', { q: trimmed, per_page: 6 }, signal),
  });

  const allowGuestUpload = Boolean(configs?.auth?.allow_guest_upload);
  const allowPublicExplore = configs?.auth?.allow_public_explore !== false;

  const entries = React.useMemo<CmdEntry[]>(() => {
    if (scope === 'admin') {
      const adminList: CmdEntry[] = [];
      if (user?.role === 'admin' && !user?.impersonated_by) {
        const adminCandidates: Array<CmdEntry & { requiredPerm: readonly string[] }> = [
          {
            id: 'adm-dash',
            group: t('cmd.manage'),
            label: t('admin.nav.dashboard'),
            keywords: 'admin dashboard 管理 看板',
            to: '/admin',
            Icon: I.BarChart3,
            requiredPerm: ['dashboard:read'],
          },
          {
            id: 'adm-photos',
            group: t('cmd.manage'),
            label: t('admin.nav.photos'),
            keywords: 'photos moderation 图片 管理',
            to: '/admin/photos',
            Icon: I.Image,
            requiredPerm: ['photos:read', 'photos:write', 'photos:delete'],
          },
          {
            id: 'adm-app',
            group: t('cmd.sysSettings'),
            label: t('cmd.appearanceStudio'),
            keywords: 'appearance studio theme 外观 编辑器 配色',
            to: '/admin/appearance',
            Icon: I.Palette,
            requiredPerm: ['appearance:manage', 'assets:manage', 'pages:manage'],
          },
          {
            id: 'adm-users',
            group: t('cmd.manage'),
            label: t('admin.nav.users'),
            keywords: 'users 用户',
            to: '/admin/users',
            Icon: I.Users,
            requiredPerm: ['users:read', 'users:manage'],
          },
          {
            id: 'adm-roles',
            group: t('cmd.manage'),
            label: t('cmd.adminRoles'),
            keywords: 'roles rbac 角色 权限',
            to: '/admin/roles',
            Icon: I.Shield,
            requiredPerm: ['roles:manage'],
          },
          {
            id: 'adm-hash',
            group: t('cmd.manage'),
            label: t('cmd.blockedHashes'),
            keywords: 'phash blocked 违规 哈希 黑名单',
            to: '/admin/blocked-hashes',
            Icon: I.ShieldAlert,
            requiredPerm: ['blocked_hashes:manage'],
          },
          {
            id: 'adm-redeem',
            group: t('cmd.manage'),
            label: t('cmd.redeemCodes'),
            keywords: 'redeem 兑换码',
            to: '/admin/redeem-codes',
            Icon: I.Tag,
            requiredPerm: ['coupons:manage'],
          },
          {
            id: 'adm-set',
            group: t('cmd.sysSettings'),
            label: t('admin.nav.settings'),
            keywords: 'settings 设置 系统',
            to: '/admin/settings/general',
            Icon: I.Settings,
            requiredPerm: ['settings:manage'],
          },
          {
            id: 'adm-deliv',
            group: t('cmd.sysSettings'),
            label: t('cmd.deliveryOps'),
            keywords: 'domain preset cdn migration 域名 预设 迁移',
            to: '/admin/delivery-ops',
            Icon: I.Globe,
            requiredPerm: ['storages:manage'],
          },
          {
            id: 'adm-maint',
            group: t('cmd.sysSettings'),
            label: t('cmd.maintenance'),
            keywords: 'backup reconcile upgrade 备份 校准 升级',
            to: '/admin/maintenance',
            Icon: I.Database,
            requiredPerm: ['backups:manage'],
          },
        ];
        for (const item of adminCandidates) {
          if (hasAdminPerm(user, item.requiredPerm)) {
            adminList.push(item);
          }
        }
      }
      adminList.push({
        id: 'back-portal',
        group: t('cmd.nav'),
        label: t('common.backToPortal'),
        keywords: 'portal home frontend 前台 首页 返回前台',
        to: '/',
        Icon: I.ArrowLeft,
      });
      return adminList;
    }

    const base: CmdEntry[] = [
      {
        id: 'home',
        group: t('cmd.nav'),
        label: t('portal.nav.home'),
        keywords: 'home 首页',
        to: '/',
        Icon: I.Home,
      },
      ...(user || allowGuestUpload
        ? [
            {
              id: 'upload',
              group: t('cmd.nav'),
              label: t('portal.nav.upload'),
              keywords: 'upload 上传',
              to: '/upload',
              Icon: I.Upload,
            },
          ]
        : []),
      ...(allowPublicExplore
        ? [
            {
              id: 'explore',
              group: t('cmd.nav'),
              label: t('portal.nav.explore'),
              keywords: 'explore 广场 探索',
              to: '/explore',
              Icon: I.Compass,
            },
          ]
        : []),
      {
        id: 'plans',
        group: t('cmd.nav'),
        label: t('portal.nav.plans'),
        keywords: 'plans pricing 套餐 定价',
        to: '/pricing',
        Icon: I.Package,
      },
    ];
    if (user) {
      base.push(
        {
          id: 'photos',
          group: t('cmd.library'),
          label: t('portal.nav.photos'),
          keywords: 'photos gallery 图片 图库',
          to: '/photos',
          Icon: I.Image,
        },
        {
          id: 'albums',
          group: t('cmd.library'),
          label: t('portal.nav.albums'),
          keywords: 'albums 相册',
          to: '/albums',
          Icon: I.FolderOpen,
        },
        {
          id: 'shares',
          group: t('cmd.library'),
          label: t('portal.nav.shares'),
          keywords: 'shares 分享',
          to: '/shares',
          Icon: I.Share2,
        },
        {
          id: 'trash',
          group: t('cmd.library'),
          label: t('cmd.trash'),
          keywords: 'trash recycle 最近删除 回收站',
          to: '/trash',
          Icon: I.Trash2,
        },
        {
          id: 'settings-profile',
          group: t('cmd.personal'),
          label: t('common.profile'),
          keywords: 'profile avatar bio 个人资料 头像',
          to: '/settings/profile',
          Icon: I.User,
        },
        {
          id: 'settings-sec',
          group: t('cmd.personal'),
          label: t('cmd.security'),
          keywords: 'security totp passkey 安全 两步验证',
          to: '/settings/security',
          Icon: I.ShieldCheck,
        },
        {
          id: 'settings-pref',
          group: t('cmd.personal'),
          label: t('cmd.preferences'),
          keywords: 'preferences templates 偏好 复制模板',
          to: '/settings/preferences',
          Icon: I.Sliders,
        },
        {
          id: 'settings-tokens',
          group: t('cmd.personal'),
          label: t('portal.nav.tokens'),
          keywords: 'tokens pat api key 令牌 密钥',
          to: '/settings/tokens',
          Icon: I.KeyRound,
        },
        {
          id: 'settings-dev',
          group: t('cmd.personal'),
          label: t('cmd.clientsMcp'),
          keywords: 'api mcp sharex picgo clients 客户端',
          to: '/settings/clients',
          Icon: I.Terminal,
        },
        {
          id: 'settings-wh',
          group: t('cmd.personal'),
          label: t('cmd.webhooks'),
          keywords: 'webhook 回调',
          to: '/settings/webhooks',
          Icon: I.PlugZap,
        },
        {
          id: 'settings-exp',
          group: t('cmd.personal'),
          label: t('cmd.selfExport'),
          keywords: 'export zip 个人导出',
          to: '/settings/exports',
          Icon: I.Archive,
        },
      );
      const adminEntry =
        user.role === 'admin' && !user.impersonated_by ? firstPermittedAdminRoute(user) : null;
      if (adminEntry) {
        base.push({
          id: 'admin-console',
          group: t('cmd.nav'),
          label: t('common.adminConsole'),
          keywords: 'admin console backend 管理后台 后台',
          to: adminEntry,
          Icon: I.Shield,
        });
      }
    }
    return base;
  }, [t, user, scope, allowGuestUpload, allowPublicExplore]);

  const filtered = React.useMemo(() => {
    if (!trimmed) return entries;
    const low = trimmed.toLowerCase();
    return entries.filter(
      (e) =>
        e.label.toLowerCase().includes(low) ||
        e.keywords.toLowerCase().includes(low) ||
        e.to.toLowerCase().includes(low),
    );
  }, [entries, trimmed]);

  const photoHits = photosQ.data ?? [];
  const totalCount = filtered.length + photoHits.length;

  const go = (to: string) => {
    onOpenChange(false);
    const navState =
      to === '/admin/appearance' || to.startsWith('/admin/appearance?')
        ? { from: `${pathname}${search}` }
        : undefined;
    void navigate(to, navState ? { state: navState } : undefined);
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActiveIdx((i) => (totalCount ? (i + 1) % totalCount : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActiveIdx((i) => (totalCount ? (i - 1 + totalCount) % totalCount : 0));
    } else if (e.key === 'Enter' && totalCount > 0) {
      e.preventDefault();
      if (activeIdx < filtered.length) {
        const hit = filtered[activeIdx];
        if (hit) go(hit.to);
      } else {
        const p = photoHits[activeIdx - filtered.length];
        if (p) go(`/photos?q=${encodeURIComponent(p.original_name || p.short_key)}`);
      }
    }
  };

  return (
    <K.Modal
      open={open}
      onOpenChange={onOpenChange}
      hideClose
      srHeader
      title={t('cmd.placeholder')}
      className="w-[calc(100%-2rem)] max-w-xl p-0"
    >
      <div className="flex items-center gap-3 border-b border-border px-4 py-3">
        <I.Search className="h-4 w-4 shrink-0 text-muted-foreground" />
        <input
          ref={inputRef}
          type="text"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActiveIdx(0);
          }}
          onKeyDown={onKeyDown}
          placeholder={t('cmd.placeholder')}
          className="w-full bg-transparent text-sm text-foreground placeholder:text-muted-foreground focus:outline-none"
        />
        <K.Badge variant="outline" className="shrink-0 font-mono text-xs">
          ESC
        </K.Badge>
      </div>
      <div className="max-h-96 overflow-y-auto p-2">
        {filtered.length === 0 && photoHits.length === 0 ? (
          <p className="py-10 text-center text-xs text-muted-foreground">{t('common.noData')}</p>
        ) : (
          <div className="gap-bridge-col flex flex-col gap-1">
            {filtered.map((item, idx) => (
              <button
                key={item.id}
                type="button"
                onClick={() => go(item.to)}
                onMouseEnter={() => setActiveIdx(idx)}
                className={cn(
                  'hit-target text-box-trim flex w-full items-center justify-between gap-3 rounded-inset-2 px-3 py-2 text-left text-sm transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                  idx === activeIdx
                    ? 'bg-muted text-foreground'
                    : 'text-secondary-foreground hover:bg-muted/60',
                )}
              >
                <span className="flex min-w-0 items-center gap-3">
                  <item.Icon className="h-4 w-4 shrink-0 text-muted-foreground" />
                  <span className="truncate">{item.label}</span>
                </span>
                <span className="shrink-0 text-xs text-muted-foreground">{item.group}</span>
              </button>
            ))}
            {photoHits.length > 0 && (
              <>
                <p className="px-3 pt-3 pb-1 text-xs font-medium text-muted-foreground">
                  {t('cmd.photoMatches')}
                </p>
                {photoHits.map((ph, pIdx) => {
                  const idx = filtered.length + pIdx;
                  return (
                    <button
                      key={ph.id}
                      type="button"
                      onClick={() =>
                        go(`/photos?q=${encodeURIComponent(ph.original_name || ph.short_key)}`)
                      }
                      onMouseEnter={() => setActiveIdx(idx)}
                      className={cn(
                        'hit-target text-box-trim flex w-full items-center justify-between gap-3 rounded-inset-2 px-3 py-2 text-left text-sm transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                        idx === activeIdx
                          ? 'bg-muted text-foreground'
                          : 'text-secondary-foreground hover:bg-muted/60',
                      )}
                    >
                      <span className="flex min-w-0 items-center gap-3">
                        <img
                          src={ph.thumbnail_url || ph.url}
                          alt={ph.original_name}
                          className="h-6 w-6 shrink-0 rounded-sm object-cover"
                        />
                        <span className="truncate">{ph.original_name || ph.short_key}</span>
                      </span>
                      <span className="shrink-0 font-mono text-xs text-muted-foreground">
                        {ph.short_key}
                      </span>
                    </button>
                  );
                })}
              </>
            )}
          </div>
        )}
      </div>
    </K.Modal>
  );
}
