import { useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { PageHeader } from '@/components/shell/chrome';
import { useApiMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { useAdminGroupsPicker, useAdminStoragesPicker } from '@/features/admin/crud';
import {
  ADMIN_PERM_META_MAP,
  ADMIN_PERMISSION_DOMAINS,
  type AdminPermDomainId,
  selectDomainPerms,
} from '@/lib/admin-permissions';
import { api } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn, toggleArrayItem } from '@/lib/utils';

// 1. Blocked Perceptual Hashes
export function BlockedHashesPage() {
  const { t, i18n } = useTranslation();
  const mut = useApiMutation(['admin', 'blocked-hashes']);
  const q = useQuery({
    queryKey: ['admin', 'blocked-hashes'],
    queryFn: ({ signal }) =>
      api.get<T.BlockedHashItem[]>('/api/v1/admin/blocked-hashes', undefined, { signal }),
  });
  const [photoId, setPhotoId] = React.useState('');
  const [reason, setReason] = React.useState('');

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.blockedHashes')} />
      <K.Card className="space-y-4 p-5">
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-12">
          <div className="sm:col-span-5">
            <K.TextField
              placeholder={t('admin.ext.photoIdPlaceholder')}
              value={photoId}
              onValue={setPhotoId}
            />
          </div>
          <div className="sm:col-span-5">
            <K.TextField
              placeholder={t('admin.ext.banReason')}
              value={reason}
              onValue={setReason}
            />
          </div>
          <div className="sm:col-span-2">
            <K.Button
              className="w-full"
              icon={I.ShieldAlert}
              loading={mut.isPending}
              disabled={!photoId.trim()}
              onClick={() =>
                mut.fire(
                  () =>
                    api.post('/api/v1/admin/blocked-hashes', {
                      photo_id: photoId.trim(),
                      reason: reason.trim(),
                    }),
                  t('common.savedSuccess'),
                  () => {
                    setPhotoId('');
                    setReason('');
                  },
                )
              }
            >
              {t('admin.ext.banHash')}
            </K.Button>
          </div>
        </div>
        {(q.data ?? []).length === 0 ? (
          <p className="border-t border-border pt-4 text-xs text-muted-foreground">
            {t('common.noData')}
          </p>
        ) : (
          <div className="divide-y divide-border border-t border-border text-xs">
            {(q.data ?? []).map((item) => (
              <div
                key={item.id}
                className="stagger-item flex flex-wrap items-center justify-between gap-2 py-3 last:pb-0"
              >
                <div className="space-y-1">
                  <p className="font-mono font-medium text-foreground">pHash: {item.phash}</p>
                  <p className="text-muted-foreground tabular-nums">
                    {item.reason || '-'} · {formatDateTime(item.created_at, i18n.language)}
                  </p>
                </div>
                <K.Button
                  size="sm"
                  variant="ghost"
                  icon={I.Trash2}
                  onClick={() =>
                    mut.fire(
                      () => api.delete(`/api/v1/admin/blocked-hashes/${item.id}`),
                      t('common.deletedSuccess'),
                    )
                  }
                >
                  {t('common.delete')}
                </K.Button>
              </div>
            ))}
          </div>
        )}
      </K.Card>
    </div>
  );
}

// 2. Fine-Grained Admin Roles RBAC (6-Domain Business Semantic Matrix)
const RBAC_DOMAIN_ICONS: Record<AdminPermDomainId, React.ComponentType<{ className?: string }>> = {
  overview: I.BarChart3,
  content: I.Image,
  users: I.Users,
  commerce: I.Package,
  appearanceOps: I.Palette,
  storageSystem: I.HardDrive,
};

const SYSTEM_ROLE_NAME_KEYS: Record<string, string> = {
  super_admin: 'admin.rbac.systemRoles.superAdmin',
  content_moderator: 'admin.rbac.systemRoles.contentModerator',
  commerce_manager: 'admin.rbac.systemRoles.commerceManager',
  ops_manager: 'admin.rbac.systemRoles.opsManager',
};

const SYSTEM_ROLE_DESC_KEYS: Record<string, string> = {
  super_admin: 'admin.rbac.systemRoleDescs.superAdmin',
  content_moderator: 'admin.rbac.systemRoleDescs.contentModerator',
  commerce_manager: 'admin.rbac.systemRoleDescs.commerceManager',
  ops_manager: 'admin.rbac.systemRoleDescs.opsManager',
};

