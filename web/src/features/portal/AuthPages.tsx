import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, Outlet, useLocation, useNavigate, useSearchParams } from 'react-router';
import { CaptchaField, ChannelVerifyBlock } from '@/components/auth-blocks';
import {
  ConstellationCanvas,
  type ConstellationVariant,
} from '@/components/dala/ConstellationCanvas';
import { CenterCard, LangThemeBtns } from '@/components/shell/chrome';
import { useDraft, useSubmit } from '@/components/shell/hooks';
import {
  CONFIGS_QUERY_KEY,
  configsQueryOptions,
  resetAuthQueryCache,
  useConfigs,
} from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import * as A from '@/lib/api';
import { prefetchRoute } from '@/lib/prefetch';
import type * as T from '@/lib/types';
import { cn, isSafeUrl, safeRedirectPath } from '@/lib/utils';

const prefetchProps = (to: string) => ({
  onPointerEnter: () => prefetchRoute(to),
  onFocus: () => prefetchRoute(to),
});

const STAGE_INPUT_CLS =
  'h-11 rounded-full border-stage-hairline bg-stage-elevated px-4 text-stage-fg placeholder:text-stage-fg-subtle focus-visible:border-electric-iris';
const STAGE_PASSWORD_CLS =
  'h-11 rounded-full border-stage-hairline bg-stage-elevated pl-4 pr-12 text-stage-fg placeholder:text-stage-fg-subtle focus-visible:border-electric-iris';
const STAGE_SECONDARY_BTN_CLS =
  'hit-target text-box-trim inline-flex h-11 w-full items-center justify-center gap-2 rounded-full border border-stage-hairline bg-stage-elevated px-5 text-sm font-normal text-stage-fg [background-clip:padding-box] transition-[border-color,opacity,transform] duration-150 ease-snappy hover:border-stage-hairline-strong hover:opacity-90 active:scale-[0.98] disabled:pointer-events-none disabled:opacity-50';

const ErrBanner = ({ error }: { error: string | null }) =>
  error ? (
    <K.AlertBox variant="destructive" icon={I.AlertCircle} className="rounded-card">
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
        const p = await A.api.get<T.UserProfile>('/api/v1/user/profile').catch(() => null);
        if (p?.id) u = p;
      }
      if (u) {
        qc.setQueryData<A.SiteConfigs>(CONFIGS_QUERY_KEY, (old) =>
          old ? { ...old, user: u } : old,
        );
      }
      await qc.invalidateQueries({ queryKey: CONFIGS_QUERY_KEY });
      if (u?.role === 'admin' && u.admin_permissions === undefined) {
        await qc.fetchQuery(configsQueryOptions).catch(() => undefined);
      }
    },
    [qc],
  );
}

function resolveAuthVariant(pathname: string): ConstellationVariant {
  if (pathname.startsWith('/register')) return 'register';
  if (pathname.startsWith('/reset-password')) return 'reset';
  return 'login';
}

