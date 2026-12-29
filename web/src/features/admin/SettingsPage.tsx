import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useLocation, useParams } from 'react-router';
import { FormDialog, type FormFieldSpec, FormGrid } from '@/components/forms';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import {
  CONFIGS_QUERY_KEY,
  useApiMutation,
  useApiQuery,
  useCurrentUser,
  useOptimisticMutation,
} from '@/components/shell/queries';
import { type StatusMap, toOpts } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { type Rec, str, useAdminGroupsPicker, useAdminStoragesPicker } from '@/features/admin/crud';
import { hasAdminPerm } from '@/lib/admin-permissions';
import { api } from '@/lib/api';
import type * as T from '@/lib/types';

const SET_SECTIONS: ReadonlyArray<readonly [T.SettingsGroupKey, string]> = [
  ['general', 'tabGeneral'],
  ['auth', 'tabAuth'],
  ['control', 'tabControl'],
  ['storage', 'tabStorage'],
  ['security', 'tabSecurity'],
];
const optMap = (pfx: string, ks: string): StatusMap =>
  Object.fromEntries(
    ks.split(' ').map((s): [string, readonly ['secondary', string]] => {
      const [k = '', v = k] = s.split(':');
      return [k, ['secondary', `admin.settingsAdmin.${pfx}${v}`] as const];
    }),
  );
const VIS3_MAP = optMap('vis3', 'off:Off auth_only:AuthOnly public:Public');
const HL_MODE_MAP = optMap('hotlink', 'off:Off whitelist:Whitelist blacklist:Blacklist');
const HL_LIST_MAP = optMap('hotlink', 'whitelist:WhitelistTab blacklist:BlacklistTab');
const TIMEZONE_OPTS: K.OptInput[] = [
  ['UTC', 'UTC'],
  ['Asia/Shanghai', 'Asia/Shanghai (UTC+8)'],
  ['Asia/Hong_Kong', 'Asia/Hong_Kong (UTC+8)'],
  ['Asia/Singapore', 'Asia/Singapore (UTC+8)'],
  ['Asia/Tokyo', 'Asia/Tokyo (UTC+9)'],
  ['Europe/London', 'Europe/London'],
  ['Europe/Berlin', 'Europe/Berlin'],
  ['America/New_York', 'America/New_York'],
  ['America/Los_Angeles', 'America/Los_Angeles'],
];

const boolVal = (raw: unknown, fallback: boolean) =>
  raw === undefined ? fallback : typeof raw === 'boolean' ? raw : raw === 'true';
const numVal = (raw: unknown, fallback: number, min?: number) => {
  const empty = raw === '' || raw == null;
  let n = Number(empty ? fallback : raw);
  if (!Number.isFinite(n)) n = fallback;
  return min !== undefined ? Math.max(min, n) : n;
};
const strArr = (raw: unknown) =>
  Array.isArray(raw) ? raw.map((x) => String(x).trim()).filter(Boolean) : [];

