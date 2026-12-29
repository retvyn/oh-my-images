import { useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, useParams } from 'react-router';
import { PageHeader } from '@/components/shell/chrome';
import {
  configsQueryOptions,
  useApiMutation,
  useCurrentUser,
  useSelectList,
} from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { ProfilePage, TokensPage } from '@/features/portal/AccountPages';
import { api } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import { safeStorage } from '@/lib/storage';
import type * as T from '@/lib/types';
import { cn } from '@/lib/utils';

type TabId =
  | 'profile'
  | 'security'
  | 'preferences'
  | 'tokens'
  | 'clients'
  | 'webhooks'
  | 'exports'
  | 'rewards';
type IconCmp = React.ComponentType<{ className?: string }>;

const PERSONAL_TABS: Array<{ id: TabId; labelKey: string; Icon: IconCmp }> = [
  { id: 'profile', labelKey: 'common.profile', Icon: I.User },
  { id: 'security', labelKey: 'userSettings.tabSecurity', Icon: I.ShieldCheck },
  { id: 'preferences', labelKey: 'userSettings.tabPreferences', Icon: I.Sliders },
  { id: 'tokens', labelKey: 'portal.nav.tokens', Icon: I.KeyRound },
  { id: 'clients', labelKey: 'userSettings.tabClients', Icon: I.Terminal },
  { id: 'webhooks', labelKey: 'userSettings.tabWebhooks', Icon: I.PlugZap },
  { id: 'exports', labelKey: 'userSettings.tabExports', Icon: I.Archive },
  { id: 'rewards', labelKey: 'userSettings.tabRewards', Icon: I.Tag },
];

