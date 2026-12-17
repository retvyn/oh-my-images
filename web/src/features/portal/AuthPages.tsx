import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useLocation, useNavigate, useSearchParams } from 'react-router';
import { CaptchaField, ChannelVerifyBlock } from '@/components/auth-blocks';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { CenterCard } from '@/components/shell/chrome';
import { useDraft, useSubmit } from '@/components/shell/hooks';
import { CONFIGS_QUERY_KEY, resetAuthQueryCache, useConfigs } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import * as A from '@/lib/api';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { isSafeUrl, safeRedirectPath } from '@/lib/utils';

const prefetchProps = (to: string) => ({
  onPointerEnter: () => prefetchRoute(to),
  onFocus: () => prefetchRoute(to),
});

const ErrBanner = ({ error }: { error: string | null }) =>
  error ? (
    <K.AlertBox variant="destructive" icon={I.AlertCircle}>
      {error}
    </K.AlertBox>
  ) : null;
type AuthUserResponse = { user: A.CurrentUser };

const readRedirectFrom = (state: unknown): string | undefined =>
  typeof state === 'object' && state !== null && 'from' in state && typeof state.from === 'string'
    ? state.from
    : undefined;

function useAuthFinish() {
  const qc = useQueryClient();
  return React.useCallback(
    async (res?: AuthUserResponse, fetchProfile = false) => {
      let u: A.CurrentUser | null = res?.user ?? null;
      await resetAuthQueryCache(qc);
      if (fetchProfile && !u) {
        const p = await A.api.get<T.UserProfile>('/api/v2/user/profile').catch(() => null);
        if (p?.id) u = p;
      }
      if (u) {
        qc.setQueryData<A.SiteConfigs>(CONFIGS_QUERY_KEY, (old) =>
          old ? { ...old, user: u } : old,
        );
      }
      await qc.invalidateQueries({ queryKey: CONFIGS_QUERY_KEY });
    },
    [qc],
  );
}

function OAuthList({ providers }: { providers: A.OAuthProviderPublic[] }) {
  const { t: ax } = useTranslation('translation', { keyPrefix: 'auth' });
  if (!providers.length) return null;
  return (
    <div className="space-y-3">
      <div className="relative flex items-center justify-center">
        <hr className="w-full border-border" />
        <span className="absolute bg-card px-2 text-xs text-muted-foreground">
          {ax('orContinueWith')}
        </span>
      </div>
      <div className="grid grid-cols-1 gap-2 gap-bridge-col">
        {providers.map((p) => (
          <a
            key={p.id}
            href={`/api/v2/oauth/${p.id}/redirect?mode=login`}
            className={K.btnClass('outline', 'default', 'hit-target text-box-trim')}
          >
            {p.icon_url && isSafeUrl(p.icon_url) && (
              <img
                src={p.icon_url}
                alt=""
                aria-hidden="true"
                width={16}
                height={16}
                loading="lazy"
                decoding="async"
                onError={(e) => {
                  e.currentTarget.style.display = 'none';
                }}
                className="h-4 w-4 shrink-0 object-contain"
              />
            )}
            <span className="truncate">{ax('signInWith', { name: p.name })}</span>
          </a>
        ))}
      </div>
    </div>
  );
}

const AuthShell = (p: { title: string; children: React.ReactNode }) => (
  <CenterCard
    minH="min-h-[calc(100vh-14rem)]"
    bodyCls="space-y-stack"
    title={<span className="type-vercel-heading-sm text-box-trim text-foreground">{p.title}</span>}
  >
    {p.children}
  </CenterCard>
);