export function AuthStageLayout() {
  const { t } = useTranslation();
  const { pathname } = useLocation();
  const { data: configs } = useConfigs();
  const authApp = configs?.appearance?.modular_config?.auth_page;
  const layout = authApp?.layout ?? 'split';
  const bgImages = (authApp?.background_images ?? []).filter(isSafeUrl);
  const bgImg = bgImages[0] ?? '';
  const bgVideo =
    authApp?.background_video && isSafeUrl(authApp.background_video)
      ? authApp.background_video
      : '';
  const effectLayer = authApp?.effect_layer !== false;
  const siteTitle = configs?.site?.name || configs?.site?.title || t('common.brand');
  const logoSrc =
    configs?.site?.logo && isSafeUrl(configs.site.logo) ? configs.site.logo : undefined;
  const allowReg = configs?.auth?.allow_register ?? true;
  const variant = resolveAuthVariant(pathname);
  const isLogin = pathname.startsWith('/login');
  const isRegister = pathname.startsWith('/register');
  const isOAuth = pathname.startsWith('/oauth');
  const showModeSwitch = allowReg && (isLogin || isRegister);
  const centeredOnly = layout === 'centered' || layout === 'fullscreen' || isOAuth;

  const editorialHeading =
    variant === 'register'
      ? t('auth.stageRegisterHeadline')
      : variant === 'reset'
        ? t('auth.stageResetHeadline')
        : t('auth.stageLoginHeadline');

  return (
    <div
      data-auth-stage="dala"
      className="relative flex min-h-dvh flex-col overflow-x-clip bg-stage-bg text-stage-fg"
    >
      {/* Persistent stage backdrop + live triangular constellation canvas (never remounts across /login /register /reset-password) */}
      <div aria-hidden="true" className="pointer-events-none fixed inset-0 z-0 overflow-hidden">
        {bgVideo ? (
          <video
            autoPlay
            loop
            muted
            playsInline
            poster={bgImg || undefined}
            src={bgVideo}
            className="h-full w-full object-cover opacity-40 motion-reduce:hidden"
          />
        ) : bgImg ? (
          <img
            src={bgImg}
            alt=""
            decoding="async"
            className="h-full w-full object-cover opacity-35 select-none"
          />
        ) : null}
        {effectLayer && <ConstellationCanvas variant={variant} className="absolute inset-0" />}
        <div className="absolute inset-0 bg-stage-bg/40" />
      </div>

      {/* Minimal header preserving BrandLogo + navigation */}
      <header className="relative z-20 w-full pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)] pl-[env(safe-area-inset-left)]">
        <div className="mx-auto flex h-16 max-w-[1280px] items-center justify-between gap-4 px-page-x sm:px-page-x-lg">
          <Link
            to="/"
            {...prefetchProps('/')}
            className="hit-target flex min-w-0 items-center gap-2 text-stage-fg transition-opacity duration-150 hover:opacity-85"
          >
            <K.BrandLogo src={logoSrc} className="h-5 w-5 shrink-0" />
            <span className="text-box-trim truncate text-sm font-semibold tracking-tight text-stage-fg">
              {siteTitle}
            </span>
          </Link>
          <div className="gap-bridge-row flex shrink-0 items-center gap-2">
            <LangThemeBtns />
            <Link
              to="/"
              {...prefetchProps('/')}
              className="dala-btn-ghost hit-target hidden h-9 px-4 text-xs sm:inline-flex"
            >
              <I.ArrowLeft className="h-4 w-4 shrink-0" />
              <span>{t('common.backToPortal')}</span>
            </Link>
          </div>
        </div>
      </header>

      {/* Main Auth Stage */}
      <main className="relative z-10 mx-auto flex w-full max-w-[1280px] flex-1 items-center px-page-x py-8 sm:px-page-x-lg sm:py-12">
        <div
          className={cn(
            'grid w-full items-center gap-10 lg:gap-16',
            centeredOnly ? 'grid-cols-1 justify-items-center' : 'grid-cols-1 lg:grid-cols-12',
          )}
        >
          {!centeredOnly && (
            <div className="relative hidden space-y-6 lg:col-span-6 lg:block">
              <div
                aria-hidden="true"
                style={{
                  maskImage:
                    'radial-gradient(ellipse 84% 84% at 46% 50%, #000 54%, transparent 100%)',
                  WebkitMaskImage:
                    'radial-gradient(ellipse 84% 84% at 46% 50%, #000 54%, transparent 100%)',
                }}
                className="pointer-events-none absolute -inset-x-10 -inset-y-8 -z-10 bg-stage-bg opacity-95"
              />
              <p className="type-dala-nav text-stage-fg-subtle">{siteTitle}</p>
              <h1 className="type-dala-heading-lg max-w-xl text-balance text-stage-fg">
                {editorialHeading}
              </h1>
            </div>
          )}

          <div
            className={cn(
              'w-full',
              centeredOnly ? 'max-w-md' : 'mx-auto max-w-md lg:col-span-6 lg:ml-auto lg:mr-0',
            )}
          >
            <div data-auth-container="true" className="stage-card bg-stage-surface p-6 sm:p-8">
              {showModeSwitch && (
                <nav
                  aria-label={t('auth.modeSwitchLabel')}
                  className="relative mb-6 grid grid-cols-2 rounded-full border border-stage-hairline bg-stage-elevated p-1 [background-clip:padding-box]"
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      'pointer-events-none absolute top-1 bottom-1 left-1 w-[calc(50%-0.25rem)] rounded-full bg-electric-iris transition-transform duration-200 ease-snappy motion-reduce:transition-none',
                      isRegister ? 'translate-x-full' : 'translate-x-0',
                    )}
                  />
                  <Link
                    to="/login"
                    aria-current={isLogin ? 'page' : undefined}
                    {...prefetchProps('/login')}
                    className={cn(
                      'hit-target text-box-trim relative z-10 flex h-10 items-center justify-center rounded-full text-xs font-semibold tracking-wider uppercase transition-[color,transform] duration-150 ease-snappy active:scale-[0.98]',
                      isLogin ? 'text-bone-white' : 'text-stage-fg-subtle hover:text-stage-fg',
                    )}
                  >
                    {t('common.login')}
                  </Link>
                  <Link
                    to="/register"
                    aria-current={isRegister ? 'page' : undefined}
                    {...prefetchProps('/register')}
                    className={cn(
                      'hit-target text-box-trim relative z-10 flex h-10 items-center justify-center rounded-full text-xs font-semibold tracking-wider uppercase transition-[color,transform] duration-150 ease-snappy active:scale-[0.98]',
                      isRegister ? 'text-bone-white' : 'text-stage-fg-subtle hover:text-stage-fg',
                    )}
                  >
                    {t('common.register')}
                  </Link>
                </nav>
              )}
              <Outlet />
            </div>
          </div>
        </div>
      </main>
    </div>
  );
}