function b64url(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function fromB64url(str: string): Uint8Array<ArrayBuffer> {
  const pad = str.replace(/-/g, '+').replace(/_/g, '/');
  const bin = atob(pad);
  const out = new Uint8Array(new ArrayBuffer(bin.length));
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function SecurityTab() {
  const { t, i18n } = useTranslation();
  const qc = useQueryClient();
  const user = useCurrentUser();
  const mut = useApiMutation(['user', 'totp'], ['user', 'passkeys'], ['user', 'deletion']);
  const [setup, setSetup] = React.useState<T.TotpSetup | null>(null);
  const [totpCode, setTotpCode] = React.useState('');
  const [disableCode, setDisableCode] = React.useState('');
  const [recoveryCodes, setRecoveryCodes] = React.useState<string[] | null>(null);
  const [pkName, setPkName] = React.useState('');
  const [delReason, setDelReason] = React.useState('');

  const totpQ = useQuery({
    queryKey: ['user', 'totp'],
    queryFn: ({ signal }) =>
      api.get<T.TotpStatus>('/api/v1/user/security/totp', undefined, { signal }),
  });
  const passkeysQ = useQuery({
    queryKey: ['user', 'passkeys'],
    queryFn: ({ signal }) =>
      api.get<T.PasskeyItem[]>('/api/v1/user/security/passkeys', undefined, { signal }),
  });
  const logsQ = useQuery({
    queryKey: ['user', 'login-logs'],
    queryFn: ({ signal }) =>
      api.get<T.LoginLogItem[]>('/api/v1/user/security/login-logs', undefined, { signal }),
  });
  const delQ = useQuery({
    queryKey: ['user', 'deletion'],
    queryFn: ({ signal }) =>
      api.get<T.DeletionStatus>('/api/v1/user/security/deletion', undefined, { signal }),
  });

  const registerPasskey = async () => {
    if (!window.PublicKeyCredential || !navigator.credentials) {
      K.toast({ variant: 'destructive', title: t('userSettings.passkeyUnsupported') });
      return;
    }
    try {
      const ch = await api.post<T.PasskeyChallenge>(
        '/api/v1/user/security/passkeys/register/start',
      );
      const cred = (await navigator.credentials.create({
        publicKey: {
          challenge: fromB64url(ch.challenge),
          rp: { id: ch.rp_id, name: ch.rp_name },
          user: {
            id: new TextEncoder().encode(user?.id || 'omi-user'),
            name: user?.username || 'user',
            displayName: user?.nickname || user?.username || 'User',
          },
          pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
          timeout: ch.timeout_ms,
        },
      })) as PublicKeyCredential | null;
      if (!cred) return;
      const resp = cred.response as AuthenticatorAttestationResponse;
      const spki = typeof resp.getPublicKey === 'function' ? resp.getPublicKey() : null;
      if (!spki) {
        K.toast({ variant: 'destructive', title: t('userSettings.passkeyUnsupported') });
        return;
      }
      await api.post('/api/v1/user/security/passkeys/register/finish', {
        challenge_id: ch.challenge_id,
        name: pkName.trim() || 'My Passkey',
        credential_id: cred.id,
        public_key: b64url(spki),
        transports: typeof resp.getTransports === 'function' ? resp.getTransports() : [],
      });
      setPkName('');
      K.toast({ variant: 'success', title: t('common.savedSuccess') });
      void qc.invalidateQueries({ queryKey: ['user', 'passkeys'] });
    } catch (err) {
      K.showErrorToast(t('common.error'), err);
    }
  };

  return (
    <div className="space-y-6">
      {/* TOTP 2FA */}
      <K.Card className="space-y-4 p-6">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-foreground">{t('userSettings.totpTitle')}</h3>
          <K.Badge variant={totpQ.data?.enabled ? 'success' : 'secondary'}>
            {totpQ.data?.enabled ? t('common.enabled') : t('common.disabled')}
          </K.Badge>
        </div>

        {!totpQ.data?.enabled ? (
          setup ? (
            <div className="space-y-4 border-t border-border pt-4">
              <div className="flex flex-col items-center gap-4 sm:flex-row">
                <img
                  src={`/api/v1/visuals/qr.png?text=${encodeURIComponent(setup.otpauth_uri)}&size=180`}
                  alt="TOTP QR"
                  className="h-36 w-36 rounded-inset-2 border border-border bg-card p-1"
                />
                <div className="min-w-0 flex-1 space-y-2">
                  <K.CopyInput value={setup.secret} />
                  <div className="gap-bridge-row flex gap-2">
                    <K.TextField
                      placeholder={t('userSettings.totpCodePlaceholder')}
                      value={totpCode}
                      onValue={setTotpCode}
                    />
                    <K.Button
                      size="sm"
                      loading={mut.isPending}
                      onClick={() =>
                        mut.fire(
                          () =>
                            api.post<{ recovery_codes: string[] }>(
                              '/api/v1/user/security/totp/verify',
                              { code: totpCode },
                            ),
                          t('common.savedSuccess'),
                          (res) => {
                            setSetup(null);
                            setTotpCode('');
                            setRecoveryCodes(res.recovery_codes);
                          },
                        )
                      }
                    >
                      {t('userSettings.verifyEnable')}
                    </K.Button>
                  </div>
                </div>
              </div>
            </div>
          ) : (
            <K.Button
              size="sm"
              icon={I.ShieldCheck}
              loading={mut.isPending}
              onClick={() =>
                mut.fire(
                  () => api.post<T.TotpSetup>('/api/v1/user/security/totp/start'),
                  false,
                  (d) => setSetup(d),
                )
              }
            >
              {t('userSettings.setupTotp')}
            </K.Button>
          )
        ) : (
          <div className="gap-bridge-row flex flex-wrap items-center gap-2">
            <span className="text-xs text-muted-foreground tabular-nums">
              {t('userSettings.recoveryRemaining', { count: totpQ.data.recovery_codes_remaining })}
            </span>
            <K.TextField
              placeholder={t('userSettings.enterCodeToDisable')}
              value={disableCode}
              onValue={setDisableCode}
            />
            <K.Button
              size="sm"
              variant="destructive"
              loading={mut.isPending}
              onClick={() =>
                mut.fire(
                  () => api.post('/api/v1/user/security/totp/disable', { code: disableCode }),
                  t('common.savedSuccess'),
                  () => setDisableCode(''),
                )
              }
            >
              {t('userSettings.disableTotp')}
            </K.Button>
          </div>
        )}
      </K.Card>

      {/* Passkeys */}
      <K.Card className="space-y-4 p-6">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-foreground">
            {t('userSettings.passkeysTitle')}
          </h3>
          <div className="gap-bridge-row flex items-center gap-2">
            <K.TextField
              placeholder={t('userSettings.passkeyName')}
              value={pkName}
              onValue={setPkName}
            />
            <K.Button size="sm" icon={I.KeyRound} onClick={() => void registerPasskey()}>
              {t('userSettings.addPasskey')}
            </K.Button>
          </div>
        </div>
        {(passkeysQ.data ?? []).length === 0 ? (
          <p className="text-xs text-muted-foreground">{t('common.noData')}</p>
        ) : (
          <div className="divide-y divide-border border-t border-border">
            {(passkeysQ.data ?? []).map((pk) => (
              <div
                key={pk.id}
                className="stagger-item flex items-center justify-between py-3 text-xs last:pb-0"
              >
                <div>
                  <p className="font-medium text-foreground">{pk.name}</p>
                  <p className="text-muted-foreground tabular-nums">
                    {formatDateTime(pk.created_at, i18n.language)}
                  </p>
                </div>
                <K.Button
                  size="sm"
                  variant="ghost"
                  icon={I.Trash2}
                  onClick={() =>
                    mut.fire(
                      () => api.delete(`/api/v1/user/security/passkeys/${pk.id}`),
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

      {/* Recent Login Logs */}
      <K.Card className="space-y-3 p-6">
        <h3 className="text-sm font-semibold text-foreground">
          {t('userSettings.loginLogsTitle')}
        </h3>
        {(logsQ.data ?? []).length === 0 ? (
          <p className="text-xs text-muted-foreground">{t('common.noData')}</p>
        ) : (
          <div className="divide-y divide-border border-t border-border text-xs">
            {(logsQ.data ?? []).slice(0, 15).map((log) => (
              <div
                key={log.id}
                className="stagger-item flex flex-wrap items-center justify-between gap-2 py-2 last:pb-0"
              >
                <div className="flex items-center gap-2">
                  <K.Badge variant={log.succeeded ? 'success' : 'destructive'}>
                    {log.method}
                  </K.Badge>
                  <span className="font-mono text-foreground tabular-nums">{log.ip || '-'}</span>
                  <span className="max-w-xs truncate text-muted-foreground">{log.user_agent}</span>
                </div>
                <span className="text-muted-foreground tabular-nums">
                  {formatDateTime(log.created_at, i18n.language)}
                </span>
              </div>
            ))}
          </div>
        )}
      </K.Card>

      {/* 7-Day Cooling-Off Account Deletion */}
      <K.Card className="space-y-3 border-destructive/30 p-6">
        <h3 className="text-sm font-semibold text-destructive">
          {t('userSettings.deletionTitle')}
        </h3>
        {delQ.data?.pending ? (
          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-destructive/20 pt-3 text-xs tabular-nums">
            <span>
              {t('userSettings.deletionScheduled', {
                date: delQ.data.execute_after
                  ? formatDateTime(delQ.data.execute_after, i18n.language)
                  : '',
              })}
            </span>
            <K.Button
              size="sm"
              variant="outline"
              onClick={() =>
                mut.fire(
                  () => api.delete('/api/v1/user/security/deletion'),
                  t('userSettings.deletionCancelled'),
                )
              }
            >
              {t('userSettings.cancelDeletion')}
            </K.Button>
          </div>
        ) : (
          <div className="gap-bridge-row flex flex-wrap items-center gap-2">
            <K.TextField
              placeholder={t('userSettings.deletionReason')}
              value={delReason}
              onValue={setDelReason}
            />
            <K.Button
              size="sm"
              variant="destructive"
              onClick={() => {
                if (!window.confirm(t('userSettings.deletionConfirm'))) return;
                mut.fire(
                  () => api.post('/api/v1/user/security/deletion', { reason: delReason }),
                  t('userSettings.deletionRequested'),
                );
              }}
            >
              {t('userSettings.requestDeletion')}
            </K.Button>
          </div>
        )}
      </K.Card>

      {/* Recovery Codes Modal */}
      <K.Modal
        open={Boolean(recoveryCodes)}
        onOpenChange={(o) => !o && setRecoveryCodes(null)}
        title={t('userSettings.recoveryCodesTitle')}
        className="w-[calc(100%-2rem)] max-w-md"
        closeBtn
      >
        <div className="space-y-3">
          <p className="text-xs text-muted-foreground">{t('userSettings.recoveryCodesHint')}</p>
          <div className="grid grid-cols-2 gap-2 rounded-inset-1 border border-border bg-subtle p-3 font-mono text-xs tabular-nums">
            {(recoveryCodes ?? []).map((c) => (
              <span key={c}>{c}</span>
            ))}
          </div>
          <K.CopyButton
            value={(recoveryCodes ?? []).join('\n')}
            size="sm"
            variant="outline"
            className="w-full"
          >
            {t('common.copy')}
          </K.CopyButton>
        </div>
      </K.Modal>
    </div>
  );
}

function PreferencesTab() {
  const { t } = useTranslation();
  const user = useCurrentUser();
  const storagesQ = useSelectList<T.StoragePublic>(['storages', 'public'], '/api/v1/storages');
  const prefQ = useQuery({
    queryKey: ['user', 'preferences'],
    queryFn: ({ signal }) =>
      api.get<T.UserPreferences>('/api/v1/user/preferences', undefined, { signal }),
  });
  const mut = useApiMutation(['user', 'preferences']);
  const [draft, setDraft] = React.useState<T.UserPreferences | null>(null);

  React.useEffect(() => {
    if (prefQ.data) {
      setDraft(prefQ.data);
      if (user?.id) safeStorage.set(`omi_user_prefs:${user.id}`, JSON.stringify(prefQ.data));
    }
  }, [prefQ.data, user?.id]);

  if (!draft) return <K.Skeleton className="h-64 w-full rounded-card" />;

  return (
    <K.Card className="space-y-5 p-5">
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <K.Field label={t('userSettings.defaultStorage')}>
          <K.SelectField
            value={draft.default_storage_id || '__none__'}
            onChange={(v) =>
              setDraft({ ...draft, default_storage_id: v === '__none__' ? null : v })
            }
            options={[
              ['__none__', t('common.default')],
              ...(storagesQ.data ?? []).map((s): [string, string] => [s.id, s.name]),
            ]}
          />
        </K.Field>
        <K.Field label={t('userSettings.duplicateStrategy')}>
          <K.SelectField
            value={draft.duplicate_strategy || 'ask'}
            onChange={(v) =>
              setDraft({
                ...draft,
                duplicate_strategy: v as T.UserPreferences['duplicate_strategy'],
              })
            }
            options={[
              ['ask', t('userSettings.dupAsk')],
              ['reuse', t('userSettings.dupReuse')],
              ['allow', t('userSettings.dupAllow')],
            ]}
          />
        </K.Field>
        <K.Field label={t('userSettings.defaultVisibility')}>
          <K.SelectField
            value={draft.default_visibility || 'public'}
            onChange={(v) =>
              setDraft({
                ...draft,
                default_visibility: v === 'private' ? 'private' : 'public',
              })
            }
            options={[
              ['public', t('common.public')],
              ['private', t('common.private')],
            ]}
          />
        </K.Field>
        <K.Field label={t('userSettings.autoCopyFormat')}>
          <K.SelectField
            value={draft.auto_copy_format || 'url'}
            onChange={(v) => setDraft({ ...draft, auto_copy_format: v })}
            options={[
              ['url', 'Direct URL'],
              ['markdown', 'Markdown'],
              ['html', 'HTML'],
              ['bbcode', 'BBCode'],
            ]}
          />
        </K.Field>
      </div>

      <div className="divide-y divide-border border-t border-border sm:grid sm:grid-cols-3 sm:divide-x sm:divide-y-0">
        <div className="flex items-center justify-between gap-3 py-3 text-xs sm:pr-4">
          <label htmlFor="pref-auto-ai">{t('userSettings.autoAiTags')}</label>
          <K.Switch
            id="pref-auto-ai"
            checked={Boolean(draft.auto_ai_on_upload)}
            onCheckedChange={(v) => setDraft({ ...draft, auto_ai_on_upload: v })}
          />
        </div>
        <div className="flex items-center justify-between gap-3 py-3 text-xs sm:px-4">
          <label htmlFor="pref-ch-inapp">{t('userSettings.inAppNotifications')}</label>
          <K.Switch
            id="pref-ch-inapp"
            checked={draft.notification_channels?.in_app !== false}
            onCheckedChange={(v) =>
              setDraft({
                ...draft,
                notification_channels: { ...(draft.notification_channels ?? {}), in_app: v },
              })
            }
          />
        </div>
        <div className="flex items-center justify-between gap-3 py-3 text-xs sm:pl-4">
          <label htmlFor="pref-ch-email">{t('userSettings.emailNotifications')}</label>
          <K.Switch
            id="pref-ch-email"
            checked={draft.notification_channels?.email !== false}
            onCheckedChange={(v) =>
              setDraft({
                ...draft,
                notification_channels: { ...(draft.notification_channels ?? {}), email: v },
              })
            }
          />
        </div>
      </div>

      {/* Custom Copy Templates (max 10) */}
      <div className="space-y-3 border-t border-border pt-4">
        <div className="flex items-center justify-between">
          <h4 className="text-sm font-semibold text-foreground">
            {t('userSettings.copyTemplates')}
          </h4>
          {draft.copy_templates.length < 10 && (
            <K.Button
              size="sm"
              variant="outline"
              icon={I.Plus}
              onClick={() =>
                setDraft({
                  ...draft,
                  copy_templates: [
                    ...draft.copy_templates,
                    {
                      id: `tpl-${Date.now()}`,
                      name: 'Markdown Image',
                      template: '![{name}]({url})',
                    },
                  ],
                })
              }
            >
              {t('common.add')}
            </K.Button>
          )}
        </div>
        <div className="divide-y divide-border">
          {draft.copy_templates.map((tpl, idx) => (
            <div
              key={tpl.id}
              className="grid grid-cols-1 gap-2 py-3 first:pt-1 last:pb-0 sm:grid-cols-12"
            >
              <div className="sm:col-span-4">
                <K.TextField
                  placeholder={t('userSettings.templateNamePlaceholder')}
                  value={tpl.name}
                  onValue={(v) =>
                    setDraft({
                      ...draft,
                      copy_templates: draft.copy_templates.map((x, i) =>
                        i === idx ? { ...x, name: v } : x,
                      ),
                    })
                  }
                />
              </div>
              <div className="sm:col-span-7">
                <K.TextField
                  placeholder="![{name}]({url})"
                  value={tpl.template}
                  onValue={(v) =>
                    setDraft({
                      ...draft,
                      copy_templates: draft.copy_templates.map((x, i) =>
                        i === idx ? { ...x, template: v } : x,
                      ),
                    })
                  }
                />
              </div>
              <div className="flex items-center justify-end sm:col-span-1">
                <K.Button
                  size="icon-sm"
                  variant="ghost"
                  icon={I.Trash2}
                  label={t('common.delete')}
                  onClick={() =>
                    setDraft({
                      ...draft,
                      copy_templates: draft.copy_templates.filter((_, i) => i !== idx),
                    })
                  }
                />
              </div>
            </div>
          ))}
        </div>
      </div>

      <div className="flex justify-end border-t border-border pt-4">
        <K.Button
          icon={I.Save}
          loading={mut.isPending}
          onClick={() =>
            mut.fire(
              () => api.put<T.UserPreferences>('/api/v1/user/preferences', draft),
              t('common.savedSuccess'),
              (saved) => {
                if (user?.id) {
                  safeStorage.set(`omi_user_prefs:${user.id}`, JSON.stringify(saved ?? draft));
                }
              },
            )
          }
        >
          {t('common.save')}
        </K.Button>
      </div>
    </K.Card>
  );
}

function ClientsMcpTab() {
  const { t } = useTranslation();
  const mut = useApiMutation(['user', 'tokens']);
  const [exported, setExported] = React.useState<T.ClientConfigExport | null>(null);
  const [mcpClient, setMcpClient] = React.useState<'claude' | 'cursor' | 'vscode' | 'codex'>(
    'claude',
  );

  const origin = typeof window !== 'undefined' ? window.location.origin : 'https://your-domain.com';
  const mcpSnippets: Record<typeof mcpClient, string> = {
    claude: JSON.stringify(
      {
        mcpServers: {
          'oh-my-images': {
            type: 'http',
            url: `${origin}/mcp`,
            headers: { Authorization: 'Bearer YOUR_SCOPED_PAT' },
          },
        },
      },
      null,
      2,
    ),
    cursor: JSON.stringify(
      {
        mcpServers: {
          'oh-my-images': {
            url: `${origin}/mcp`,
            headers: { Authorization: 'Bearer YOUR_SCOPED_PAT' },
          },
        },
      },
      null,
      2,
    ),
    vscode: JSON.stringify(
      {
        servers: {
          'oh-my-images': {
            type: 'http',
            url: `${origin}/mcp`,
            headers: { Authorization: 'Bearer YOUR_SCOPED_PAT' },
          },
        },
      },
      null,
      2,
    ),
    codex: `[mcp_servers.oh-my-images]\nurl = "${origin}/mcp"\nbearer_token_env_var = "OMI_API_TOKEN"`,
  };

  const downloadExport = (exp: T.ClientConfigExport) => {
    const blob = new Blob([exp.content], { type: exp.content_type });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = exp.filename;
    a.click();
    URL.revokeObjectURL(a.href);
  };

  return (
    <div className="space-y-6">
      <K.Card className="space-y-4 p-6">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-foreground">
            {t('userSettings.oneClickClients')}
          </h3>
          <div className="gap-bridge-row flex gap-2">
            <Link to="/settings/tokens" className={K.btnClass('outline', 'sm')}>
              <I.KeyRound className="h-4 w-4" />
              <span>{t('portal.nav.tokens')}</span>
            </Link>
            <a
              href="/openapi.json"
              target="_blank"
              rel="noopener noreferrer"
              className={K.btnClass('outline', 'sm')}
            >
              <I.Braces className="h-4 w-4" />
              <span>OpenAPI 3.1</span>
            </a>
          </div>
        </div>
        <div className="gap-bridge-grid grid grid-cols-2 gap-3 sm:grid-cols-4">
          {(['sharex', 'picgo', 'upic', 'flameshot'] as const).map((cli) => (
            <K.Button
              key={cli}
              variant="outline"
              icon={I.Download}
              loading={mut.isPending}
              onClick={() =>
                mut.fire(
                  () => api.post<T.ClientConfigExport>(`/api/v1/user/client-configs/${cli}`),
                  t('userSettings.clientGenerated', { client: cli.toUpperCase() }),
                  (res) => setExported(res),
                )
              }
            >
              {cli.toUpperCase()}
            </K.Button>
          ))}
        </div>
        {exported && (
          <div className="space-y-3 border-t border-border pt-4">
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="font-mono font-medium text-foreground">{exported.filename}</span>
              <div className="gap-bridge-row flex gap-2">
                <K.CopyButton value={exported.content} size="sm" variant="outline">
                  {t('common.copy')}
                </K.CopyButton>
                <K.Button size="sm" icon={I.Download} onClick={() => downloadExport(exported)}>
                  {t('common.download')}
                </K.Button>
              </div>
            </div>
            <pre className="max-h-60 overflow-auto rounded-inset-1 border border-border bg-subtle p-3 font-mono text-xs text-foreground">
              {exported.content}
            </pre>
          </div>
        )}
      </K.Card>

      {/* MCP 5-Tool Endpoint Configs */}
      <K.Card className="space-y-4 p-6">
        <h3 className="text-sm font-semibold text-foreground">{t('userSettings.mcpTitle')}</h3>
        <div className="gap-bridge-row flex flex-wrap gap-2">
          {(['claude', 'cursor', 'vscode', 'codex'] as const).map((k) => (
            <K.Button
              key={k}
              size="sm"
              variant={mcpClient === k ? 'default' : 'outline'}
              onClick={() => setMcpClient(k)}
            >
              {k.toUpperCase()}
            </K.Button>
          ))}
        </div>
        <div className="relative">
          <pre className="overflow-auto rounded-inset-1 border border-border bg-subtle p-4 font-mono text-xs text-foreground">
            {mcpSnippets[mcpClient]}
          </pre>
          <K.CopyButton
            value={mcpSnippets[mcpClient]}
            size="sm"
            variant="outline"
            className="absolute top-3 right-3"
          >
            {t('common.copy')}
          </K.CopyButton>
        </div>
      </K.Card>
    </div>
  );
}

function WebhooksTab() {
  const { t, i18n } = useTranslation();
  const qc = useQueryClient();
  const mut = useApiMutation(['user', 'webhooks']);
  const listQ = useQuery({
    queryKey: ['user', 'webhooks'],
    queryFn: ({ signal }) =>
      api.get<T.UserWebhookItem[]>('/api/v1/user/webhooks', undefined, { signal }),
  });
  const [name, setName] = React.useState('');
  const [url, setUrl] = React.useState('');
  const [secretModal, setSecretModal] = React.useState<string | null>(null);
  const [deliveryWhId, setDeliveryWhId] = React.useState<string | null>(null);

  const delivQ = useQuery({
    queryKey: ['user', 'webhook-deliveries', deliveryWhId],
    enabled: Boolean(deliveryWhId),
    queryFn: ({ signal }) =>
      api.get<T.WebhookDeliveryItem[]>(
        `/api/v1/user/webhooks/${deliveryWhId}/deliveries`,
        undefined,
        { signal },
      ),
  });

  return (
    <div className="space-y-6">
      <K.Card className="space-y-4 p-5">
        <h3 className="text-sm font-semibold text-foreground">{t('userSettings.webhooksTitle')}</h3>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-12">
          <div className="sm:col-span-4">
            <K.TextField
              placeholder={t('userSettings.webhookNamePlaceholder')}
              value={name}
              onValue={setName}
            />
          </div>
          <div className="sm:col-span-6">
            <K.TextField placeholder="https://example.com/hook" value={url} onValue={setUrl} />
          </div>
          <div className="sm:col-span-2">
            <K.Button
              className="w-full"
              icon={I.Plus}
              loading={mut.isPending}
              disabled={!name.trim() || !url.trim()}
              onClick={() =>
                mut.fire(
                  () =>
                    api.post<T.UserWebhookItem>('/api/v1/user/webhooks', {
                      name: name.trim(),
                      url: url.trim(),
                      events: ['photo.uploaded', 'photo.deleted', 'album.updated'],
                    }),
                  t('common.savedSuccess'),
                  (created) => {
                    setName('');
                    setUrl('');
                    if (created.secret) setSecretModal(created.secret);
                  },
                )
              }
            >
              {t('common.create')}
            </K.Button>
          </div>
        </div>

        {(listQ.data ?? []).length === 0 ? (
          <p className="border-t border-border pt-4 text-xs text-muted-foreground">
            {t('common.noData')}
          </p>
        ) : (
          <div className="divide-y divide-border border-t border-border">
            {(listQ.data ?? []).map((w) => (
              <div
                key={w.id}
                className="flex flex-wrap items-center justify-between gap-3 py-4 text-xs last:pb-0"
              >
                <div className="min-w-0 space-y-1">
                  <div className="flex items-center gap-2">
                    <span className="font-semibold text-foreground">{w.name}</span>
                    <K.Badge variant={w.is_enabled ? 'success' : 'secondary'}>
                      {w.is_enabled ? t('common.enabled') : t('common.disabled')}
                    </K.Badge>
                  </div>
                  <p className="truncate font-mono text-muted-foreground">{w.url}</p>
                </div>
                <div className="gap-bridge-row flex flex-wrap items-center gap-2">
                  <K.Switch
                    checked={w.is_enabled}
                    aria-label={w.is_enabled ? t('common.disable') : t('common.enable')}
                    onCheckedChange={(checked) =>
                      mut.fire(
                        () =>
                          api.put(`/api/v1/user/webhooks/${w.id}`, {
                            is_enabled: checked,
                          }),
                        t('common.savedSuccess'),
                      )
                    }
                  />
                  <K.Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      mut.fire(
                        () => api.post<T.WebhookDeliveryItem>(`/api/v1/user/webhooks/${w.id}/test`),
                        false,
                        (res) => {
                          void qc.invalidateQueries({
                            queryKey: ['user', 'webhook-deliveries', w.id],
                          });
                          K.toast({
                            variant: res.succeeded ? 'success' : 'destructive',
                            title: res.succeeded
                              ? t('userSettings.webhookTested')
                              : t('userSettings.webhookTestFailed'),
                            description: res.succeeded
                              ? res.response_status != null
                                ? `HTTP ${res.response_status}`
                                : undefined
                              : res.response_body ||
                                (res.response_status != null
                                  ? `HTTP ${res.response_status}`
                                  : undefined),
                          });
                        },
                      )
                    }
                  >
                    {t('common.test')}
                  </K.Button>
                  <K.Button size="sm" variant="outline" onClick={() => setDeliveryWhId(w.id)}>
                    {t('userSettings.deliveries')}
                  </K.Button>
                  <K.Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      mut.fire(
                        () => api.post<{ secret: string }>(`/api/v1/user/webhooks/${w.id}/rotate`),
                        t('common.savedSuccess'),
                        (r) => setSecretModal(r.secret),
                      )
                    }
                  >
                    {t('userSettings.rotateSecret')}
                  </K.Button>
                  <K.Button
                    size="sm"
                    variant="ghost"
                    icon={I.Trash2}
                    onClick={() =>
                      mut.fire(
                        () => api.delete(`/api/v1/user/webhooks/${w.id}`),
                        t('common.deletedSuccess'),
                      )
                    }
                  >
                    {t('common.delete')}
                  </K.Button>
                </div>
              </div>
            ))}
          </div>
        )}
      </K.Card>

      <K.Modal
        open={Boolean(secretModal)}
        onOpenChange={(o) => !o && setSecretModal(null)}
        title={t('userSettings.webhookSecretTitle')}
        className="w-[calc(100%-2rem)] max-w-md"
        closeBtn
      >
        <K.CopyInput value={secretModal ?? ''} />
      </K.Modal>

      <K.Modal
        open={Boolean(deliveryWhId)}
        onOpenChange={(o) => !o && setDeliveryWhId(null)}
        title={t('userSettings.deliveries')}
        className="w-[calc(100%-2rem)] max-w-lg"
        closeBtn
      >
        <div className="max-h-80 divide-y divide-border overflow-y-auto text-xs">
          {(delivQ.data ?? []).length === 0 ? (
            <p className="py-6 text-center text-muted-foreground">{t('common.noData')}</p>
          ) : (
            (delivQ.data ?? []).map((d) => (
              <div
                key={d.id}
                className="stagger-item flex items-center justify-between py-3 first:pt-0 last:pb-0"
              >
                <div className="min-w-0 pr-3">
                  <span className="font-mono font-medium">{d.event}</span>
                  <p className="text-muted-foreground tabular-nums">
                    {formatDateTime(d.created_at, i18n.language)}
                  </p>
                  {!d.succeeded && d.response_body && (
                    <p className="mt-1 truncate text-destructive">{d.response_body}</p>
                  )}
                </div>
                <K.Badge variant={d.succeeded ? 'success' : 'destructive'}>
                  {d.response_status != null ? `HTTP ${d.response_status}` : 'ERR'}
                </K.Badge>
              </div>
            ))
          )}
        </div>
      </K.Modal>
    </div>
  );
}

function ExportsTab() {
  const { t, i18n } = useTranslation();
  const qc = useQueryClient();
  const mut = useApiMutation(['user', 'exports']);
  const q = useQuery({
    queryKey: ['user', 'exports'],
    queryFn: ({ signal }) =>
      api.get<T.UserExportJob[]>('/api/v1/user/exports', undefined, { signal }),
  });

  return (
    <K.Card className="space-y-4 p-6">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-semibold text-foreground">{t('userSettings.exportsTitle')}</h3>
        <K.Button
          size="sm"
          icon={I.Archive}
          loading={mut.isPending}
          onClick={() =>
            mut.fire(() => api.post('/api/v1/user/exports'), t('userSettings.exportStarted'))
          }
        >
          {t('userSettings.startExport')}
        </K.Button>
      </div>
      {(q.data ?? []).length === 0 ? (
        <p className="border-t border-border pt-4 text-xs text-muted-foreground">
          {t('common.noData')}
        </p>
      ) : (
        <div className="divide-y divide-border border-t border-border">
          {(q.data ?? []).map((job) => (
            <div key={job.id} className="stagger-item space-y-2 py-4 text-xs last:pb-0">
              <div className="flex items-center justify-between">
                <span className="font-medium tabular-nums">
                  {t('userSettings.exportSummary', {
                    photos: job.total_photos,
                    volumes: job.total_volumes,
                  })}
                </span>
                <K.Badge variant={job.status === 'completed' ? 'success' : 'secondary'}>
                  {job.status}
                </K.Badge>
              </div>
              <p className="text-muted-foreground tabular-nums">
                {formatDateTime(job.created_at, i18n.language)}
              </p>
              <div className="gap-bridge-row flex flex-wrap gap-2 pt-1">
                {(job.volumes ?? []).map((v) =>
                  v.status === 'ready' || v.status === 'downloaded' ? (
                    <a
                      key={v.id}
                      href={`/api/v1/user/exports/${job.id}/volumes/${v.volume_index}`}
                      target="_blank"
                      rel="noopener noreferrer"
                      onClick={() => {
                        window.setTimeout(() => {
                          void qc.invalidateQueries({ queryKey: ['user', 'exports'] });
                        }, 1200);
                      }}
                      className={K.btnClass('outline', 'sm', 'tabular-nums')}
                    >
                      <I.Download className="h-3 w-3" />
                      <span>
                        {t('userSettings.exportVol', { index: v.volume_index })} (
                        {formatBytes(v.size_bytes)})
                      </span>
                    </a>
                  ) : (
                    <K.Badge key={v.id} variant="secondary">
                      {t('userSettings.exportVol', { index: v.volume_index })}: {v.status}
                    </K.Badge>
                  ),
                )}
              </div>
            </div>
          ))}
        </div>
      )}
    </K.Card>
  );
}

function RewardsTab() {
  const { t } = useTranslation();
  const mut = useApiMutation(['user', 'referrals'], configsQueryOptions.queryKey, [
    'user',
    'profile',
  ]);
  const [code, setCode] = React.useState('');
  const refQ = useQuery({
    queryKey: ['user', 'referrals'],
    queryFn: ({ signal }) =>
      api.get<T.ReferralSummary>('/api/v1/user/referrals', undefined, { signal }),
  });
  const inviteLink =
    typeof window !== 'undefined' && refQ.data?.code
      ? `${window.location.origin}/register?ref=${refQ.data.code}`
      : '';

  return (
    <div className="space-y-6">
      <K.Card className="space-y-4 p-6">
        <h3 className="text-sm font-semibold text-foreground">{t('userSettings.redeemTitle')}</h3>
        <div className="gap-bridge-row flex flex-wrap gap-2">
          <div className="min-w-0 flex-1">
            <K.TextField placeholder="OMI-XXXX-XXXX" value={code} onValue={setCode} />
          </div>
          <K.Button
            loading={mut.isPending}
            disabled={!code.trim()}
            onClick={() =>
              mut.fire(
                () => api.post('/api/v1/user/redeem', { code: code.trim() }),
                t('userSettings.redeemSuccess'),
                () => setCode(''),
              )
            }
          >
            {t('userSettings.redeemBtn')}
          </K.Button>
        </div>
      </K.Card>

      <K.Card className="space-y-4 p-6">
        <h3 className="text-sm font-semibold text-foreground">{t('userSettings.referralTitle')}</h3>
        {inviteLink && <K.CopyInput value={inviteLink} />}
        {refQ.data && (
          <div className="grid grid-cols-2 gap-y-4 border-t border-border pt-4 sm:grid-cols-4 sm:divide-x sm:divide-border">
            <div className="stagger-item px-3 text-center">
              <p className="text-lg font-semibold tabular-nums">{refQ.data.total_invited}</p>
              <p className="text-xs text-muted-foreground">{t('userSettings.refInvited')}</p>
            </div>
            <div className="stagger-item px-3 text-center">
              <p className="text-lg font-semibold tabular-nums">{refQ.data.pending_rewards}</p>
              <p className="text-xs text-muted-foreground">{t('userSettings.refPending')}</p>
            </div>
            <div className="stagger-item px-3 text-center">
              <p className="text-lg font-semibold tabular-nums">{refQ.data.granted_rewards}</p>
              <p className="text-xs text-muted-foreground">{t('userSettings.refGranted')}</p>
            </div>
            <div className="stagger-item px-3 text-center">
              <p className="text-lg font-semibold tabular-nums">{refQ.data.revoked_rewards}</p>
              <p className="text-xs text-muted-foreground">{t('userSettings.refRevoked')}</p>
            </div>
          </div>
        )}
      </K.Card>
    </div>
  );
}

export function UserSettingsHubPage() {
  const { t } = useTranslation();
  const { tab = 'profile' } = useParams();
  const active: TabId = PERSONAL_TABS.some((x) => x.id === tab) ? (tab as TabId) : 'profile';

  return (
    <div className="space-y-6">
      <PageHeader title={t('userSettings.title')} />
      <div className="grid grid-cols-1 gap-6 lg:grid-cols-12">
        <nav
          aria-label={t('userSettings.title')}
          className="gap-bridge-col flex flex-col gap-1 lg:col-span-3"
        >
          {PERSONAL_TABS.map(({ id, labelKey, Icon }) => (
            <NavLink
              key={id}
              to={`/settings/${id}`}
              className={({ isActive }) =>
                cn(
                  'hit-target text-box-trim flex items-center gap-3 rounded-inset-1 px-3 py-2 text-sm font-medium transition-[background-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
                  isActive || active === id
                    ? 'bg-primary/14 text-primary'
                    : 'text-secondary-foreground hover:bg-muted/60 hover:text-foreground',
                )
              }
            >
              <Icon className="h-4 w-4 shrink-0 opacity-80" />
              <span>{t(labelKey)}</span>
            </NavLink>
          ))}
        </nav>
        <div className="min-w-0 lg:col-span-9">
          {active === 'profile' && <ProfilePage embedded />}
          {active === 'security' && <SecurityTab />}
          {active === 'preferences' && <PreferencesTab />}
          {active === 'tokens' && <TokensPage embedded />}
          {active === 'clients' && <ClientsMcpTab />}
          {active === 'webhooks' && <WebhooksTab />}
          {active === 'exports' && <ExportsTab />}
          {active === 'rewards' && <RewardsTab />}
        </div>
      </div>
    </div>
  );
}