export function LoginPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const { data: configs } = useConfigs();
  const finishAuth = useAuthFinish();
  const sub = useSubmit();
  const [account, setAccount] = React.useState('');
  const [password, setPassword] = React.useState('');
  const [capKey, setCapKey] = React.useState('');
  const [capCode, setCapCode] = React.useState('');
  const [capTick, setCapTick] = React.useState(0);
  const captchaOn = configs?.auth?.captcha_enabled ?? true;
  const allowReg = configs?.auth?.allow_register ?? true;
  const smsOn = Boolean(configs?.auth?.sms_enabled);
  const redirectTo = safeRedirectPath(readRedirectFrom(location.state));

  return (
    <AuthShell title={t('auth.loginTitle')}>
      <ErrBanner error={sub.error} />
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void sub.run(
            async () => {
              const res = await A.api.post<AuthUserResponse>('/api/v2/login', {
                account: account.trim(),
                password,
                captcha_key: captchaOn ? capKey : undefined,
                captcha_code: captchaOn ? capCode.trim() : undefined,
              });
              await finishAuth(res);
              K.toast({ variant: 'success', title: t('auth.loginSuccess') });
              void navigate(redirectTo, { replace: true });
            },
            () => captchaOn && setCapTick((n) => n + 1),
          );
        }}
        className="space-y-4"
      >
        <K.TextField
          id="login-account"
          label={t(smsOn ? 'auth.account' : 'auth.accountNoSms')}
          required
          autoComplete="username"
          disabled={sub.busy}
          value={account}
          onValue={setAccount}
          className="h-10"
        />
        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <K.Label htmlFor="login-password">{t('auth.password')}</K.Label>
            <Link
              to="/reset-password"
              {...prefetchProps('/reset-password')}
              className="text-box-trim text-xs text-secondary-foreground transition-colors duration-150 hover:text-foreground"
            >
              {t('auth.forgotPassword')}
            </Link>
          </div>
          <K.PasswordInput
            id="login-password"
            required
            autoComplete="current-password"
            disabled={sub.busy}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            className="h-10"
          />
        </div>
        {captchaOn && (
          <CaptchaField
            code={capCode}
            onCodeChange={setCapCode}
            onKeyChange={setCapKey}
            refreshSignal={capTick}
            disabled={sub.busy}
          />
        )}
        <K.Button
          type="submit"
          loading={sub.busy}
          className="hit-target text-box-trim h-10 w-full font-medium active:scale-[0.98]"
        >
          {t('common.login')}
        </K.Button>
      </form>
      <OAuthList providers={configs?.oauth_providers ?? []} />
      {allowReg && (
        <p className="text-center text-xs text-muted-foreground">
          {t('auth.noAccount')}{' '}
          <Link
            to="/register"
            {...prefetchProps('/register')}
            className="font-medium text-foreground underline underline-offset-4"
          >
            {t('auth.goRegister')}
          </Link>
        </p>
      )}
    </AuthShell>
  );
}

