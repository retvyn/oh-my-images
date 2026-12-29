import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { ChannelVerifyBlock } from '@/components/auth-blocks';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { StatBar } from '@/components/media';
import { PageHeader, resolveAvatarUrl } from '@/components/shell/chrome';
import { useDraft } from '@/components/shell/hooks';
import {
  CONFIGS_QUERY_KEY,
  useApiMutation,
  useApiQuery,
  useConfigs,
  useOptimisticMutation,
  useSelectList,
} from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api, fetchList } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import type * as T from '@/lib/types';
import { cn, isSafeUrl } from '@/lib/utils';
import { dtCell, scopeT } from './user-helpers';

const TOKENS_KEY = ['user', 'tokens'] as const;

const DEFAULT_ABILITIES = ['photos:upload', 'photos:read'];
const ABILITIES =
  'photos:upload photos:read photos:write photos:delete albums:read albums:write albums:delete shares:read shares:write shares:delete ai:read ai:write profile:read'
    .split(' ')
    .map((id) => ({ id, label: id, mono: true }));

export function TokensPage({ embedded = false }: { embedded?: boolean } = {}) {
  const { t, i18n } = useTranslation();
  const kx = scopeT(t, 'tokens');
  const m = useApiMutation(TOKENS_KEY);
  const [open, setOpen] = React.useState(false);
  const f = useDraft({ name: '', expDays: 'never' });
  const [abilities, setAbilities] = React.useState<string[]>(DEFAULT_ABILITIES);
  const [revealed, setRevealed] = React.useState<string | null>(null);
  const q = useSelectList<T.PersonalAccessToken>(TOKENS_KEY, '/api/v1/user/tokens');

  const revokeMut = useOptimisticMutation<T.PersonalAccessToken[], string>({
    queryKey: TOKENS_KEY,
    mutationFn: (id) => api.delete(`/api/v1/user/tokens/${id}`),
    update: (prev, id) => prev.filter((it) => it.id !== id),
    successMessage: t('common.deletedSuccess'),
  });

  const toggleAb = (ab: string) =>
    setAbilities((p) => {
      const next = p.includes(ab) ? p.filter((x) => x !== ab) : [...p, ab];
      return next.length ? next : DEFAULT_ABILITIES;
    });
  const expOpts: K.OptInput[] = ['Never', '7d', '30d', '90d', '365d'].map((d) => [
    d === 'Never' ? 'never' : d.slice(0, -1),
    kx(`expiry${d}`),
  ]);

  const actionsBar = (
    <div className="flex flex-wrap items-center gap-2">
      <Link to="/settings/clients" className={K.btnClass('outline', 'sm')}>
        <I.Terminal className="h-4 w-4" />
        <span>{t('userSettings.tabClients')}</span>
      </Link>
      <K.Button
        size="sm"
        icon={I.Plus}
        className="min-h-10 sm:min-h-8"
        onClick={() => setOpen(true)}
      >
        {kx('createBtn')}
      </K.Button>
    </div>
  );

  return (
    <div className="space-y-6">
      {embedded ? (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h2 className="text-lg font-semibold text-foreground">{kx('title')}</h2>
          {actionsBar}
        </div>
      ) : (
        <PageHeader title={kx('title')} actions={actionsBar} />
      )}
      <K.DataCardTable
        q={q}
        rows={q.data ?? []}
        rowKey={(tok) => tok.id}
        empty={t('common.noData')}
        headers={[
          kx('nameLabel'),
          kx('abilitiesLabel'),
          kx('lastUsed'),
          kx('expiryLabel'),
          t('common.createdAt'),
          [t('common.actions'), 'w-24 text-right'],
        ]}
        cells={(tok) => [
          [
            <div key="n" className="flex items-center gap-2">
              <I.KeyRound className="h-4 w-4 text-muted-foreground" />
              <span>{tok.name}</span>
            </div>,
            'font-medium',
          ],
          <div key="ab" className="flex flex-wrap gap-1">
            {(tok.abilities ?? ['*']).map((ab) => (
              <K.Badge key={ab} variant="secondary" className="font-mono text-xs">
                {ab}
              </K.Badge>
            ))}
          </div>,
          dtCell(tok.last_used_at, i18n.language, kx('neverUsed')),
          dtCell(tok.expires_at, i18n.language, kx('expiryNever')),
          dtCell(tok.created_at, i18n.language),
          [
            <K.Button
              key="r"
              variant="ghost"
              size="sm"
              icon={I.Trash2}
              className="min-h-10 text-destructive sm:min-h-8"
              onClick={() => {
                if (!window.confirm(kx('revokeConfirm', { name: tok.name }))) return;
                revokeMut.mutate(tok.id);
              }}
            >
              {kx('revoke')}
            </K.Button>,
            'text-right',
          ],
        ]}
      />
      <K.Modal
        open={open}
        onOpenChange={setOpen}
        className="w-[calc(100%-1.5rem)] max-w-md"
        title={kx('createBtn')}
        busy={m.isPending}
        disabled={!f.v.name.trim()}
        submitLabel={t('common.create')}
        onSubmit={() => {
          if (!f.v.name.trim()) return;
          const expires_at =
            f.v.expDays === 'never'
              ? null
              : new Date(Date.now() + Number(f.v.expDays) * 86_400_000).toISOString();
          m.fire(
            () =>
              api.post<T.PersonalAccessToken>('/api/v1/user/tokens', {
                name: f.v.name.trim(),
                abilities,
                expires_at,
              }),
            false,
            (created) => {
              setOpen(false);
              f.reset();
              setAbilities(DEFAULT_ABILITIES);
              const sec = created.token ?? '';
              if (sec) setRevealed(sec);
            },
          );
        }}
      >
        <FormGrid
          cols={1}
          {...f.bind}
          fields={[
            {
              name: 'name',
              label: kx('nameLabel'),
              type: 'text',
              id: 'token-name',
              required: true,
            },
            { name: 'expDays', label: kx('expiryLabel'), type: 'select', options: expOpts },
          ]}
        />
        <K.Field label={kx('abilitiesLabel')}>
          <K.CheckGrid
            prefix="token-ability"
            className="bg-subtle"
            items={ABILITIES}
            selected={abilities}
            onToggle={toggleAb}
          />
        </K.Field>
      </K.Modal>
      <K.Modal
        {...K.bindOpen(revealed, setRevealed)}
        className="w-[calc(100%-1.5rem)] max-w-lg"
        title={kx('createdTitle')}
        closeBtn
      >
        <K.CopyInput value={revealed ?? ''} />
      </K.Modal>
    </div>
  );
}