function buildSettingsPayload(
  g: T.SettingsGroupKey,
  c: Rec,
  generalFallback: Rec,
  hl?: T.HotlinkConfigResponse,
): Rec {
  if (g === 'general') {
    const site_name = str(c.site_name ?? c.title);
    const site_url = str(c.site_url ?? c.url);
    return {
      ...c,
      site_name,
      title: site_name,
      subtitle: str(c.subtitle),
      site_url,
      url: site_url,
      logo: str(c.logo),
      description: str(c.description),
      icp: str(c.icp),
      timezone: str(c.timezone) || 'UTC',
    };
  }
  if (g === 'auth') {
    return {
      ...c,
      allow_register: boolVal(c.allow_register, true),
      allow_guest_upload: boolVal(
        c.allow_guest_upload ?? generalFallback.allow_guest_upload,
        false,
      ),
      require_email_verify: boolVal(c.require_email_verify, false),
      require_sms_verify: boolVal(c.require_sms_verify, false),
      captcha_enabled: boolVal(c.captcha_enabled ?? c.enable_captcha, true),
      session_ttl_hours: numVal(c.session_ttl_hours, 168, 1),
      explore_visibility: str(c.explore_visibility) || 'public',
      profile_visibility: str(c.profile_visibility) || 'public',
      banned_email_domains: strArr(c.banned_email_domains),
    };
  }
  if (g === 'control') {
    const gid = str(c.default_group_id);
    return {
      ...c,
      default_group_id: gid === '__none__' ? '' : gid,
      default_capacity_bytes: numVal(c.default_capacity_bytes, 1073741824),
      max_upload_size_bytes: numVal(c.max_upload_size_bytes, 20971520),
    };
  }
  if (g === 'storage') {
    const sid = str(c.default_storage_id);
    return {
      ...c,
      default_storage_id: sid === '__none__' ? '' : sid,
      dedup_enabled: boolVal(c.dedup_enabled, true),
    };
  }
  return {
    hotlink_mode: str(c.hotlink_mode ?? hl?.mode) || 'off',
    rate_limit_per_min: numVal(c.rate_limit_per_min, 120, 10),
    allow_empty_referer: boolVal(c.allow_empty_referer ?? hl?.allow_empty_referer, true),
  };
}