function ChannelAuthPage({ mode }: { mode: 'register' | 'reset' }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const finishAuth = useAuthFinish();
  const sub = useSubmit();
  const isReg = mode === 'register';
  const [smsOn, mailOn] = [
    Boolean(configs?.auth?.sms_enabled),
    Boolean(configs?.auth?.mail_enabled),
  ];
  const channels: Array<'mail' | 'sms'> = isReg
    ? smsOn
      ? ['mail', 'sms']
      : ['mail']
    : !smsOn
      ? ['mail']
      : mailOn
        ? ['mail', 'sms']
        : ['sms'];
  const [ch, setCh] = React.useState<'mail' | 'sms'>('mail');
  const effCh: 'mail' | 'sms' = channels.includes(ch) ? ch : (channels[0] ?? 'mail');
  const f = useDraft(() => ({ username: '', target: '', pwd: '', confirm: '', code: '' }));
  const [capTick, setCapTick] = React.useState(0);
  const capRef = React.useRef<{ key: string; code: string } | null>(null);
  const isMail = effCh === 'mail';
  const captchaOn = !isReg || configs?.auth?.captcha_enabled !== false;
  const reqVerify =
    !isReg ||
    (isMail
      ? Boolean(configs?.auth?.require_email_verify)
      : Boolean(configs?.auth?.require_sms_verify ?? configs?.auth?.require_phone_verify));
  const showVerifyRow = !isReg || reqVerify || (isMail ? mailOn : smsOn);

  if (isReg && !(configs?.auth?.allow_register ?? true))
    return (
      <AuthShell title={t('auth.registerTitle')}>
        <K.AlertBox variant="info" icon={I.Info}>
          {t('auth.registerClosed')}
        </K.AlertBox>
        <Link
          to="/login"
          {...prefetchProps('/login')}
          className={K.btnClass('default', 'default', 'h-10 w-full')}
        >
          {t('auth.goLogin')}
        </Link>
      </AuthShell>
    );

  const pwdOpts = { required: true, minLength: 8, autoComplete: 'new-password' };
  return (
    <AuthShell title={t(isReg ? 'auth.registerTitle' : 'auth.resetTitle')}>
      {channels.length > 1 && (
        <K.TabBar
          value={effCh}
          onChange={(v) => {
            setCh(v);
            f.set('target', '');
            sub.setError(null);
          }}
          listCls="grid w-full grid-cols-2"
          items={[
            { value: 'mail', label: t('auth.emailTab'), icon: I.Mail },
            { value: 'sms', label: t('auth.smsTab'), icon: I.Phone },
          ]}
        />
      )}
      <ErrBanner error={sub.error} />
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (f.v.pwd !== f.v.confirm) return sub.setError(t('auth.passwordMismatch'));
          void sub.run(
            async () => {
              if (isReg) {
                const res = await A.api.post<AuthUserResponse>('/api/v2/register', {
                  username: f.v.username.trim(),
                  email: isMail ? f.v.target.trim() : undefined,
                  phone: !isMail ? f.v.target.trim() : undefined,
                  password: f.v.pwd,
                  code: f.v.code.trim() || undefined,
                  captcha_key: capRef.current?.key || undefined,
                  captcha_code: capRef.current?.code.trim() || undefined,
                });
                await finishAuth(res);
                K.toast({ variant: 'success', title: t('auth.registerSuccess') });
                void navigate('/', { replace: true });
              } else {
                await A.api.post(`/api/v2/${effCh}/reset-password`, {
                  target: f.v.target.trim(),
                  code: f.v.code.trim(),
                  new_password: f.v.pwd,
                });
                K.toast({
                  variant: 'success',
                  title: t('auth.resetTitle'),
                  description: t('auth.resetSuccess'),
                });
                void navigate('/login', { replace: true });
              }
            },
            () => isReg && setCapTick((n) => n + 1),
          );
        }}
        className="space-y-4"
      >
        {isReg && (
          <K.TextField
            id="reg-username"
            label={t('auth.username')}
            required
            minLength={3}
            maxLength={64}
            disabled={sub.busy}
            value={f.v.username}
            onValue={(v) => f.set('username', v)}
          />
        )}
        <ChannelVerifyBlock
          channel={effCh}
          event={isReg ? 'register' : 'reset_password'}
          targetId={isReg ? (isMail ? 'reg-email' : 'reg-phone') : 'reset-target'}
          codeId={isReg ? 'reg-code' : 'reset-code'}
          target={f.v.target}
          onTarget={(v) => f.set('target', v)}
          code={f.v.code}
          onCode={(v) => f.set('code', v)}
          showCaptcha={captchaOn || reqVerify}
          showCode={showVerifyRow}
          codeLabel
          codeRequired={reqVerify}
          busy={sub.busy}
          capTick={capTick}
          onError={sub.setError}
          capRef={capRef}
        />
        <FormGrid
          disabled={sub.busy}
          {...f.bind}
          fields={[
            {
              name: 'pwd',
              label: t(isReg ? 'auth.password' : 'auth.newPassword'),
              type: 'password',
              id: isReg ? 'reg-password' : 'reset-new-pwd',
              ...pwdOpts,
            },
            {
              name: 'confirm',
              label: t('auth.confirmPassword'),
              type: 'password',
              id: isReg ? 'reg-confirm' : 'reset-confirm-pwd',
              ...pwdOpts,
            },
          ]}
        />
        <K.Button
          type="submit"
          loading={sub.busy}
          icon={isReg ? I.UserPlus : I.KeyRound}
          className="w-full"
        >
          {isReg ? t('common.register') : t('auth.resetTitle')}
        </K.Button>
      </form>
      {isReg && <OAuthList providers={configs?.oauth_providers ?? []} />}
      <p className="text-center text-xs text-muted-foreground">
        {isReg && `${t('auth.hasAccount')} `}
        <Link
          to="/login"
          {...prefetchProps('/login')}
          className="font-medium text-foreground underline underline-offset-4"
        >
          {t('auth.goLogin')}
        </Link>
      </p>
    </AuthShell>
  );
}
export const RegisterPage = () => <ChannelAuthPage mode="register" />;
export const ResetPasswordPage = () => <ChannelAuthPage mode="reset" />;

