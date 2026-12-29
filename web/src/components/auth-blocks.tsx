import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { createIdempotencyKey } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { ApiError, api } from '@/lib/api';

export function CaptchaField(p: {
  id?: string;
  code: string;
  onCodeChange: (c: string) => void;
  onKeyChange: (k: string) => void;
  refreshSignal?: number;
  disabled?: boolean;
  required?: boolean;
  pill?: boolean;
}) {
  const { t } = useTranslation();
  const instanceId = React.useId();
  const [nonce, setNonce] = React.useState(0);
  const cb = React.useRef({ key: p.onKeyChange, code: p.onCodeChange });
  React.useEffect(() => {
    cb.current = { key: p.onKeyChange, code: p.onCodeChange };
  }, [p.onKeyChange, p.onCodeChange]);

  const captchaQ = useQuery({
    queryKey: ['captcha', instanceId, p.refreshSignal ?? 0, nonce],
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 0,
    retry: false,
    queryFn: async ({ signal }) => {
      const d = await api.get<{ captcha_key: string; image_base64: string }>(
        '/api/v1/captcha',
        undefined,
        { signal },
      );
      const b64 = d.image_base64;
      return {
        key: d.captcha_key,
        img: b64 ? (b64.startsWith('data:') ? b64 : `data:image/png;base64,${b64}`) : '',
      };
    },
  });

  React.useEffect(() => {
    if (captchaQ.data) {
      cb.current.key(captchaQ.data.key);
      cb.current.code('');
    } else if (captchaQ.isError) {
      cb.current.key('');
    }
  }, [captchaQ.data, captchaQ.isError]);

  const reload = () => setNonce((n) => n + 1);
  const img = captchaQ.data?.img ?? '';
  const loading = captchaQ.isFetching;
  const id = p.id ?? 'captcha-code';
  const pill = Boolean(p.pill);
  return (
    <K.Field htmlFor={id} label={t('auth.captcha')} required={p.required ?? true}>
      <div className="flex items-center gap-2">
        <K.Input
          id={id}
          value={p.code}
          disabled={p.disabled}
          autoComplete="off"
          onChange={(e) => p.onCodeChange(e.target.value)}
          className={
            pill
              ? 'h-11 rounded-full border-stage-hairline bg-stage-elevated px-4 font-mono tracking-wider text-stage-fg placeholder:text-stage-fg-subtle focus-visible:border-electric-iris'
              : 'h-10 font-mono tracking-wider'
          }
        />
        <div className="flex shrink-0 items-center gap-2 gap-bridge-row">
          <K.Tooltip content={t('auth.refreshCaptcha')} disabled={Boolean(p.disabled || loading)}>
            <button
              type="button"
              onClick={reload}
              disabled={p.disabled || loading}
              aria-label={t('auth.refreshCaptcha')}
              className={
                pill
                  ? 'hit-target flex h-11 w-28 shrink-0 items-center justify-center overflow-hidden rounded-full border border-stage-hairline bg-stage-elevated px-3 transition-transform duration-150 ease-snappy active:scale-[0.98]'
                  : 'hit-target flex h-10 w-28 shrink-0 items-center justify-center overflow-hidden rounded-md border border-input-border bg-input-bg transition-transform duration-150 ease-snappy active:scale-[0.98]'
              }
            >
              {loading || !img ? (
                <K.Skeleton className="h-full w-full rounded-none" />
              ) : (
                <img
                  src={img}
                  alt={t('auth.captcha')}
                  width={112}
                  height={40}
                  decoding="async"
                  className="h-full w-full object-contain"
                />
              )}
            </button>
          </K.Tooltip>
          <K.RefreshBtn
            loading={Boolean(p.disabled || loading)}
            onClick={reload}
            className={
              pill
                ? 'h-11 w-11 shrink-0 rounded-full border-stage-hairline bg-stage-elevated text-stage-fg-subtle hover:text-stage-fg'
                : 'h-10 w-10 shrink-0'
            }
          />
        </div>
      </div>
    </K.Field>
  );
}