function HotlinkPanel({
  hotlinkQ,
  m,
}: {
  hotlinkQ: ReturnType<typeof useApiQuery<T.HotlinkConfigResponse>>;
  m: ReturnType<typeof useApiMutation>;
}) {
  const { t } = useTranslation();
  const tx = (k: string) => t(`admin.settingsAdmin.${k}`);
  const [listTab, setListTab] = React.useState<T.HotlinkListType>('whitelist');
  const [search, setSearch] = React.useState('');
  const mod = useEntityModal<
    T.HotlinkRule,
    { list_type: T.HotlinkListType; domain: string; note: string; enabled: boolean }
  >((r) => ({
    list_type: listTab,
    domain: r?.domain ?? '',
    note: r?.note ?? '',
    enabled: r?.enabled ?? true,
  }));

  const toggleRule = useOptimisticMutation<
    T.HotlinkConfigResponse,
    { id: string; enabled: boolean }
  >({
    queryKey: ['admin', 'hotlink'],
    mutationFn: ({ id, enabled }) =>
      api.patch(`/api/v1/admin/security/hotlink/rules/${id}`, { enabled }),
    update: (old, { id, enabled }) => ({
      ...old,
      whitelist: old.whitelist.map((r) => (r.id === id ? { ...r, enabled } : r)),
      blacklist: old.blacklist.map((r) => (r.id === id ? { ...r, enabled } : r)),
    }),
  });

  const rules =
    listTab === 'whitelist' ? (hotlinkQ.data?.whitelist ?? []) : (hotlinkQ.data?.blacklist ?? []);
  const q = search.trim().toLowerCase();
  const filtered = q
    ? rules.filter((r) => r.domain.toLowerCase().includes(q) || r.note.toLowerCase().includes(q))
    : rules;
  const moveTo: T.HotlinkListType = listTab === 'whitelist' ? 'blacklist' : 'whitelist';
  const moveLabel = tx(
    moveTo === 'whitelist' ? 'hotlinkMoveToWhitelist' : 'hotlinkMoveToBlacklist',
  );
  const addBtn = (
    <K.Button
      variant="outline"
      size="sm"
      icon={I.Plus}
      className="hit-target text-box-trim"
      onClick={() => mod.openFor(null)}
    >
      {tx('hotlinkAddRule')}
    </K.Button>
  );

  const ruleFields: FormFieldSpec[] = [
    { name: 'list_type', label: tx('hotlinkListType'), type: 'select', map: HL_LIST_MAP },
    {
      name: 'domain',
      label: tx('hotlinkDomain'),
      type: 'text',
      required: true,
      placeholder: tx('hotlinkDomainPlaceholder'),
      mono: true,
    },
    {
      name: 'note',
      label: tx('hotlinkNote'),
      type: 'text',
    },
    { name: 'enabled', label: tx('hotlinkEnabled'), type: 'switch' },
  ];

  return (
    <>
      <K.Box
        title={tx('hotlinkRulesTitle')}
        right={addBtn}
        className="vercel-card"
        bodyCls="space-y-4"
      >
        <div className="flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
          <K.TabBar<T.HotlinkListType>
            value={listTab}
            onChange={setListTab}
            listCls="max-w-full overflow-x-auto"
            items={[
              {
                value: 'whitelist',
                label: (
                  <span className="tabular-nums text-box-trim">
                    {`${tx('hotlinkWhitelistTab')} (${hotlinkQ.data?.whitelist?.length ?? 0})`}
                  </span>
                ),
              },
              {
                value: 'blacklist',
                label: (
                  <span className="tabular-nums text-box-trim">
                    {`${tx('hotlinkBlacklistTab')} (${hotlinkQ.data?.blacklist?.length ?? 0})`}
                  </span>
                ),
              },
            ]}
          />
          <K.SearchBox
            value={search}
            onChange={setSearch}
            placeholder={tx('hotlinkSearchPlaceholder')}
          />
        </div>
        <K.AsyncBlock
          q={hotlinkQ}
          empty={!filtered.length}
          skeleton={<K.Skeleton className="h-32 w-full" />}
          emptyIcon={I.Shield}
          emptyTitle={tx('hotlinkNoRules')}
          emptyAction={addBtn}
        >
          <div className="space-y-2">
            {filtered.map((rule) => (
              <div
                key={rule.id}
                className="stagger-item flex flex-col gap-3 rounded-card bg-subtle px-4 py-3 transition-colors hover:bg-muted sm:flex-row sm:items-center sm:justify-between"
              >
                <div className="min-w-0 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-sm font-medium">{rule.domain}</span>
                    <K.Badge
                      variant={rule.enabled ? 'outline' : 'secondary'}
                      className="text-box-trim"
                    >
                      {t(rule.enabled ? 'common.enabled' : 'common.disabled')}
                    </K.Badge>
                  </div>
                  {rule.note && (
                    <p className="truncate text-xs text-muted-foreground">{rule.note}</p>
                  )}
                </div>
                <div className="gap-bridge-row flex shrink-0 flex-wrap items-center gap-2">
                  <K.Switch
                    checked={rule.enabled}
                    aria-label={tx('hotlinkEnabled')}
                    onCheckedChange={(enabled) => toggleRule.mutate({ id: rule.id, enabled })}
                  />
                  <K.Button
                    variant="outline"
                    size="sm"
                    icon={I.ArrowLeftRight}
                    aria-label={moveLabel}
                    className="hit-target text-box-trim"
                    onClick={() =>
                      m.fire(
                        () =>
                          api.patch(`/api/v1/admin/security/hotlink/rules/${rule.id}`, {
                            list_type: moveTo,
                          }),
                        tx('hotlinkRuleSaved'),
                      )
                    }
                  >
                    <span className="hidden md:inline">{moveLabel}</span>
                  </K.Button>
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={I.Pencil}
                    label={t('common.edit')}
                    className="hit-target"
                    onClick={() => mod.openFor(rule)}
                  />
                  <K.Button
                    variant="ghost"
                    size="icon-sm"
                    icon={I.Trash2}
                    label={t('common.delete')}
                    className="hit-target text-destructive"
                    onClick={() =>
                      m.del(
                        `/api/v1/admin/security/hotlink/rules/${rule.id}`,
                        t('admin.settingsAdmin.hotlinkDeleteConfirm', { domain: rule.domain }),
                        undefined,
                        tx('hotlinkRuleDeleted'),
                      )
                    }
                  />
                </div>
              </div>
            ))}
          </div>
        </K.AsyncBlock>
      </K.Box>
      <FormDialog
        {...mod.modalProps}
        className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
        busy={m.isPending}
        disabled={!mod.draft.v.domain.trim()}
        title={tx(mod.editing ? 'hotlinkEditRule' : 'hotlinkAddRule')}
        idPrefix="hotlink-rule-"
        {...mod.draft.bind}
        fields={ruleFields}
        onSubmit={() => {
          const domain = mod.draft.v.domain.trim();
          if (!domain) return;
          const body = {
            list_type: mod.draft.v.list_type,
            domain,
            note: mod.draft.v.note.trim(),
            enabled: Boolean(mod.draft.v.enabled),
          };
          const editing = mod.editing;
          m.fire(
            () =>
              editing
                ? api.patch(`/api/v1/admin/security/hotlink/rules/${editing.id}`, body)
                : api.post('/api/v1/admin/security/hotlink/rules', body),
            tx('hotlinkRuleSaved'),
            mod.close,
          );
        }}
      />
    </>
  );
}