export function AdminRolesPage() {
  const { t } = useTranslation();
  const mut = useApiMutation(['admin', 'roles']);
  const q = useQuery({
    queryKey: ['admin', 'roles'],
    queryFn: ({ signal }) =>
      api.get<{ roles: T.AdminRoleItem[]; catalog: string[] }>('/api/v1/admin/roles', undefined, {
        signal,
      }),
  });

  const [editorOpen, setEditorOpen] = React.useState(false);
  const [editing, setEditing] = React.useState<T.AdminRoleItem | null>(null);
  const [name, setName] = React.useState('');
  const [desc, setDesc] = React.useState('');
  const [perms, setPerms] = React.useState<string[]>(['dashboard:read']);

  const openCreate = () => {
    setEditing(null);
    setName('');
    setDesc('');
    setPerms(['dashboard:read']);
    setEditorOpen(true);
  };

  const openEdit = (role: T.AdminRoleItem) => {
    setEditing(role);
    setName(role.name);
    setDesc(role.description);
    setPerms(role.permissions.filter((p) => p !== '*'));
    setEditorOpen(true);
  };

  const saveRole = () => {
    const cleanName = name.trim();
    if (!cleanName || !perms.length) return;
    const body = { name: cleanName, description: desc.trim(), permissions: perms };
    mut.fire(
      () =>
        editing
          ? api.put(`/api/v1/admin/roles/${editing.id}`, body)
          : api.post('/api/v1/admin/roles', body),
      t('common.savedSuccess'),
      () => {
        setEditorOpen(false);
        setEditing(null);
      },
    );
  };

  const roles = q.data?.roles ?? [];

  return (
    <div className="space-y-6">
      <PageHeader
        title={t('admin.console.adminRoles')}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <Link
              to="/admin/users?role=admin"
              className={K.btnClass('outline', 'sm', 'hit-target text-box-trim')}
            >
              <I.Users className="h-4 w-4 shrink-0" />
              <span>{t('admin.rbac.assignUsersBtn')}</span>
            </Link>
            <K.Button size="sm" icon={I.Plus} onClick={openCreate}>
              {t('admin.rbac.createRole')}
            </K.Button>
          </div>
        }
      />

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        {roles.map((role) => {
          const isWildcard = role.permissions.includes('*');
          const displayName =
            role.is_system && SYSTEM_ROLE_NAME_KEYS[role.name]
              ? t(SYSTEM_ROLE_NAME_KEYS[role.name] ?? role.name)
              : role.name;
          const displayDesc =
            role.is_system && SYSTEM_ROLE_DESC_KEYS[role.name]
              ? t(SYSTEM_ROLE_DESC_KEYS[role.name] ?? role.description)
              : role.description;
          const domainSummary = ADMIN_PERMISSION_DOMAINS.map((dom) => {
            const matched = isWildcard
              ? dom.permissions.length
              : dom.permissions.filter((p) => role.permissions.includes(p.code)).length;
            return { dom, matched, total: dom.permissions.length };
          }).filter((x) => x.matched > 0);

          return (
            <K.Card key={role.id} className="flex flex-col justify-between gap-4 p-5">
              <div className="space-y-4">
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-base font-semibold text-foreground">{displayName}</h3>
                      <K.Badge variant={role.is_system ? 'secondary' : 'outline'}>
                        {role.is_system ? t('admin.rbac.systemBadge') : t('admin.rbac.customBadge')}
                      </K.Badge>
                      <K.Badge variant="outline" className="tabular-nums">
                        {t('admin.rbac.boundAdmins', { count: role.assigned_user_count ?? 0 })}
                      </K.Badge>
                    </div>
                    {displayDesc && (
                      <p className="text-xs leading-relaxed text-muted-foreground">{displayDesc}</p>
                    )}
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    {!role.is_system && (
                      <>
                        <K.Button
                          size="icon-sm"
                          variant="ghost"
                          icon={I.Pencil}
                          label={t('common.edit')}
                          onClick={() => openEdit(role)}
                        />
                        <K.Button
                          size="icon-sm"
                          variant="ghost"
                          icon={I.Trash2}
                          label={t('common.delete')}
                          className="text-destructive"
                          onClick={() =>
                            mut.confirm(
                              t('admin.rbac.deleteConfirm', { name: displayName }),
                              () => api.delete(`/api/v1/admin/roles/${role.id}`),
                              t('common.deletedSuccess'),
                            )
                          }
                        />
                      </>
                    )}
                  </div>
                </div>

                {isWildcard ? (
                  <p className="text-xs leading-relaxed text-muted-foreground">
                    {t('admin.rbac.fullAccessSummary')}
                  </p>
                ) : (
                  <div className="space-y-2">
                    <div className="flex flex-wrap gap-2">
                      {domainSummary.map(({ dom, matched, total }) => {
                        const Icon = RBAC_DOMAIN_ICONS[dom.id];
                        return (
                          <span
                            key={dom.id}
                            className="inline-flex items-center gap-1 rounded-inset-1 border border-border bg-subtle px-3 py-1 text-xs text-foreground tabular-nums"
                          >
                            <Icon className="h-3 w-3 shrink-0 text-primary" />
                            <span>{t(dom.titleKey)}</span>
                            <span className="text-muted-foreground">
                              {matched}/{total}
                            </span>
                          </span>
                        );
                      })}
                    </div>
                    <div className="flex flex-wrap gap-1 pt-1">
                      {role.permissions.slice(0, 8).map((code) => {
                        const meta = ADMIN_PERM_META_MAP.get(code);
                        return (
                          <K.Badge key={code} variant="secondary" className="text-xs font-normal">
                            {meta ? t(meta.nameKey) : code}
                          </K.Badge>
                        );
                      })}
                      {role.permissions.length > 8 && (
                        <K.Badge variant="outline" className="text-xs tabular-nums">
                          +{role.permissions.length - 8}
                        </K.Badge>
                      )}
                    </div>
                  </div>
                )}
              </div>

              <div className="flex items-center justify-between border-t border-border pt-3 text-xs">
                <span className="text-muted-foreground tabular-nums">
                  {isWildcard
                    ? t('admin.rbac.allPermsLabel')
                    : t('admin.rbac.permCountLabel', { count: role.permissions.length })}
                </span>
                <Link
                  to="/admin/users?role=admin"
                  className="inline-flex items-center gap-1 font-medium text-primary hover:opacity-85"
                >
                  <span>{t('admin.rbac.goAssign')}</span>
                  <I.ArrowUpRight className="h-3 w-3 shrink-0" />
                </Link>
              </div>
            </K.Card>
          );
        })}
      </div>

      {/* 6-Domain Business Semantic Permission Matrix Modal */}
      <K.Modal
        open={editorOpen}
        onOpenChange={(o) => {
          setEditorOpen(o);
          if (!o) setEditing(null);
        }}
        title={editing ? t('admin.rbac.editRole') : t('admin.rbac.createRole')}
        className="w-[calc(100%-1.5rem)] max-w-4xl"
        busy={mut.isPending}
        disabled={!name.trim() || perms.length === 0}
        submitLabel={editing ? t('common.save') : t('common.create')}
        onSubmit={saveRole}
      >
        <div className="space-y-5">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <K.TextField
              id="role-name"
              label={t('common.name')}
              required
              placeholder={t('admin.rbac.namePlaceholder')}
              value={name}
              onValue={setName}
            />
            <K.TextField
              id="role-desc"
              label={t('common.description')}
              placeholder={t('admin.rbac.descPlaceholder')}
              value={desc}
              onValue={setDesc}
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-y border-border py-2 text-xs">
            <span className="text-muted-foreground tabular-nums">
              {t('admin.rbac.selectedCount', {
                selected: perms.length,
                total: ADMIN_PERMISSION_DOMAINS.reduce((acc, d) => acc + d.permissions.length, 0),
              })}
            </span>
            <div className="gap-bridge-row flex items-center gap-2">
              <K.Button
                size="sm"
                variant="outline"
                onClick={() =>
                  setPerms(
                    ADMIN_PERMISSION_DOMAINS.flatMap((d) => d.permissions.map((p) => p.code)),
                  )
                }
              >
                {t('admin.rbac.selectAll')}
              </K.Button>
              <K.Button size="sm" variant="ghost" onClick={() => setPerms([])}>
                {t('admin.rbac.clearAll')}
              </K.Button>
            </div>
          </div>

          <div className="grid grid-cols-1 gap-6 md:grid-cols-2">
            {ADMIN_PERMISSION_DOMAINS.map((domain) => {
              const Icon = RBAC_DOMAIN_ICONS[domain.id];
              const selectedInDomain = domain.permissions.filter((p) =>
                perms.includes(p.code),
              ).length;
              const hasReadOnly = domain.permissions.some((p) => p.level === 'read');

              return (
                <div key={domain.id} data-rbac-domain={domain.id} className="flex flex-col">
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2">
                    <div className="flex min-w-0 items-center gap-2">
                      <Icon className="h-4 w-4 shrink-0 text-primary" />
                      <h4 className="text-sm font-semibold text-foreground">
                        {t(domain.titleKey)}
                      </h4>
                      <span className="text-box-trim rounded-inset-1 bg-subtle px-2 py-1 text-xs text-muted-foreground tabular-nums">
                        {selectedInDomain}/{domain.permissions.length}
                      </span>
                    </div>
                    <div className="gap-bridge-row flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        onClick={() => setPerms((cur) => selectDomainPerms(cur, domain, 'all'))}
                        className="hit-target text-box-trim inline-flex items-center rounded-inset-1 border border-border px-2 py-1 text-xs text-secondary-foreground transition-[border-color,color,transform] duration-150 ease-snappy hover:border-border-strong hover:text-foreground active:scale-[0.98]"
                      >
                        {t('admin.rbac.selectAll')}
                      </button>
                      <K.Tooltip
                        content={
                          hasReadOnly ? t('admin.rbac.readOnly') : t('admin.rbac.noReadOnlyHint')
                        }
                      >
                        <button
                          type="button"
                          disabled={!hasReadOnly}
                          onClick={() =>
                            setPerms((cur) => selectDomainPerms(cur, domain, 'readOnly'))
                          }
                          className="hit-target text-box-trim inline-flex items-center rounded-inset-1 border border-border px-2 py-1 text-xs text-secondary-foreground transition-[border-color,color,transform] duration-150 ease-snappy hover:border-border-strong hover:text-foreground active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-40"
                        >
                          {t('admin.rbac.readOnly')}
                        </button>
                      </K.Tooltip>
                      <button
                        type="button"
                        onClick={() => setPerms((cur) => selectDomainPerms(cur, domain, 'clear'))}
                        className="hit-target text-box-trim inline-flex items-center rounded-inset-1 px-2 py-1 text-xs text-muted-foreground transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98]"
                      >
                        {t('admin.rbac.clearAll')}
                      </button>
                    </div>
                  </div>

                  <div className="divide-y divide-border">
                    {domain.permissions.map((perm) => {
                      const checked = perms.includes(perm.code);
                      return (
                        <label
                          key={perm.code}
                          htmlFor={`rbac-${perm.code}`}
                          className={cn(
                            'flex cursor-pointer items-start gap-3 px-2 py-2 transition-colors duration-150',
                            checked ? 'bg-primary/6' : 'hover:bg-subtle/60',
                          )}
                        >
                          <K.Checkbox
                            id={`rbac-${perm.code}`}
                            checked={checked}
                            onCheckedChange={() => setPerms((p) => toggleArrayItem(p, perm.code))}
                            className="mt-1"
                          />
                          <div className="min-w-0 flex-1 space-y-1">
                            <div className="flex flex-wrap items-center justify-between gap-2">
                              <span className="text-xs font-medium text-foreground">
                                {t(perm.nameKey)}
                              </span>
                              <span className="font-mono text-xs text-muted-foreground">
                                {perm.code}
                              </span>
                            </div>
                            <p className="text-xs leading-relaxed text-muted-foreground">
                              {t(perm.descKey)}
                            </p>
                          </div>
                        </label>
                      );
                    })}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </K.Modal>
    </div>
  );
}

// 3. Redeem Codes Admin
export function RedeemCodesPage() {
  const { t } = useTranslation();
  const mut = useApiMutation(['admin', 'redeem-codes']);
  const groupsQ = useAdminGroupsPicker(true, (gs) => gs);
  const q = useQuery({
    queryKey: ['admin', 'redeem-codes'],
    queryFn: ({ signal }) =>
      api.get<T.RedeemCodeItem[]>('/api/v1/admin/redeem-codes', undefined, { signal }),
  });
  const [rewardType, setRewardType] = React.useState<'capacity' | 'group' | 'traffic'>('capacity');
  const [groupId, setGroupId] = React.useState('');
  const [mb, setMb] = React.useState('1024');
  const [days, setDays] = React.useState('30');
  const [maxUses, setMaxUses] = React.useState('1');

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.redeemCodes')} />
      <K.Card className="space-y-4 p-5">
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-4">
          <K.Field label={t('admin.ext.rewardType')}>
            <K.SelectField
              value={rewardType}
              onChange={(v) => setRewardType(v as 'capacity' | 'group' | 'traffic')}
              options={[
                ['capacity', t('admin.ext.rewardCapacity')],
                ['traffic', t('admin.ext.rewardTraffic')],
                ['group', t('admin.ext.rewardGroup')],
              ]}
            />
          </K.Field>
          {rewardType === 'group' ? (
            <K.Field label={t('admin.users.group')}>
              <K.SelectField
                value={groupId || '__none__'}
                onChange={(v) => setGroupId(v === '__none__' ? '' : v)}
                options={[
                  ['__none__', '—'],
                  ...(groupsQ.data ?? []).map((g): [string, string] => [g.id, g.name]),
                ]}
              />
            </K.Field>
          ) : (
            <K.TextField label={t('admin.ext.sizeMib')} value={mb} onValue={setMb} />
          )}
          <K.TextField label={t('admin.ext.durationDays')} value={days} onValue={setDays} />
          <K.TextField label={t('admin.ext.maxUses')} value={maxUses} onValue={setMaxUses} />
        </div>
        <K.Button
          size="sm"
          icon={I.Plus}
          loading={mut.isPending}
          onClick={() =>
            mut.fire(
              () =>
                api.post('/api/v1/admin/redeem-codes', {
                  reward_type: rewardType,
                  group_id: rewardType === 'group' ? groupId || null : null,
                  capacity_bytes: rewardType === 'capacity' ? Number(mb) * 1024 * 1024 : 0,
                  traffic_bytes: rewardType === 'traffic' ? Number(mb) * 1024 * 1024 : 0,
                  duration_days: Number(days) || null,
                  max_uses: Number(maxUses) || 1,
                }),
              t('common.savedSuccess'),
            )
          }
        >
          {t('admin.ext.generateCode')}
        </K.Button>
      </K.Card>
      <K.Card className="divide-y divide-border p-0 text-xs">
        {(q.data ?? []).length === 0 ? (
          <p className="py-10 text-center text-muted-foreground">{t('common.noData')}</p>
        ) : (
          (q.data ?? []).map((rc) => (
            <div
              key={rc.id}
              className="stagger-item flex flex-wrap items-center justify-between gap-2 px-4 py-3"
            >
              <div className="flex items-center gap-3">
                <span className="font-mono font-semibold text-foreground">{rc.code}</span>
                <K.Badge variant="secondary">{rc.reward_type}</K.Badge>
                <span className="font-mono text-muted-foreground tabular-nums">
                  {rc.used_count}/{rc.max_uses}
                </span>
              </div>
              <div className="gap-bridge-row flex gap-1">
                <K.CopyButton value={rc.code} size="icon-sm" variant="ghost" />
                <K.Button
                  size="icon-sm"
                  variant="ghost"
                  icon={I.Trash2}
                  label={t('common.delete')}
                  onClick={() =>
                    mut.fire(
                      () => api.delete(`/api/v1/admin/redeem-codes/${rc.id}`),
                      t('common.deletedSuccess'),
                    )
                  }
                />
              </div>
            </div>
          ))
        )}
      </K.Card>
    </div>
  );
}

// 4. Referrals Admin
export function ReferralsAdminPage() {
  const { t, i18n } = useTranslation();
  const q = useQuery({
    queryKey: ['admin', 'referrals'],
    queryFn: ({ signal }) =>
      api.get<T.ReferralRewardItem[]>('/api/v1/admin/referrals', undefined, { signal }),
  });

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.referrals')} />
      <K.Card className="divide-y divide-border p-0 text-xs">
        {(q.data ?? []).length === 0 ? (
          <p className="py-10 text-center text-muted-foreground">{t('common.noData')}</p>
        ) : (
          (q.data ?? []).map((r) => (
            <div
              key={r.id}
              className="stagger-item flex flex-wrap items-center justify-between gap-2 px-4 py-3"
            >
              <div>
                <span className="font-medium text-foreground">{r.inviter_username}</span>
                <I.ArrowRight
                  aria-hidden="true"
                  className="mx-2 inline h-3 w-3 shrink-0 text-muted-foreground"
                />
                <span className="font-medium text-foreground">{r.invitee_username}</span>
                <p className="font-mono text-muted-foreground tabular-nums">
                  +{formatBytes(r.reward_capacity_bytes)} ·{' '}
                  {t('admin.ext.maturesAt', {
                    date: formatDateTime(r.mature_at, i18n.language),
                  })}
                </p>
              </div>
              <K.Badge
                variant={
                  r.status === 'granted'
                    ? 'success'
                    : r.status === 'revoked'
                      ? 'destructive'
                      : 'secondary'
                }
              >
                {r.status}
              </K.Badge>
            </div>
          ))
        )}
      </K.Card>
    </div>
  );
}

// 5. Notification Templates & Broadcast
export function NotificationsOpsPage() {
  const { t } = useTranslation();
  const mut = useApiMutation(['admin', 'notif-templates']);
  const tplsQ = useQuery({
    queryKey: ['admin', 'notif-templates'],
    queryFn: ({ signal }) =>
      api.get<T.NotificationTemplateItem[]>('/api/v1/admin/notification-templates', undefined, {
        signal,
      }),
  });
  const [title, setTitle] = React.useState('');
  const [body, setBody] = React.useState('');

  return (
    <div className="space-y-6">
      <PageHeader
        title={t('admin.console.notifOps')}
        actions={
          <Link
            to="/admin/notices"
            className={K.btnClass('outline', 'sm', 'hit-target text-box-trim shrink-0')}
          >
            <I.Bell className="h-4 w-4 shrink-0" />
            <span>{t('admin.nav.notices')}</span>
            <I.ArrowUpRight className="h-3 w-3 shrink-0 opacity-70" />
          </Link>
        }
      />
      <K.Card className="space-y-4 p-6">
        <h3 className="text-sm font-semibold text-foreground">{t('admin.ext.broadcastTitle')}</h3>
        <K.TextField label={t('common.title')} value={title} onValue={setTitle} />
        <K.TextField
          label={t('ops.contentLabel')}
          multiline
          rows={3}
          value={body}
          onValue={setBody}
        />
        <K.Button
          size="sm"
          icon={I.Send}
          loading={mut.isPending}
          disabled={!title.trim() || !body.trim()}
          onClick={() =>
            mut.fire(
              () =>
                api.post('/api/v1/admin/notifications/broadcast', {
                  title: title.trim(),
                  body: body.trim(),
                }),
              t('admin.ext.broadcastSent'),
              () => {
                setTitle('');
                setBody('');
              },
            )
          }
        >
          {t('admin.ext.sendBroadcast')}
        </K.Button>
      </K.Card>
      <K.Card className="space-y-3 p-5">
        <h3 className="text-sm font-semibold text-foreground">{t('admin.ext.templatesTitle')}</h3>
        <div className="divide-y divide-border border-t border-border text-xs">
          {(tplsQ.data ?? []).map((tpl) => (
            <div key={tpl.code} className="space-y-1 py-3 last:pb-0">
              <div className="flex items-center justify-between">
                <span className="font-mono font-semibold text-foreground">{tpl.code}</span>
                <K.Badge variant={tpl.is_enabled ? 'success' : 'secondary'}>
                  {tpl.channels.join(', ')}
                </K.Badge>
              </div>
              <p className="text-foreground">{tpl.title_template}</p>
              <p className="text-muted-foreground">{tpl.body_template}</p>
            </div>
          ))}
        </div>
      </K.Card>
    </div>
  );
}

// 6. Delivery Ops Hub: Presets, Storage Domains, CDN Refreshes, Online Migrations, Placeholders
export function DeliveryOpsPage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const [sub, setSub] = React.useState<
    'presets' | 'domains' | 'cdn' | 'migrations' | 'placeholders'
  >('presets');
  const storagesQ = useAdminStoragesPicker(true, (ss) => ss);
  const mut = useApiMutation(
    ['admin', 'presets'],
    ['admin', 'domains'],
    ['admin', 'cdn'],
    ['admin', 'migrations'],
    ['admin', 'placeholders'],
  );

  const presetsQ = useQuery({
    queryKey: ['admin', 'presets'],
    enabled: sub === 'presets',
    queryFn: ({ signal }) =>
      api.get<T.ImagePresetItem[]>('/api/v1/admin/presets', undefined, { signal }),
  });
  const domainsQ = useQuery({
    queryKey: ['admin', 'domains'],
    enabled: sub === 'domains',
    queryFn: ({ signal }) =>
      api.get<T.StorageDomainItem[]>('/api/v1/admin/storage-domains', undefined, { signal }),
  });
  const cdnQ = useQuery({
    queryKey: ['admin', 'cdn'],
    enabled: sub === 'cdn',
    queryFn: ({ signal }) =>
      api.get<T.CdnRefreshItem[]>('/api/v1/admin/cdn-refreshes', undefined, { signal }),
  });
  const migQ = useQuery({
    queryKey: ['admin', 'migrations'],
    enabled: sub === 'migrations',
    queryFn: ({ signal }) =>
      api.get<T.StorageMigrationItem[]>('/api/v1/admin/storage-migrations', undefined, { signal }),
  });
  const phQ = useQuery({
    queryKey: ['admin', 'placeholders'],
    enabled: sub === 'placeholders',
    queryFn: ({ signal }) =>
      api.get<T.ImagePlaceholderItem[]>('/api/v1/admin/placeholders', undefined, { signal }),
  });

  const [pSlug, setPSlug] = React.useState('');
  const [pName, setPName] = React.useState('');
  const [pWidth, setPWidth] = React.useState('1200');
  const [pFmt, setPFmt] = React.useState('webp');
  const [dStorage, setDStorage] = React.useState('');
  const [dHost, setDHost] = React.useState('');
  const [dMode, setDMode] = React.useState<'proxy' | 'signed' | 'direct'>('proxy');
  const [cdnUrls, setCdnUrls] = React.useState('');
  const [mSrc, setMSrc] = React.useState('');
  const [mDst, setMDst] = React.useState('');

  const uploadPlaceholder = (kind: string, e: React.ChangeEvent<HTMLInputElement>) => {
    const f = e.target.files?.[0];
    if (!f) return;
    const fd = new FormData();
    fd.append('file', f);
    mut.fire(
      () => api.put(`/api/v1/admin/placeholders/${kind}`, fd),
      t('common.savedSuccess'),
      () => {
        void qc.invalidateQueries({ queryKey: ['admin', 'placeholders'] });
      },
    );
    e.target.value = '';
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title={t('admin.console.deliveryOps')}
        actions={
          <>
            <Link
              to="/admin/storages"
              className={K.btnClass('outline', 'sm', 'hit-target text-box-trim shrink-0')}
            >
              <I.HardDrive className="h-4 w-4 shrink-0" />
              <span>{t('admin.nav.storages')}</span>
            </Link>
            <Link
              to="/admin/settings/storage"
              className={K.btnClass('outline', 'sm', 'hit-target text-box-trim shrink-0')}
            >
              <I.Database className="h-4 w-4 shrink-0" />
              <span>{t('admin.settingsAdmin.tabStorage')}</span>
            </Link>
          </>
        }
      />
      <div className="gap-bridge-row flex flex-wrap gap-2">
        {(
          [
            ['presets', t('admin.ext.tabPresets')],
            ['domains', t('admin.ext.tabDomains')],
            ['cdn', t('admin.ext.tabCdn')],
            ['migrations', t('admin.ext.tabMigrations')],
            ['placeholders', t('admin.ext.tabPlaceholders')],
          ] as const
        ).map(([k, lbl]) => (
          <K.Button
            key={k}
            size="sm"
            variant={sub === k ? 'default' : 'outline'}
            onClick={() => setSub(k)}
          >
            {lbl}
          </K.Button>
        ))}
      </div>

      {sub === 'presets' && (
        <K.Card className="space-y-4 p-5">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-4">
            <K.TextField label={t('admin.ext.presetSlug')} value={pSlug} onValue={setPSlug} />
            <K.TextField label={t('common.name')} value={pName} onValue={setPName} />
            <K.TextField label={t('admin.ext.presetWidth')} value={pWidth} onValue={setPWidth} />
            <K.TextField label={t('admin.ext.presetFormat')} value={pFmt} onValue={setPFmt} />
          </div>
          <K.Button
            size="sm"
            icon={I.Plus}
            disabled={!pSlug.trim()}
            onClick={() =>
              mut.fire(
                () =>
                  api.post('/api/v1/admin/presets', {
                    slug: pSlug.trim(),
                    name: pName.trim() || pSlug.trim(),
                    options: { w: Number(pWidth) || 1200, fmt: pFmt.trim() || 'webp', q: 82 },
                  }),
                t('common.savedSuccess'),
                () => {
                  setPSlug('');
                  setPName('');
                },
              )
            }
          >
            {t('common.create')}
          </K.Button>
          {(presetsQ.data ?? []).length === 0 ? (
            <p className="border-t border-border pt-4 text-xs text-muted-foreground">
              {t('common.noData')}
            </p>
          ) : (
            <div className="divide-y divide-border border-t border-border text-xs">
              {(presetsQ.data ?? []).map((pr) => (
                <div key={pr.id} className="flex items-center justify-between py-3 last:pb-0">
                  <div>
                    <span className="font-mono font-semibold text-foreground">
                      /i/&lt;key&gt;/{pr.slug}
                    </span>
                    <span className="ml-2 text-muted-foreground">
                      {t('admin.ext.revision', { rev: pr.revision })}
                    </span>
                  </div>
                  <K.Button
                    size="icon-sm"
                    variant="ghost"
                    icon={I.Trash2}
                    label={t('common.delete')}
                    onClick={() =>
                      mut.fire(
                        () => api.delete(`/api/v1/admin/presets/${pr.id}`),
                        t('common.deletedSuccess'),
                      )
                    }
                  />
                </div>
              ))}
            </div>
          )}
        </K.Card>
      )}

      {sub === 'domains' && (
        <K.Card className="space-y-4 p-5">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <K.Field label={t('admin.nav.storages')}>
              <K.SelectField
                value={dStorage || '__none__'}
                onChange={(v) => setDStorage(v === '__none__' ? '' : v)}
                options={[
                  ['__none__', '—'],
                  ...(storagesQ.data ?? []).map((s): [string, string] => [s.id, s.name]),
                ]}
              />
            </K.Field>
            <K.TextField
              label={t('admin.ext.domainUrl')}
              placeholder="https://cdn.example.com"
              value={dHost}
              onValue={setDHost}
            />
            <K.Field label={t('admin.ext.accessMode')}>
              <K.SelectField
                value={dMode}
                onChange={(v) => setDMode(v as 'proxy' | 'signed' | 'direct')}
                options={[
                  ['proxy', t('admin.ext.accessProxy')],
                  ['signed', t('admin.ext.accessSigned')],
                  ['direct', t('admin.ext.accessDirect')],
                ]}
              />
            </K.Field>
          </div>
          <K.Button
            size="sm"
            icon={I.Plus}
            disabled={!dStorage || !dHost.trim()}
            onClick={() =>
              mut.fire(
                () =>
                  api.post('/api/v1/admin/storage-domains', {
                    storage_id: dStorage,
                    domain: dHost.trim(),
                    access_mode: dMode,
                    is_default: true,
                  }),
                t('common.savedSuccess'),
                () => setDHost(''),
              )
            }
          >
            {t('common.add')}
          </K.Button>
          {(domainsQ.data ?? []).length === 0 ? (
            <p className="border-t border-border pt-4 text-xs text-muted-foreground">
              {t('common.noData')}
            </p>
          ) : (
            <div className="divide-y divide-border border-t border-border text-xs">
              {(domainsQ.data ?? []).map((d) => (
                <div key={d.id} className="flex items-center justify-between py-3 last:pb-0">
                  <div className="flex items-center gap-2">
                    <span className="font-mono font-medium">{d.domain}</span>
                    <K.Badge variant="outline">{d.access_mode}</K.Badge>
                  </div>
                  <K.Button
                    size="icon-sm"
                    variant="ghost"
                    icon={I.Trash2}
                    label={t('common.delete')}
                    onClick={() =>
                      mut.fire(
                        () => api.delete(`/api/v1/admin/storage-domains/${d.id}`),
                        t('common.deletedSuccess'),
                      )
                    }
                  />
                </div>
              ))}
            </div>
          )}
        </K.Card>
      )}

      {sub === 'cdn' && (
        <K.Card className="space-y-4 p-5">
          <K.TextField
            label={t('admin.ext.cdnUrlsLabel')}
            multiline
            rows={3}
            value={cdnUrls}
            onValue={setCdnUrls}
          />
          <div className="flex gap-2">
            <K.Button
              size="sm"
              icon={I.RefreshCw}
              onClick={() =>
                mut.fire(
                  () =>
                    api.post('/api/v1/admin/cdn-refreshes', {
                      provider: 'http',
                      urls: cdnUrls
                        .split('\n')
                        .map((s) => s.trim())
                        .filter(Boolean),
                    }),
                  t('common.savedSuccess'),
                  () => setCdnUrls(''),
                )
              }
            >
              {t('admin.ext.enqueuePurge')}
            </K.Button>
            <K.Button
              size="sm"
              variant="outline"
              onClick={() =>
                mut.fire(
                  () => api.post('/api/v1/admin/cdn-refreshes/process'),
                  t('common.savedSuccess'),
                )
              }
            >
              {t('admin.ext.runPurgeNow')}
            </K.Button>
          </div>
          {(cdnQ.data ?? []).length === 0 ? (
            <p className="border-t border-border pt-4 text-xs text-muted-foreground">
              {t('common.noData')}
            </p>
          ) : (
            <div className="divide-y divide-border border-t border-border text-xs">
              {(cdnQ.data ?? []).map((c) => (
                <div key={c.id} className="flex items-center justify-between py-3 last:pb-0">
                  <span className="font-mono">
                    {c.provider} · {t('admin.ext.urlCount', { count: c.urls.length })}
                  </span>
                  <K.Badge variant={c.status === 'completed' ? 'success' : 'secondary'}>
                    {c.status}
                  </K.Badge>
                </div>
              ))}
            </div>
          )}
        </K.Card>
      )}

      {sub === 'migrations' && (
        <K.Card className="space-y-4 p-5">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <K.Field label={t('admin.ext.sourceStorage')}>
              <K.SelectField
                value={mSrc || '__none__'}
                onChange={(v) => setMSrc(v === '__none__' ? '' : v)}
                options={[
                  ['__none__', '—'],
                  ...(storagesQ.data ?? []).map((s): [string, string] => [s.id, s.name]),
                ]}
              />
            </K.Field>
            <K.Field label={t('admin.ext.targetStorage')}>
              <K.SelectField
                value={mDst || '__none__'}
                onChange={(v) => setMDst(v === '__none__' ? '' : v)}
                options={[
                  ['__none__', '—'],
                  ...(storagesQ.data ?? []).map((s): [string, string] => [s.id, s.name]),
                ]}
              />
            </K.Field>
          </div>
          <K.Button
            size="sm"
            icon={I.Play}
            disabled={!mSrc || !mDst || mSrc === mDst}
            onClick={() =>
              mut.fire(
                () =>
                  api.post('/api/v1/admin/storage-migrations', {
                    source_storage_id: mSrc,
                    target_storage_id: mDst,
                  }),
                t('common.savedSuccess'),
              )
            }
          >
            {t('admin.ext.startMigration')}
          </K.Button>
          {(migQ.data ?? []).length === 0 ? (
            <p className="border-t border-border pt-4 text-xs text-muted-foreground">
              {t('common.noData')}
            </p>
          ) : (
            <div className="divide-y divide-border border-t border-border text-xs">
              {(migQ.data ?? []).map((m) => (
                <div
                  key={m.id}
                  className="flex flex-wrap items-center justify-between gap-2 py-3 last:pb-0"
                >
                  <div>
                    <span className="font-mono font-medium">
                      {t('admin.ext.migrationProgress', {
                        migrated: m.migrated_blobs,
                        total: m.total_blobs,
                        failed: m.failed_blobs,
                      })}
                    </span>
                    <K.Badge
                      className="ml-2"
                      variant={m.status === 'completed' ? 'success' : 'secondary'}
                    >
                      {m.status}
                    </K.Badge>
                  </div>
                  <div className="flex gap-2">
                    {m.status === 'running' && (
                      <>
                        <K.Button
                          size="sm"
                          variant="outline"
                          onClick={() =>
                            mut.fire(
                              () =>
                                api.post(`/api/v1/admin/storage-migrations/${m.id}/step`, {
                                  batch_size: 20,
                                }),
                              t('common.savedSuccess'),
                            )
                          }
                        >
                          {t('admin.ext.migrationStep')}
                        </K.Button>
                        <K.Button
                          size="sm"
                          variant="outline"
                          onClick={() =>
                            mut.fire(
                              () =>
                                api.put(`/api/v1/admin/storage-migrations/${m.id}/status`, {
                                  status: 'paused',
                                }),
                              t('common.savedSuccess'),
                            )
                          }
                        >
                          {t('admin.ext.migrationPause')}
                        </K.Button>
                      </>
                    )}
                    {m.status === 'paused' && (
                      <K.Button
                        size="sm"
                        variant="outline"
                        onClick={() =>
                          mut.fire(
                            () =>
                              api.put(`/api/v1/admin/storage-migrations/${m.id}/status`, {
                                status: 'running',
                              }),
                            t('common.savedSuccess'),
                          )
                        }
                      >
                        {t('admin.ext.migrationResume')}
                      </K.Button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          )}
        </K.Card>
      )}

      {sub === 'placeholders' && (
        <K.Card className="divide-y divide-border px-5 py-1">
          {(['blocked', 'hotlink', 'quota_exceeded', 'not_found'] as const).map((kind) => {
            const cur = (phQ.data ?? []).find((x) => x.kind === kind);
            return (
              <div key={kind} className="flex items-center justify-between gap-3 py-4 text-xs">
                <div>
                  <p className="font-mono font-semibold text-foreground">{kind}</p>
                  <p className="text-muted-foreground tabular-nums">
                    {cur
                      ? `${cur.mime_type} (${formatBytes(cur.size_bytes)})`
                      : t('common.notConfigured')}
                  </p>
                </div>
                <div className="gap-bridge-row flex gap-2">
                  <label className={K.btnClass('outline', 'sm', 'cursor-pointer')}>
                    <I.Upload className="h-3 w-3" />
                    <span>{t('portal.nav.upload')}</span>
                    <input
                      type="file"
                      accept="image/*"
                      className="hidden"
                      onChange={(e) => uploadPlaceholder(kind, e)}
                    />
                  </label>
                  {cur && (
                    <K.Button
                      size="icon-sm"
                      variant="ghost"
                      icon={I.Trash2}
                      label={t('common.delete')}
                      onClick={() =>
                        mut.fire(
                          () => api.delete(`/api/v1/admin/placeholders/${kind}`),
                          t('common.deletedSuccess'),
                        )
                      }
                    />
                  )}
                </div>
              </div>
            );
          })}
        </K.Card>
      )}
    </div>
  );
}

// 7. Agreements Publisher (Standalone SiteAssetsPage ablated -> absorbed into Appearance Studio ?tab=assets)
export function AgreementsAdminPage() {
  const { t } = useTranslation();
  const mut = useApiMutation(['admin', 'agreements']);
  const q = useQuery({
    queryKey: ['admin', 'agreements'],
    queryFn: ({ signal }) =>
      api.get<T.AgreementItem[]>('/api/v1/admin/agreements', undefined, { signal }),
  });
  const [kind, setKind] = React.useState('terms');
  const [version, setVersion] = React.useState('1.0');
  const [title, setTitle] = React.useState('');
  const [content, setContent] = React.useState('');

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.agreements')} />
      <K.Card className="space-y-4 p-5">
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <K.Field label={t('admin.ext.agreementKind')}>
            <K.SelectField
              value={kind}
              onChange={setKind}
              options={[
                ['terms', t('admin.ext.agreementTerms')],
                ['privacy', t('admin.ext.agreementPrivacy')],
                ['cookie', t('admin.ext.agreementCookie')],
                ['upload_policy', t('admin.ext.agreementUpload')],
              ]}
            />
          </K.Field>
          <K.TextField
            label={t('admin.ext.agreementVersion')}
            value={version}
            onValue={setVersion}
          />
          <K.TextField label={t('common.title')} value={title} onValue={setTitle} />
        </div>
        <K.TextField
          label={t('ops.contentLabel')}
          multiline
          rows={5}
          value={content}
          onValue={setContent}
        />
        <K.Button
          size="sm"
          icon={I.Send}
          loading={mut.isPending}
          disabled={!title.trim() || !content.trim()}
          onClick={() =>
            mut.fire(
              () =>
                api.post('/api/v1/admin/agreements', {
                  kind,
                  version: version.trim(),
                  title: title.trim(),
                  content,
                }),
              t('common.savedSuccess'),
            )
          }
        >
          {t('studio.publish')}
        </K.Button>
      </K.Card>
      <K.Card className="divide-y divide-border p-0 text-xs">
        {(q.data ?? []).length === 0 ? (
          <p className="py-10 text-center text-muted-foreground">{t('common.noData')}</p>
        ) : (
          (q.data ?? []).map((ag) => (
            <div key={ag.id} className="flex items-center justify-between px-4 py-3">
              <div>
                <span className="font-semibold text-foreground">{ag.title}</span>
                <span className="ml-2 font-mono text-muted-foreground">
                  ({ag.kind} v{ag.version})
                </span>
              </div>
              <K.Badge variant={ag.is_active ? 'success' : 'secondary'}>
                {ag.is_active ? t('admin.ext.agreementActive') : t('admin.ext.agreementArchived')}
              </K.Badge>
            </div>
          ))
        )}
      </K.Card>
    </div>
  );
}

// 9. Maintenance: DB Backups, Queue Pause, Metrics Recompute, Reconcile Usage, Over-Quota Cleanup
export function MaintenancePage() {
  const { t, i18n } = useTranslation();
  const mut = useApiMutation(['admin', 'backups'], ['admin', 'queue-pause']);
  const backupsQ = useQuery({
    queryKey: ['admin', 'backups'],
    queryFn: ({ signal }) =>
      api.get<T.DbBackupItem[]>('/api/v1/admin/backups', undefined, { signal }),
  });
  const pauseQ = useQuery({
    queryKey: ['admin', 'queue-pause'],
    queryFn: ({ signal }) =>
      api.get<{ paused: boolean }>('/api/v1/admin/queues/pause', undefined, { signal }),
  });
  const [report, setReport] = React.useState<string>('');

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.maintenance')} />
      <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
        <K.Card className="space-y-4 p-6">
          <div className="flex items-center justify-between">
            <h3 className="text-sm font-semibold text-foreground">{t('admin.ext.queuePause')}</h3>
            <K.Switch
              checked={Boolean(pauseQ.data?.paused)}
              onCheckedChange={(v) =>
                mut.fire(
                  () => api.put('/api/v1/admin/queues/pause', { paused: v }),
                  t('common.savedSuccess'),
                )
              }
            />
          </div>
          <div className="gap-bridge-row flex flex-wrap gap-2 pt-2">
            <K.Button
              size="sm"
              variant="outline"
              onClick={() =>
                mut.fire(
                  () => api.post<Record<string, unknown>>('/api/v1/admin/ops/reconcile-usage'),
                  t('common.savedSuccess'),
                  (r) => setReport(JSON.stringify(r, null, 2)),
                )
              }
            >
              {t('admin.ext.reconcileUsage')}
            </K.Button>
            <K.Button
              size="sm"
              variant="outline"
              onClick={() =>
                mut.fire(
                  () =>
                    api.post<Record<string, unknown>>('/api/v1/admin/ops/cleanup-over-quota', {
                      dry_run: true,
                    }),
                  t('common.savedSuccess'),
                  (r) => setReport(JSON.stringify(r, null, 2)),
                )
              }
            >
              {t('admin.ext.overQuotaDryRun')}
            </K.Button>
            <K.Button
              size="sm"
              variant="outline"
              onClick={() =>
                mut.fire(
                  () => api.post<Record<string, unknown>>('/api/v1/admin/ops/collect-metrics', {}),
                  t('common.savedSuccess'),
                  (r) => setReport(JSON.stringify(r, null, 2)),
                )
              }
            >
              {t('admin.ext.collectMetrics')}
            </K.Button>
          </div>
          {report && (
            <pre className="overflow-auto rounded-md border border-border bg-subtle p-3 font-mono text-xs text-foreground">
              {report}
            </pre>
          )}
        </K.Card>

        <K.Card className="space-y-4 p-6">
          <div className="flex items-center justify-between">
            <h3 className="text-sm font-semibold text-foreground">{t('admin.ext.backupsTitle')}</h3>
            <K.Button
              size="sm"
              icon={I.Database}
              loading={mut.isPending}
              onClick={() =>
                mut.fire(() => api.post('/api/v1/admin/backups', {}), t('common.savedSuccess'))
              }
            >
              {t('admin.ext.triggerBackup')}
            </K.Button>
          </div>
          {(backupsQ.data ?? []).length === 0 ? (
            <p className="border-t border-border pt-4 text-xs text-muted-foreground">
              {t('common.noData')}
            </p>
          ) : (
            <div className="divide-y divide-border border-t border-border text-xs">
              {(backupsQ.data ?? []).map((b) => (
                <div
                  key={b.id}
                  className="stagger-item flex items-center justify-between py-2 last:pb-0"
                >
                  <div>
                    <p className="font-mono text-foreground">{b.object_key}</p>
                    <p className="text-muted-foreground tabular-nums">
                      {formatBytes(b.size_bytes)} · {formatDateTime(b.created_at, i18n.language)}
                    </p>
                  </div>
                  <K.Badge variant={b.status === 'completed' ? 'success' : 'destructive'}>
                    {b.status}
                  </K.Badge>
                </div>
              ))}
            </div>
          )}
        </K.Card>
      </div>
    </div>
  );
}

// 10. Migration Importer (Chevereto / EasyImage)
export function MigrationImportsPage() {
  const { t, i18n } = useTranslation();
  const mut = useApiMutation(['admin', 'imports']);
  const q = useQuery({
    queryKey: ['admin', 'imports'],
    queryFn: ({ signal }) =>
      api.get<T.MigrationImportItem[]>('/api/v1/admin/migration-imports', undefined, { signal }),
  });
  const [src, setSrc] = React.useState('chevereto');
  const [dsn, setDsn] = React.useState('');

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.imports')} />
      <K.Card className="space-y-4 p-5">
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <K.Field label={t('admin.ext.importSource')}>
            <K.SelectField
              value={src}
              onChange={setSrc}
              options={[
                ['chevereto', 'Chevereto'],
                ['easyimage', 'EasyImage'],
              ]}
            />
          </K.Field>
          <div className="sm:col-span-2">
            <K.TextField label={t('admin.ext.importDsn')} value={dsn} onValue={setDsn} />
          </div>
        </div>
        <K.Button
          size="sm"
          icon={I.Upload}
          loading={mut.isPending}
          onClick={() =>
            mut.fire(
              () =>
                api.post('/api/v1/admin/migration-imports', {
                  source_type: src,
                  config: { source: dsn, items: [] },
                }),
              t('common.savedSuccess'),
            )
          }
        >
          {t('admin.ext.startImport')}
        </K.Button>
      </K.Card>
      <K.Card className="divide-y divide-border p-0 text-xs">
        {(q.data ?? []).length === 0 ? (
          <p className="py-10 text-center text-muted-foreground">{t('common.noData')}</p>
        ) : (
          (q.data ?? []).map((im) => (
            <div key={im.id} className="stagger-item flex items-center justify-between px-4 py-3">
              <span className="font-mono tabular-nums">
                {im.source_type} · {im.imported_items}/{im.total_items} ·{' '}
                {formatDateTime(im.created_at, i18n.language)}
              </span>
              <K.Badge variant="success">{im.status}</K.Badge>
            </div>
          ))
        )}
      </K.Card>
    </div>
  );
}

// 11. Impersonation Audit Log
export function ImpersonationsPage() {
  const { t, i18n } = useTranslation();
  const q = useQuery({
    queryKey: ['admin', 'impersonations'],
    queryFn: ({ signal }) =>
      api.get<T.ImpersonationItem[]>('/api/v1/admin/impersonations', undefined, { signal }),
  });

  return (
    <div className="space-y-6">
      <PageHeader title={t('admin.console.impersonations')} />
      <K.Card className="divide-y divide-border p-0 text-xs">
        {(q.data ?? []).length === 0 ? (
          <p className="py-10 text-center text-muted-foreground">{t('common.noData')}</p>
        ) : (
          (q.data ?? []).map((im) => (
            <div
              key={im.id}
              className="stagger-item flex flex-wrap items-center justify-between gap-2 px-4 py-3"
            >
              <div>
                <p className="font-medium text-foreground">
                  {im.target_username || im.target_user_id}
                </p>
                <p className="text-muted-foreground">{im.reason}</p>
              </div>
              <div className="text-right font-mono text-muted-foreground tabular-nums">
                <p>{formatDateTime(im.created_at, i18n.language)}</p>
                <p>
                  {im.ended_at
                    ? t('admin.ext.impersonationEnded')
                    : t('admin.ext.impersonationExpires', {
                        date: formatDateTime(im.expires_at, i18n.language),
                      })}
                </p>
              </div>
            </div>
          ))
        )}
      </K.Card>
    </div>
  );
}