export function ChannelVerifyBlock(p: {
  channel: 'mail' | 'sms';
  event: 'register' | 'reset_password' | 'bind';
  targetId?: string;
  captchaId?: string;
  codeId?: string;
  target: string;
  onTarget: (v: string) => void;
  code: string;
  onCode: (v: string) => void;
  showCaptcha: boolean;
  showCode: boolean;
  codeLabel?: boolean;
  codeRequired?: boolean;
  busy: boolean;
  capTick?: number;
  onError?: (msg: string | null) => void;
  capRef?: React.RefObject<{ key: string; code: string } | null>;
  pill?: boolean;
}) {
  const { t } = useTranslation();
  const [capKey, setCapKey] = React.useState('');
  const [capCode, setCapCode] = React.useState('');
  const [tick, setTick] = React.useState(0);
  const [sending, setSending] = React.useState(false);
  const sendingRef = React.useRef(false);
  const [cd, setCd] = React.useState(0);
  const counting = cd > 0;
  React.useEffect(() => {
    if (!counting) return;
    const id = window.setInterval(() => setCd((s) => (s <= 1 ? 0 : s - 1)), 1000);
    return () => window.clearInterval(id);
  }, [counting]);
  React.useImperativeHandle(p.capRef, () => ({ key: capKey, code: capCode }), [capKey, capCode]);

  const isMail = p.channel === 'mail';
  const fail = (m: string) =>
    p.onError ? p.onError(m) : void K.toast({ variant: 'destructive', title: m });
  const send = async () => {
    if (sendingRef.current) return;
    if (!p.target.trim())
      return fail(t(isMail ? 'auth.emailPlaceholder' : 'auth.phonePlaceholder'));
    if (!capKey || !capCode.trim()) return fail(t('auth.fillCaptchaFirst'));
    sendingRef.current = true;
    setSending(true);
    p.onError?.(null);
    try {
      await api.post(
        `/api/v1/${p.channel}/send`,
        {
          target: p.target.trim(),
          event: p.event,
          captcha_key: capKey,
          captcha_code: capCode.trim(),
        },
        { idempotencyKey: createIdempotencyKey() },
      );
      setCd(60);
      setTick((n) => n + 1);
      K.toast({ variant: 'success', title: t('auth.codeSent') });
    } catch (e) {
      setTick((n) => n + 1);
      if (p.onError) p.onError(e instanceof ApiError ? e.message : String(e));
      else K.showErrorToast(t('common.operationFailed'), e);
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };
  const pill = Boolean(p.pill);
  const pillInputCls = pill
    ? 'h-11 rounded-full border-stage-hairline bg-stage-elevated px-4 text-stage-fg placeholder:text-stage-fg-subtle focus-visible:border-electric-iris'
    : undefined;
  const codeRow = (
    <div className="flex items-center gap-2">
      <K.Input
        id={p.codeId}
        required={p.codeRequired}
        disabled={p.busy}
        value={p.code}
        onChange={(e) => p.onCode(e.target.value)}
        className={
          pill
            ? 'h-11 rounded-full border-stage-hairline bg-stage-elevated px-4 font-mono tracking-wider text-stage-fg placeholder:text-stage-fg-subtle focus-visible:border-electric-iris'
            : 'font-mono tracking-wider'
        }
      />
      <K.Button
        variant="outline"
        icon={<K.MorphIcon swapped={cd > 0} a={I.Send} b={I.Clock} />}
        loading={sending}
        disabled={cd > 0 || p.busy}
        onClick={() => void send()}
        className={
          pill
            ? 'h-11 shrink-0 rounded-full border-stage-hairline bg-stage-elevated px-4 text-stage-fg tabular-nums hover:border-stage-hairline-strong hover:bg-stage-surface'
            : 'shrink-0 tabular-nums'
        }
      >
        {cd > 0 ? t('auth.resendAfter', { seconds: cd }) : t('auth.sendCode')}
      </K.Button>
    </div>
  );
  return (
    <>
      <K.TextField
        id={p.targetId}
        label={t(isMail ? 'auth.email' : 'auth.phone')}
        type={isMail ? 'email' : 'tel'}
        required
        disabled={p.busy}
        value={p.target}
        onValue={p.onTarget}
        placeholder={t(isMail ? 'auth.emailPlaceholder' : 'auth.phonePlaceholder')}
        className={pillInputCls}
      />
      {p.showCaptcha && (
        <CaptchaField
          id={p.captchaId}
          code={capCode}
          onCodeChange={setCapCode}
          onKeyChange={setCapKey}
          refreshSignal={(p.capTick ?? 0) + tick}
          disabled={p.busy}
          pill={pill}
        />
      )}
      {p.showCode &&
        (p.codeLabel ? (
          <K.Field htmlFor={p.codeId} label={t('auth.verifyCode')} required={p.codeRequired}>
            {codeRow}
          </K.Field>
        ) : (
          codeRow
        ))}
    </>
  );
}