function BindChannelCard({
  channel,
  value,
  onSuccess,
}: {
  channel: 'mail' | 'sms';
  value?: string | null;
  onSuccess: () => void;
}) {
  const { t: px } = useTranslation('translation', { keyPrefix: 'profile' });
  const m = useApiMutation();
  const [target, setTarget] = React.useState('');
  const [code, setCode] = React.useState('');
  const isMail = channel === 'mail';
  return (
    <K.Box
      icon={isMail ? I.Mail : I.Phone}
      title={px(isMail ? 'bindEmailTitle' : 'bindPhoneTitle')}
      right={
        <K.Badge
          variant={value ? 'success' : 'secondary'}
          className="max-w-44 truncate tabular-nums sm:max-w-none"
        >
          {value ? px('currentBound', { value }) : px('unbound')}
        </K.Badge>
      }
    >
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault();
          m.fire(
            () =>
              api.post(isMail ? '/api/v1/user/bind-email' : '/api/v1/user/bind-phone', {
                target: target.trim(),
                code: code.trim(),
              }),
            px('bindSuccess'),
            () => {
              setTarget('');
              setCode('');
              onSuccess();
            },
          );
        }}
      >
        <ChannelVerifyBlock
          channel={channel}
          event="bind"
          captchaId={`bind-captcha-${channel}`}
          target={target}
          onTarget={setTarget}
          code={code}
          onCode={setCode}
          showCaptcha
          showCode
          codeRequired
          busy={m.isPending}
        />
        <K.Button
          type="submit"
          variant="outline"
          size="sm"
          loading={m.isPending}
          disabled={!target.trim() || !code.trim()}
          className="min-h-10 sm:min-h-8"
        >
          {px('bindBtn')}
        </K.Button>
      </form>
    </K.Box>
  );
}