function OAuthList({ providers }: { providers: A.OAuthProviderPublic[] }) {
  const { t: ax } = useTranslation('translation', { keyPrefix: 'auth' });
  if (!providers.length) return null;
  return (
    <div className="space-y-3 pt-1">
      <div className="relative flex items-center justify-center">
        <hr className="w-full border-stage-hairline" />
        <span className="absolute bg-stage-surface px-3 text-xs text-stage-fg-subtle">
          {ax('orContinueWith')}
        </span>
      </div>
      <div className="gap-bridge-col grid grid-cols-1 gap-2">
        {providers.map((p) => (
          <a
            key={p.id}
            href={`/api/v1/oauth/${p.id}/redirect?mode=login`}
            className={STAGE_SECONDARY_BTN_CLS}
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

function b64UrlToBytes(input: string): Uint8Array<ArrayBuffer> {
  const pad = '='.repeat((4 - (input.length % 4)) % 4);
  const raw = atob((input + pad).replaceAll('-', '+').replaceAll('_', '/'));
  const buf = new ArrayBuffer(raw.length);
  const out = new Uint8Array(buf);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

function bytesToB64Url(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
}

export function LoginPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const { data: configs } = useConfigs();
  const finishAuth = useAuthFinish();
  const sub = useSubmit();
  const [account, setAccount] = React.useState('');
  const [password, setPassword] = React.useState('');
  const [totpCode, setTotpCode] = React.useState('');
  const [needTotp, setNeedTotp] = React.useState(false);
  const [capKey, setCapKey] = React.useState('');
  const [capCode, setCapCode] = React.useState('');
  const [capTick, setCapTick] = React.useState(0);
  const captchaOn = configs?.auth?.captcha_enabled ?? true;
  const allowReg = configs?.auth?.allow_register ?? true;
  const smsOn = Boolean(configs?.auth?.sms_enabled);
  const rawFrom = readRedirectFrom(location.state);
  const redirectTo = rawFrom ? safeRedirectPath(rawFrom) : '/photos';
  const passkeySupported =
    typeof window !== 'undefined' && typeof window.PublicKeyCredential !== 'undefined';

  const loginWithPasskey = () => {
    void sub.run(async () => {
      const start = await A.api.post<{ challenge_id: string; challenge: string; rp_id: string }>(
        '/api/v1/auth/passkey/login/start',
        { account: account.trim() || undefined },
      );
      const cred = (await navigator.credentials.get({
        publicKey: {
          challenge: b64UrlToBytes(start.challenge),
          rpId: start.rp_id || window.location.hostname,
          userVerification: 'preferred',
        },
      })) as PublicKeyCredential | null;
      if (!cred) throw new Error(t('common.operationFailed'));
      const resp = cred.response as AuthenticatorAssertionResponse;
      const res = await A.api.post<AuthUserResponse>('/api/v1/auth/passkey/login/finish', {
        challenge_id: start.challenge_id,
        credential_id: cred.id,
        authenticator_data: bytesToB64Url(resp.authenticatorData),
        client_data_json: bytesToB64Url(resp.clientDataJSON),
        signature: bytesToB64Url(resp.signature),
      });
      await finishAuth(res);
      K.toast({ variant: 'success', title: t('auth.loginSuccess') });
      void navigate(redirectTo, { replace: true });
    });
  };

  return (
    <div className="space-y-5">
      <div className="space-y-1">
        <h2 className="type-dala-heading-2xs text-stage-fg">{t('auth.loginTitle')}</h2>
      </div>
      <ErrBanner error={sub.error} />
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void sub.run(
            async () => {
              try {
                const res = await A.api.post<AuthUserResponse>('/api/v1/login', {
                  account: account.trim(),
                  password,
                  totp_code: totpCode.trim() || undefined,
                  captcha_key: captchaOn ? capKey : undefined,
                  captcha_code: captchaOn ? capCode.trim() : undefined,
                });
                await finishAuth(res);
                K.toast({ variant: 'success', title: t('auth.loginSuccess') });
                void navigate(redirectTo, { replace: true });
              } catch (err) {
                if (err instanceof A.ApiError && err.code === 'TOTP_REQUIRED') {
                  setNeedTotp(true);
                }
                throw err;
              }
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
          className={STAGE_INPUT_CLS}
        />
        <div className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <K.Label htmlFor="login-password" className="text-stage-fg-muted">
              {t('auth.password')}
            </K.Label>
            <Link
              to="/reset-password"
              {...prefetchProps('/reset-password')}
              className="hit-target text-box-trim inline-flex items-center text-xs text-stage-accent-link transition-opacity duration-150 hover:opacity-80"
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
            className={STAGE_PASSWORD_CLS}
          />
        </div>
        {needTotp && (
          <K.TextField
            id="login-totp"
            label={t('auth.totpCode')}
            placeholder="000000"
            autoComplete="one-time-code"
            disabled={sub.busy}
            value={totpCode}
            onValue={setTotpCode}
            className={cn(STAGE_INPUT_CLS, 'font-mono tracking-widest')}
          />
        )}
        {captchaOn && (
          <CaptchaField
            pill
            code={capCode}
            onCodeChange={setCapCode}
            onKeyChange={setCapKey}
            refreshSignal={capTick}
            disabled={sub.busy}
          />
        )}
        <button
          type="submit"
          disabled={sub.busy}
          className="dala-btn-primary hit-target h-11 w-full rounded-full"
        >
          <K.MorphIcon
            swapped={sub.busy}
            a={I.LogIn}
            b={<I.Loader2 className="h-4 w-4 shrink-0 animate-spin" />}
          />
          <span>{t('common.login')}</span>
        </button>
      </form>
      {passkeySupported && (
        <button
          type="button"
          disabled={sub.busy}
          onClick={loginWithPasskey}
          className={STAGE_SECONDARY_BTN_CLS}
        >
          <I.KeyRound className="h-4 w-4 shrink-0" />
          <span>{t('auth.signInWithPasskey')}</span>
        </button>
      )}
      <OAuthList providers={configs?.oauth_providers ?? []} />
      {allowReg && (
        <p className="text-center text-xs text-stage-fg-subtle">
          {t('auth.noAccount')}{' '}
          <Link
            to="/register"
            {...prefetchProps('/register')}
            className="font-semibold text-stage-accent-link underline underline-offset-4 transition-opacity hover:opacity-85"
          >
            {t('auth.goRegister')}
          </Link>
        </p>
      )}
    </div>
  );
}

function ChannelAuthPage({ mode }: { mode: 'register' | 'reset' }) {
  const { t } = useTranslation();
  const [params] = useSearchParams();
  const navigate = useNavigate();
  const { data: configs } = useConfigs();
  const finishAuth = useAuthFinish();
  const sub = useSubmit();
  const isReg = mode === 'register';
  const initialRef = params.get('ref') || '';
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
  const f = useDraft(() => ({
    username: '',
    target: '',
    pwd: '',
    confirm: '',
    code: '',
    referralCode: initialRef,
  }));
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
      <div className="space-y-5">
        <h2 className="type-dala-heading-2xs text-stage-fg">{t('auth.registerTitle')}</h2>
        <K.AlertBox variant="info" icon={I.Info} className="rounded-card">
          {t('auth.registerClosed')}
        </K.AlertBox>
        <Link
          to="/login"
          {...prefetchProps('/login')}
          className="dala-btn-primary hit-target h-11 w-full rounded-full"
        >
          {t('auth.goLogin')}
        </Link>
      </div>
    );

  return (
    <div className="space-y-5">
      <div className="flex items-center justify-between gap-2">
        <h2 className="type-dala-heading-2xs text-stage-fg">
          {t(isReg ? 'auth.registerTitle' : 'auth.resetTitle')}
        </h2>
        {!isReg && (
          <Link
            to="/login"
            {...prefetchProps('/login')}
            className="inline-flex items-center gap-1 rounded-full border border-stage-hairline px-3 py-1 text-xs text-stage-fg-subtle transition-colors hover:border-stage-hairline-strong hover:text-stage-fg"
          >
            <I.ArrowLeft className="h-4 w-4 shrink-0" />
            <span>{t('auth.goLogin')}</span>
          </Link>
        )}
      </div>

      {channels.length > 1 && (
        <div
          role="tablist"
          className="relative grid grid-cols-2 rounded-full border border-stage-hairline bg-stage-elevated p-1 [background-clip:padding-box]"
        >
          <span
            aria-hidden="true"
            className={cn(
              'pointer-events-none absolute top-1 bottom-1 left-1 w-[calc(50%-0.25rem)] rounded-full bg-stage-surface transition-transform duration-200 ease-snappy motion-reduce:transition-none',
              effCh === 'sms' ? 'translate-x-full' : 'translate-x-0',
            )}
          />
          {(['mail', 'sms'] as const).map((item) => {
            const active = effCh === item;
            const Icon = item === 'mail' ? I.Mail : I.Phone;
            return (
              <button
                key={item}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => {
                  setCh(item);
                  f.set('target', '');
                  sub.setError(null);
                }}
                className={cn(
                  'hit-target text-box-trim relative z-10 flex h-9 items-center justify-center gap-2 rounded-full text-xs font-medium transition-[color,transform] duration-150 ease-snappy active:scale-[0.98]',
                  active ? 'text-stage-fg' : 'text-stage-fg-subtle hover:text-stage-fg',
                )}
              >
                <Icon className="h-4 w-4 shrink-0" />
                <span>{t(item === 'mail' ? 'auth.emailTab' : 'auth.smsTab')}</span>
              </button>
            );
          })}
        </div>
      )}

      <ErrBanner error={sub.error} />

      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (f.v.pwd !== f.v.confirm) return sub.setError(t('auth.passwordMismatch'));
          void sub.run(
            async () => {
              if (isReg) {
                const res = await A.api.post<AuthUserResponse>('/api/v1/register', {
                  username: f.v.username.trim(),
                  email: isMail ? f.v.target.trim() : undefined,
                  phone: !isMail ? f.v.target.trim() : undefined,
                  password: f.v.pwd,
                  code: f.v.code.trim() || undefined,
                  referral_code: f.v.referralCode.trim() || undefined,
                  captcha_key: capRef.current?.key || undefined,
                  captcha_code: capRef.current?.code.trim() || undefined,
                });
                await finishAuth(res);
                K.toast({ variant: 'success', title: t('auth.registerSuccess') });
                void navigate('/photos', { replace: true });
              } else {
                await A.api.post(`/api/v1/${effCh}/reset-password`, {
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
            className={STAGE_INPUT_CLS}
          />
        )}
        <ChannelVerifyBlock
          pill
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
        <K.Field
          htmlFor={isReg ? 'reg-password' : 'reset-new-pwd'}
          label={t(isReg ? 'auth.password' : 'auth.newPassword')}
          required
        >
          <K.PasswordInput
            id={isReg ? 'reg-password' : 'reset-new-pwd'}
            required
            minLength={8}
            autoComplete="new-password"
            disabled={sub.busy}
            value={f.v.pwd}
            onChange={(e) => f.set('pwd', e.target.value)}
            className={STAGE_PASSWORD_CLS}
          />
        </K.Field>
        <K.Field
          htmlFor={isReg ? 'reg-confirm' : 'reset-confirm-pwd'}
          label={t('auth.confirmPassword')}
          required
        >
          <K.PasswordInput
            id={isReg ? 'reg-confirm' : 'reset-confirm-pwd'}
            required
            minLength={8}
            autoComplete="new-password"
            disabled={sub.busy}
            value={f.v.confirm}
            onChange={(e) => f.set('confirm', e.target.value)}
            className={STAGE_PASSWORD_CLS}
          />
        </K.Field>
        {isReg && (
          <K.TextField
            id="reg-referral"
            label={t('auth.referralCode')}
            placeholder={t('auth.referralCodeOptional')}
            disabled={sub.busy}
            value={f.v.referralCode}
            onValue={(v) => f.set('referralCode', v)}
            className={cn(STAGE_INPUT_CLS, 'font-mono')}
          />
        )}
        <button
          type="submit"
          disabled={sub.busy}
          className="dala-btn-primary hit-target h-11 w-full rounded-full"
        >
          <K.MorphIcon
            swapped={sub.busy}
            a={isReg ? I.UserPlus : I.KeyRound}
            b={<I.Loader2 className="h-4 w-4 shrink-0 animate-spin" />}
          />
          <span>{isReg ? t('common.register') : t('auth.resetTitle')}</span>
        </button>
      </form>
      {isReg && <OAuthList providers={configs?.oauth_providers ?? []} />}
      <p className="text-center text-xs text-stage-fg-subtle">
        {isReg && `${t('auth.hasAccount')} `}
        <Link
          to="/login"
          {...prefetchProps('/login')}
          className="font-semibold text-stage-accent-link underline underline-offset-4 transition-opacity hover:opacity-85"
        >
          {t('auth.goLogin')}
        </Link>
      </p>
    </div>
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
        void navigate(resolvedStatus === 'bound' ? '/settings/profile' : '/photos', {
          replace: true,
        });
      });
    }
    return () => {
      activeRef.current = false;
    };
  }, [status, finishAuth, navigate]);

  if (status === 'success' || status === 'bound')
    return (
      <div className="flex flex-col items-center gap-3 py-8 text-center">
        <K.MorphIcon
          swapped={status === 'bound'}
          a={<I.Loader2 className="h-8 w-8 animate-spin text-stage-fg-subtle" />}
          b={<I.CheckCircle2 className="h-8 w-8 text-success" />}
        />
        <p className="text-sm font-medium text-stage-fg">
          {t(status === 'bound' ? 'oauth.boundSuccess' : 'oauth.signingIn')}
        </p>
      </div>
    );

  if (status === 'pending_bind' && ticket) {
    return (
      <div className="space-y-5">
        <div className="flex items-center justify-between gap-2">
          <h2 className="type-dala-heading-2xs text-stage-fg">{t('oauth.pendingTitle')}</h2>
          {provider && (
            <K.Badge variant="outline" className="rounded-full font-mono text-xs uppercase">
              {provider}
            </K.Badge>
          )}
        </div>
        <ErrBanner error={sub.error} />
        <div
          role="tablist"
          className="relative grid grid-cols-2 rounded-full border border-stage-hairline bg-stage-elevated p-1 [background-clip:padding-box]"
        >
          <span
            aria-hidden="true"
            className={cn(
              'pointer-events-none absolute top-1 bottom-1 left-1 w-[calc(50%-0.25rem)] rounded-full bg-electric-iris transition-transform duration-200 ease-snappy motion-reduce:transition-none',
              tab === 'bind' ? 'translate-x-full' : 'translate-x-0',
            )}
          />
          {(['register', 'bind'] as const).map((m) => (
            <button
              key={m}
              type="button"
              role="tab"
              aria-selected={tab === m}
              onClick={() => {
                setTab(m);
                sub.setError(null);
              }}
              className={cn(
                'hit-target text-box-trim relative z-10 flex h-9 items-center justify-center gap-2 rounded-full text-xs font-semibold tracking-wider uppercase transition-[color,transform] duration-150 ease-snappy active:scale-[0.98]',
                tab === m ? 'text-bone-white' : 'text-stage-fg-subtle hover:text-stage-fg',
              )}
            >
              {m === 'register' ? (
                <I.UserPlus className="h-4 w-4 shrink-0" />
              ) : (
                <I.Link2 className="h-4 w-4 shrink-0" />
              )}
              <span>{t(m === 'register' ? 'oauth.tabRegister' : 'oauth.tabBind')}</span>
            </button>
          ))}
        </div>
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
              const res = await A.api.post<AuthUserResponse>('/api/v1/oauth/complete', payload);
              await finishAuth(res, true);
              K.toast({
                variant: 'success',
                title: tab === 'register' ? t('auth.registerSuccess') : t('oauth.boundSuccess'),
              });
              void navigate('/photos', { replace: true });
            });
          }}
          className="space-y-4"
        >
          {tab === 'register' ? (
            <>
              <K.TextField
                id="oauth-reg-user"
                label={t('auth.username')}
                required
                minLength={3}
                maxLength={64}
                disabled={sub.busy}
                value={f.v.username}
                onValue={(v) => f.set('username', v)}
                className={STAGE_INPUT_CLS}
              />
              <K.TextField
                id="oauth-reg-email"
                label={t('auth.email')}
                type="email"
                placeholder={t('auth.emailPlaceholder')}
                disabled={sub.busy}
                value={f.v.email}
                onValue={(v) => f.set('email', v)}
                className={STAGE_INPUT_CLS}
              />
              <K.Field htmlFor="oauth-reg-pwd" label={t('auth.password')}>
                <K.PasswordInput
                  id="oauth-reg-pwd"
                  minLength={f.v.password ? 8 : undefined}
                  disabled={sub.busy}
                  value={f.v.password}
                  onChange={(e) => f.set('password', e.target.value)}
                  className={STAGE_PASSWORD_CLS}
                />
              </K.Field>
            </>
          ) : (
            <>
              <K.TextField
                id="oauth-bind-acct"
                label={t(smsOn ? 'auth.account' : 'auth.accountNoSms')}
                required
                disabled={sub.busy}
                value={f.v.account}
                onValue={(v) => f.set('account', v)}
                className={STAGE_INPUT_CLS}
              />
              <K.Field htmlFor="oauth-bind-pwd" label={t('auth.password')} required>
                <K.PasswordInput
                  id="oauth-bind-pwd"
                  required
                  disabled={sub.busy}
                  value={f.v.password}
                  onChange={(e) => f.set('password', e.target.value)}
                  className={STAGE_PASSWORD_CLS}
                />
              </K.Field>
            </>
          )}
          <button
            type="submit"
            disabled={sub.busy}
            className="dala-btn-primary hit-target h-11 w-full rounded-full"
          >
            <K.MorphIcon
              swapped={sub.busy}
              a={tab === 'register' ? I.UserPlus : I.Link2}
              b={<I.Loader2 className="h-4 w-4 shrink-0 animate-spin" />}
            />
            <span>{t(tab === 'register' ? 'oauth.completeRegister' : 'oauth.completeBind')}</span>
          </button>
        </form>
      </div>
    );
  }

  return (
    <CenterCard minH="min-h-0" bodyCls="space-y-4">
      <K.ErrAlert title={t('oauth.errorTitle')} msg={message || t('common.operationFailed')} />
      <div className="flex flex-col gap-2 sm:flex-row">
        <Link
          to="/login"
          {...prefetchProps('/login')}
          className={cn(STAGE_SECONDARY_BTN_CLS, 'flex-1')}
        >
          {t('auth.goLogin')}
        </Link>
        <Link to="/" className="dala-btn-primary hit-target h-11 flex-1 rounded-full">
          {t('common.backToPortal')}
        </Link>
      </div>
    </CenterCard>
  );
}