export function SettingsPage() {
  const { t } = useTranslation();
  const tx = (k: string) => t(`admin.settingsAdmin.${k}`);
  const { pathname, search } = useLocation();
  const user = useCurrentUser();
  const canManageSettings = hasAdminPerm(user, 'settings:manage');
  const canManageSecurity = hasAdminPerm(user, 'security:manage');
  const visibleSections = React.useMemo(
    () =>
      SET_SECTIONS.filter(([k]) =>
        k === 'security' ? canManageSecurity || canManageSettings : canManageSettings,
      ),
    [canManageSettings, canManageSecurity],
  );
  const m = useApiMutation(['admin', 'settings'], ['admin', 'hotlink'], CONFIGS_QUERY_KEY);
  const { tab } = useParams<{ tab?: string }>();
  const pathSeg = pathname.replace(/\/+$/, '').split('/').pop();
  const routeTab = tab ?? (pathSeg !== 'settings' ? pathSeg : undefined);
  const activeTab: T.SettingsGroupKey =
    visibleSections.find(([k]) => k === routeTab)?.[0] ?? visibleSections[0]?.[0] ?? 'general';
  const settingsQ = useApiQuery<T.AdminSettingsResponse>(
    ['admin', 'settings'],
    '/api/v1/admin/settings',
    { enabled: canManageSettings || canManageSecurity },
  );
  const groupsQ = useAdminGroupsPicker(activeTab === 'control' && canManageSettings, (gs) =>
    toOpts(gs, (x) => x.name, ['__none__', '—']),
  );
  const storagesQ = useAdminStoragesPicker(activeTab === 'storage' && canManageSettings, (ss) =>
    toOpts(ss, (s) => `${s.name} (${s.provider})`, ['__none__', '—']),
  );
  const hotlinkQ = useApiQuery<T.HotlinkConfigResponse>(
    ['admin', 'hotlink'],
    '/api/v1/admin/security/hotlink',
    { enabled: activeTab === 'security' && canManageSecurity },
  );
  const [edits, setEdits] = React.useState<Partial<Record<T.SettingsGroupKey, Rec>>>({});

  const setVal = (g: T.SettingsGroupKey, k: string, v: unknown) =>
    setEdits((p) => ({
      ...p,
      [g]: {
        ...p[g],
        [k]: v,
        ...(g === 'general' && k === 'site_name' ? { title: v } : {}),
        ...(g === 'general' && k === 'site_url' ? { url: v } : {}),
      },
    }));

  if (settingsQ.isLoading)
    return (
      <div className="space-y-4">
        <K.Skeleton className="h-8 w-56" />
        <K.Skeleton className="h-72 w-full rounded-card" />
      </div>
    );

  const mergedGroup = (g: T.SettingsGroupKey): Rec => ({
    ...(settingsQ.data?.[g] ?? {}),
    ...(edits[g] ?? {}),
  });
  const activePayload = buildSettingsPayload(
    activeTab,
    mergedGroup(activeTab),
    mergedGroup('general'),
    hotlinkQ.data,
  );
  const activeValues: Rec =
    activeTab === 'control' && !activePayload.default_group_id
      ? { ...activePayload, default_group_id: '__none__' }
      : activeTab === 'storage' && !activePayload.default_storage_id
        ? { ...activePayload, default_storage_id: '__none__' }
        : activePayload;

  const activeFields: FormFieldSpec[] =
    activeTab === 'general'
      ? [
          { name: 'site_name', label: tx('siteTitle'), type: 'text', id: 'set-site-title' },
          { name: 'subtitle', label: tx('siteSubtitle'), type: 'text', id: 'set-site-subtitle' },
          {
            name: 'site_url',
            label: tx('siteUrl'),
            type: 'text',
            id: 'set-site-url',
            placeholder: 'https://img.example.com',
          },
          { name: 'logo', label: tx('siteLogo'), type: 'text', id: 'set-site-logo' },
          {
            name: 'description',
            label: tx('siteDescription'),
            type: 'textarea',
            id: 'set-site-desc',
            span: true,
          },
          { name: 'icp', label: tx('siteIcp'), type: 'text', id: 'set-site-icp' },
          {
            name: 'timezone',
            label: tx('siteTimezone'),
            type: 'select',
            options: TIMEZONE_OPTS,
          },
        ]
      : activeTab === 'auth'
        ? [
            { name: 'allow_register', label: tx('allowRegister'), type: 'switch', span: true },
            {
              name: 'allow_guest_upload',
              label: tx('allowGuestUpload'),
              type: 'switch',
              span: true,
            },
            {
              name: 'require_email_verify',
              label: tx('requireEmailVerify'),
              type: 'switch',
              span: true,
            },
            {
              name: 'require_sms_verify',
              label: tx('requireSmsVerify'),
              type: 'switch',
              span: true,
            },
            { name: 'captcha_enabled', label: tx('enableCaptcha'), type: 'switch', span: true },
            {
              name: 'session_ttl_hours',
              label: tx('sessionTtlHours'),
              type: 'number',
              id: 'set-session-ttl',
              min: 1,
            },
            {
              name: 'explore_visibility',
              label: tx('exploreVisibility'),
              type: 'select',
              map: VIS3_MAP,
            },
            {
              name: 'profile_visibility',
              label: tx('profileVisibility'),
              type: 'select',
              map: VIS3_MAP,
            },
            {
              name: 'banned_email_domains',
              label: tx('bannedEmailDomains'),
              type: 'tags',
              placeholder: tx('bannedEmailDomainsPlaceholder'),
              span: true,
            },
          ]
        : activeTab === 'control'
          ? [
              {
                name: 'default_group_id',
                label: tx('defaultGroupId'),
                type: 'select',
                placeholder: tx('selectGroup'),
                span: true,
                options: groupsQ.data ?? [['__none__', '—']],
              },
              {
                name: 'default_capacity_bytes',
                label: tx('defaultCapacity'),
                type: 'capacity',
              },
              {
                name: 'max_upload_size_bytes',
                label: tx('maxUploadSize'),
                type: 'capacity',
              },
            ]
          : activeTab === 'security'
            ? [
                {
                  name: 'hotlink_mode',
                  label: tx('hotlinkMode'),
                  type: 'select',
                  map: HL_MODE_MAP,
                },
                {
                  name: 'rate_limit_per_min',
                  label: tx('rateLimitPerMin'),
                  type: 'number',
                  id: 'set-rate-limit',
                  min: 10,
                },
                ...(String(activePayload.hotlink_mode ?? 'off') !== 'off'
                  ? [
                      {
                        name: 'allow_empty_referer',
                        label: tx('allowEmptyReferer'),
                        type: 'switch' as const,
                        span: true,
                      },
                    ]
                  : []),
              ]
            : [
                {
                  name: 'default_storage_id',
                  label: tx('defaultStorageId'),
                  type: 'select',
                  placeholder: tx('selectStorage'),
                  span: true,
                  options: storagesQ.data ?? [['__none__', '—']],
                },
                { name: 'dedup_enabled', label: tx('dedupEnabled'), type: 'switch', span: true },
              ];

  const activeSectionMeta = SET_SECTIONS.find(([k]) => k === activeTab) ?? SET_SECTIONS[0];
  const activeTabLbl = activeSectionMeta?.[1] ?? 'tabGeneral';

  const saveActiveGroup = () => {
    const g = activeTab;
    const values = activePayload;
    m.fire(
      async () => {
        await api.put('/api/v1/admin/settings', { group: g, values });
        if (g === 'security' && canManageSecurity) {
          await api.put('/api/v1/admin/security/hotlink/config', {
            mode: values.hotlink_mode,
            allow_empty_referer: values.allow_empty_referer,
          });
        }
      },
      tx('savedGroup'),
      () =>
        setEdits((prev) => {
          const next = { ...prev };
          delete next[g];
          return next;
        }),
    );
  };

  const g = activeTab;
  const currentLocation = `${pathname}${search}`;

  return (
    <PageHeader title={tx(activeTabLbl)}>
      {settingsQ.isError && (
        <K.ErrAlert title={t('common.loadError')} msg={settingsQ.error.message} />
      )}
      <div data-settings-section={g} className="space-y-stack-group">
        <K.Box
          title={g === 'security' ? tx('hotlinkConfigTitle') : tx(activeTabLbl)}
          className="vercel-card"
          bodyCls="space-y-6"
          footer={
            <div className="ml-auto">
              <K.Button
                icon={I.Save}
                loading={m.isPending}
                className="hit-target text-box-trim"
                onClick={saveActiveGroup}
              >
                {tx('saveGroup')}
              </K.Button>
            </div>
          }
        >
          {g === 'control' && (
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border pb-4 text-xs text-secondary-foreground">
              <span>{tx('controlBoundaryHint')}</span>
              <Link
                to="/admin/groups"
                className={K.btnClass('outline', 'sm', 'hit-target text-box-trim shrink-0')}
              >
                <I.ShieldCheck className="h-4 w-4 shrink-0" />
                <span>{t('admin.nav.groups')}</span>
                <I.ArrowUpRight className="h-3 w-3 shrink-0 opacity-70" />
              </Link>
            </div>
          )}
          {g === 'storage' && (
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border pb-4 text-xs text-secondary-foreground">
              <span>{tx('storageBoundaryHint')}</span>
              <div className="flex flex-wrap items-center gap-2">
                <Link
                  to="/admin/storages"
                  className={K.btnClass('outline', 'sm', 'hit-target text-box-trim')}
                >
                  <I.HardDrive className="h-4 w-4 shrink-0" />
                  <span>{t('admin.nav.storages')}</span>
                </Link>
                <Link
                  to="/admin/delivery-ops"
                  className={K.btnClass('outline', 'sm', 'hit-target text-box-trim')}
                >
                  <I.Globe className="h-4 w-4 shrink-0" />
                  <span>{t('admin.console.deliveryOps')}</span>
                </Link>
              </div>
            </div>
          )}
          {g === 'general' && (
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border pb-4 text-xs text-secondary-foreground">
              <span>{tx('appearanceMovedHint')}</span>
              <Link
                to="/admin/appearance"
                state={{ from: currentLocation }}
                className={K.btnClass('outline', 'sm', 'hit-target text-box-trim shrink-0')}
              >
                <I.Palette className="h-4 w-4 shrink-0" />
                <span>{tx('openAppearanceStudio')}</span>
                <I.ArrowUpRight className="h-3 w-3 shrink-0 opacity-70" />
              </Link>
            </div>
          )}
          <FormGrid
            fields={activeFields}
            values={activeValues}
            onChange={(k, v) => setVal(g, k, v)}
          />
        </K.Box>
        {g === 'security' && canManageSecurity && <HotlinkPanel hotlinkQ={hotlinkQ} m={m} />}
      </div>
    </PageHeader>
  );
}