type ProfileBasicFields = {
  nickname: string;
  bio: string;
  avatarKey: string;
  bgKey: string;
};

export function ProfilePage({ embedded = false }: { embedded?: boolean } = {}) {
  const { t } = useTranslation();
  const px = scopeT(t, 'profile');
  const ox = scopeT(t, 'oauth');
  const { data: configs } = useConfigs();
  const m = useApiMutation(['user', 'profile'], CONFIGS_QUERY_KEY, ['oauth', 'binds']);
  const profQ = useApiQuery<T.UserProfile>(['user', 'profile'], '/api/v1/user/profile');
  // Keep query params omitted (not useSelectList) so exact-path `/api/v1/oauth/binds` routes match.
  const bindsQ = useQuery({
    queryKey: ['oauth', 'binds'],
    queryFn: ({ signal }) => fetchList<T.OAuthBindItem>('/api/v1/oauth/binds', undefined, signal),
  });
  const [basicEdits, setBasicEdits] = React.useState<Partial<ProfileBasicFields>>({});
  const pwdDraft = useDraft({ oldPwd: '', newPwd: '', confPwd: '' });
  const p = profQ.data;

  if (profQ.isLoading)
    return (
      <div className="space-y-4">
        <K.Skeleton className="h-32 w-full rounded-card" />
        <K.Skeleton className="h-64 w-full rounded-card" />
      </div>
    );
  if (profQ.isError || !p)
    return <K.ErrAlert title={t('common.loadError')} msg={profQ.error?.message} />;

  const basicValues: ProfileBasicFields = {
    nickname: p.nickname ?? '',
    bio: p.bio ?? '',
    avatarKey: p.avatar_key ?? '',
    bgKey: p.background_key ?? '',
    ...basicEdits,
  };
  const onBasicChange = (k: string, v: unknown) =>
    setBasicEdits((prev) => ({ ...prev, [k]: String(v ?? '') }));
  const basicFields: FormFieldSpec[] = [
    { name: 'nickname', label: px('nickname'), type: 'text', id: 'prof-nickname', span: true },
    { name: 'bio', label: px('bio'), type: 'textarea', id: 'prof-bio', rows: 3, span: true },
    { name: 'avatarKey', label: px('avatarKey'), type: 'text', id: 'prof-avatar', mono: true },
    { name: 'bgKey', label: px('backgroundKey'), type: 'text', id: 'prof-bg', mono: true },
  ];
  const pwdFields: FormFieldSpec[] = [
    {
      name: 'oldPwd',
      label: t('auth.oldPassword'),
      type: 'password',
      id: 'pwd-old',
      required: true,
    },
    {
      name: 'newPwd',
      label: t('auth.newPassword'),
      type: 'password',
      id: 'pwd-new',
      required: true,
      minLength: 8,
    },
    {
      name: 'confPwd',
      label: t('auth.confirmPassword'),
      type: 'password',
      id: 'pwd-confirm',
      required: true,
      minLength: 8,
    },
  ];
  const [totalCap, usedCap] = [
    Math.max(1, p.total_capacity || p.base_capacity || 1),
    Math.max(0, p.used_capacity || 0),
  ];
  const usagePct = Math.min(100, Math.round((usedCap / totalCap) * 100));
  const bindChannels = (['mail', 'sms'] as const).filter((ch) =>
    ch === 'mail'
      ? Boolean(configs?.auth?.mail_enabled || p.email)
      : Boolean(configs?.auth?.sms_enabled || p.phone),
  );
  const providers = configs?.oauth_providers ?? [];
  const binds = bindsQ.data ?? [];
  const bindMap = new Map(binds.map((b) => [b.driver_id, b]));
  const oauthRows = [
    ...providers.map((pr) => ({
      key: pr.id,
      id: pr.id,
      name: pr.name,
      iconUrl: pr.icon_url,
      bind: bindMap.get(pr.id),
    })),
    ...binds
      .filter((b) => !providers.some((pr) => pr.id === b.driver_id))
      .map((b) => ({
        key: b.id,
        id: b.driver_id,
        name: b.driver_name || b.provider,
        iconUrl: '',
        bind: b,
      })),
  ];

  return (
    <div className="space-y-6">
      {!embedded && <PageHeader title={px('title')} />}
      <K.Card className="flex flex-col gap-6 p-4 sm:p-6 md:flex-row md:items-center md:justify-between">
        <div className="flex min-w-0 items-center gap-4">
          <K.UserAvatar
            src={resolveAvatarUrl(p)}
            name={p.nickname || p.username}
            alt={p.username}
            className="h-14 w-14 shrink-0"
          />
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="type-vercel-heading-sm text-box-trim break-words text-foreground">
                {p.nickname || p.username}
              </h2>
              {p.role === 'admin' && <K.Badge variant="default">{p.role}</K.Badge>}
              {p.group?.name && (
                <K.Badge variant="outline">{`${px('roleGroup')}: ${p.group.name}`}</K.Badge>
              )}
            </div>
            <p className="truncate font-mono text-xs text-muted-foreground">@{p.username}</p>
          </div>
        </div>
        <div className="w-full max-w-sm space-y-2">
          <StatBar
            className="w-full"
            left={
              <span className="flex items-center gap-2 font-sans font-medium text-muted-foreground">
                <I.HardDrive className="h-4 w-4" />
                {px('quotaTitle')}
              </span>
            }
            right={`${usagePct}%`}
            pct={usagePct}
          />
          <p className="text-xs text-muted-foreground tabular-nums">
            {px('usedOfTotal', { used: formatBytes(usedCap), total: formatBytes(totalCap) })}
          </p>
        </div>
      </K.Card>
      <K.TabBar
        defaultValue="basic"
        keepAlive
        listCls="max-w-full overflow-x-auto"
        contentCls="space-y-5"
        items={[
          {
            value: 'basic',
            label: px('basicTab'),
            icon: I.User,
            body: (
              <K.Card className="p-4 sm:p-6">
                <form
                  className="max-w-xl space-y-4"
                  onSubmit={(e) => {
                    e.preventDefault();
                    m.fire(
                      () =>
                        api.post('/api/v1/user/profile', {
                          nickname: basicValues.nickname.trim(),
                          bio: basicValues.bio.trim(),
                          avatar_key: basicValues.avatarKey.trim(),
                          background_key: basicValues.bgKey.trim(),
                        }),
                      t('common.savedSuccess'),
                      () => setBasicEdits({}),
                    );
                  }}
                >
                  <FormGrid values={basicValues} onChange={onBasicChange} fields={basicFields} />
                  <K.Button
                    type="submit"
                    loading={m.isPending}
                    icon={I.Save}
                    className="min-h-10 sm:min-h-9"
                  >
                    {t('common.save')}
                  </K.Button>
                </form>
              </K.Card>
            ),
          },
          {
            value: 'security',
            label: px('securityTab'),
            icon: I.Shield,
            body: (
              <>
                <K.Box icon={I.KeyRound} title={px('changePasswordTitle')}>
                  <form
                    className="max-w-md space-y-4"
                    onSubmit={(e) => {
                      e.preventDefault();
                      if (pwdDraft.v.newPwd !== pwdDraft.v.confPwd) {
                        K.toast({
                          variant: 'destructive',
                          title: t('auth.passwordMismatch'),
                        });
                        return;
                      }
                      m.fire(
                        () =>
                          api.put('/api/v1/user/password', {
                            old_password: pwdDraft.v.oldPwd,
                            new_password: pwdDraft.v.newPwd,
                          }),
                        px('passwordUpdated'),
                        () => pwdDraft.reset(),
                      );
                    }}
                  >
                    <FormGrid cols={1} {...pwdDraft.bind} fields={pwdFields} />
                    <K.Button type="submit" loading={m.isPending} className="min-h-10 sm:min-h-9">
                      {t('common.save')}
                    </K.Button>
                  </form>
                </K.Box>
                {bindChannels.length > 0 && (
                  <div
                    className={cn(
                      'grid grid-cols-1 gap-5',
                      bindChannels.length > 1 && 'lg:grid-cols-2',
                    )}
                  >
                    {bindChannels.map((ch) => (
                      <BindChannelCard
                        key={ch}
                        channel={ch}
                        value={ch === 'mail' ? p.email : p.phone}
                        onSuccess={() => void m.inv()}
                      />
                    ))}
                  </div>
                )}
                <K.Box icon={I.Link2} title={ox('bindsTitle')}>
                  <K.AsyncBlock
                    q={bindsQ}
                    empty={!oauthRows.length}
                    skeleton={<K.Skeleton className="h-16 w-full" />}
                    emptyNode={<p className="text-xs text-muted-foreground">{ox('noProviders')}</p>}
                  >
                    <div className="divide-y divide-border">
                      {oauthRows.map((it) => (
                        <div
                          key={it.key}
                          className="flex flex-wrap items-center justify-between gap-3 py-3 first:pt-0 last:pb-0"
                        >
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            {it.iconUrl && isSafeUrl(it.iconUrl) ? (
                              <img
                                src={it.iconUrl}
                                alt={it.name}
                                width={20}
                                height={20}
                                loading="lazy"
                                decoding="async"
                                onError={(e) => {
                                  e.currentTarget.style.display = 'none';
                                }}
                                className="h-5 w-5 shrink-0 object-contain"
                              />
                            ) : (
                              <I.Link2 className="h-4 w-4 shrink-0 text-muted-foreground" />
                            )}
                            <div className="min-w-0">
                              <div className="flex flex-wrap items-center gap-2">
                                <span className="text-sm font-medium">{it.name}</span>
                                {it.bind ? (
                                  <K.Badge variant="success">{ox('boundStatus')}</K.Badge>
                                ) : (
                                  <span className="text-xs text-muted-foreground">
                                    {ox('unboundStatus')}
                                  </span>
                                )}
                              </div>
                              {it.bind && (
                                <p className="truncate font-mono text-xs text-muted-foreground tabular-nums">
                                  UID: {it.bind.provider_uid}
                                </p>
                              )}
                            </div>
                          </div>
                          {it.bind ? (
                            <K.Button
                              variant="outline"
                              size="sm"
                              icon={I.Unlink}
                              disabled={m.isPending}
                              className="min-h-10 sm:min-h-8"
                              onClick={() =>
                                m.del(
                                  `/api/v1/oauth/${it.id}/unbind`,
                                  ox('unbindConfirm', { name: it.name }),
                                  undefined,
                                  ox('unbindSuccess'),
                                )
                              }
                            >
                              {ox('unbindAction')}
                            </K.Button>
                          ) : (
                            <a
                              href={`/api/v1/oauth/${it.id}/redirect?mode=bind`}
                              className={K.btnClass(
                                'secondary',
                                'sm',
                                'hit-target text-box-trim min-h-10 sm:min-h-8',
                              )}
                            >
                              <I.Link2 className="h-4 w-4 shrink-0" />
                              {ox('bindAction')}
                            </a>
                          )}
                        </div>
                      ))}
                    </div>
                  </K.AsyncBlock>
                </K.Box>
              </>
            ),
          },
        ]}
      />
    </div>
  );
}