export function OAuthCallbackPage() {
  const { t } = useTranslation();
  const [params] = useSearchParams();
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const smsOn = Boolean(configs?.auth?.sms_enabled);
  const finishAuth = useAuthFinish();
  const sub = useSubmit();
  const [status, ticket, provider, message] = ['status', 'ticket', 'provider', 'message'].map(
    (k) => params.get(k) || '',
  );
  const [tab, setTab] = React.useState<'register' | 'bind'>('register');
  const f = useDraft(() => ({ username: '', email: '', account: '', password: '' }));
  const activeRef = React.useRef(false);
  const handledRef = React.useRef<string | null>(null);
  const boundCopy = t('oauth.boundSuccess');
  const loginCopy = t('auth.loginSuccess');
  const showOAuthToast = React.useEffectEvent((nextStatus: 'success' | 'bound') => {
    K.toast({
      variant: 'success',
      title: nextStatus === 'bound' ? boundCopy : loginCopy,
    });
  });

  React.useEffect(() => {
    activeRef.current = true;
    if ((status === 'success' || status === 'bound') && handledRef.current !== status) {
      const resolvedStatus = status;
      handledRef.current = resolvedStatus;
      void finishAuth(undefined, true).then(() => {
        if (!activeRef.current || handledRef.current !== resolvedStatus) return;
        showOAuthToast(resolvedStatus);
        void navigate(resolvedStatus === 'bound' ? '/profile' : '/user/photos', { replace: true });
      });
    }
    return () => {
      activeRef.current = false;
    };
  }, [status, finishAuth, navigate]);

  if (status === 'success' || status === 'bound')
    return (
      <CenterCard bodyCls="flex flex-col items-center gap-3 py-10 text-center">
        <K.MorphIcon
          swapped={status === 'bound'}
          a={<I.Loader2 className="h-8 w-8 animate-spin text-muted-foreground" />}
          b={<I.CheckCircle2 className="h-8 w-8 text-success" />}
        />
        <p className="text-sm font-medium">
          {t(status === 'bound' ? 'oauth.boundSuccess' : 'oauth.signingIn')}
        </p>
      </CenterCard>
    );
  if (status === 'pending_bind' && ticket) {
    const regF: FormFieldSpec[] = [
      {
        name: 'username',
        label: t('auth.username'),
        type: 'text',
        id: 'oauth-reg-user',
        required: true,
        minLength: 3,
        maxLength: 64,
      },
      {
        name: 'email',
        label: t('auth.email'),
        type: 'email',
        id: 'oauth-reg-email',
        placeholder: t('auth.emailPlaceholder'),
      },
      {
        name: 'password',
        label: t('auth.password'),
        type: 'password',
        id: 'oauth-reg-pwd',
        minLength: f.v.password ? 8 : undefined,
      },
    ];
    const bindF: FormFieldSpec[] = [
      {
        name: 'account',
        label: t(smsOn ? 'auth.account' : 'auth.accountNoSms'),
        type: 'text',
        id: 'oauth-bind-acct',
        required: true,
      },
      {
        name: 'password',
        label: t('auth.password'),
        type: 'password',
        id: 'oauth-bind-pwd',
        required: true,
      },
    ];
    return (
      <CenterCard
        minH="min-h-[65vh]"
        title={
          <span className="type-vercel-heading-sm text-box-trim text-foreground">
            {t('oauth.pendingTitle')}
          </span>
        }
        right={
          provider ? (
            <K.Badge variant="outline" className="font-mono text-xs uppercase">
              {provider}
            </K.Badge>
          ) : undefined
        }
        bodyCls="space-y-4"
      >
        <ErrBanner error={sub.error} />
        <K.TabBar
          value={tab}
          onChange={(v) => {
            setTab(v);
            sub.setError(null);
          }}
          listCls="grid w-full grid-cols-2"
          items={(['register', 'bind'] as const).map((m) => ({
            value: m,
            label: t(m === 'register' ? 'oauth.tabRegister' : 'oauth.tabBind'),
            icon: m === 'register' ? I.UserPlus : I.Link2,
            body: (
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  void sub.run(async () => {
                    const payload =
                      tab === 'register'
                        ? {
                            ticket,
                            action: 'register',
                            username: f.v.username.trim(),
                            email: f.v.email.trim() || undefined,
                            password: f.v.password || undefined,
                          }
                        : {
                            ticket,
                            action: 'bind',
                            account: f.v.account.trim(),
                            password: f.v.password,
                          };
                    const res = await A.api.post<AuthUserResponse>(
                      '/api/v2/oauth/complete',
                      payload,
                    );
                    await finishAuth(res, true);
                    K.toast({
                      variant: 'success',
                      title:
                        tab === 'register' ? t('auth.registerSuccess') : t('oauth.boundSuccess'),
                    });
                    void navigate('/user/photos', { replace: true });
                  });
                }}
                className="space-y-4"
              >
                <FormGrid
                  cols={1}
                  disabled={sub.busy}
                  {...f.bind}
                  fields={m === 'register' ? regF : bindF}
                />
                <K.Button type="submit" loading={sub.busy} className="w-full">
                  {t(m === 'register' ? 'oauth.completeRegister' : 'oauth.completeBind')}
                </K.Button>
              </form>
            ),
          }))}
        />
      </CenterCard>
    );
  }
  return (
    <CenterCard bodyCls="space-y-4 p-6">
      <K.ErrAlert title={t('oauth.errorTitle')} msg={message || t('common.operationFailed')} />
      <div className="flex gap-2 gap-bridge-row">
        <Link
          to="/login"
          {...prefetchProps('/login')}
          className={K.btnClass('outline', 'default', 'flex-1')}
        >
          {t('auth.goLogin')}
        </Link>
        <Link to="/" className={K.btnClass('default', 'default', 'flex-1')}>
          {t('common.backToPortal')}
        </Link>
      </div>
    </CenterCard>
  );
}
