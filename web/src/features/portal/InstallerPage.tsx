import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { LangThemeBtns } from '@/components/shell/chrome';
import { useDraft, useSubmit } from '@/components/shell/hooks';
import { CONFIGS_QUERY_KEY, useApiQuery } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import * as A from '@/lib/api';
import { InstallSSEEventSchema } from '@/lib/schemas';
import { cn, isSafeHttpUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;
type StepNum = 1 | 2 | 3 | 4;
type SiteSummary = Record<
  'siteName' | 'siteUrl' | 'lakehousePath' | 'adminUsername' | 'adminEmail',
  string
>;
type LogEntry = { id: number; ts: string; step: string; msg: string; err?: boolean };

const DEFAULT_DB: A.CheckDBRequest = {
  host: '127.0.0.1',
  port: 5432,
  user: 'omi',
  password: '',
  database: 'oh_my_images',
  sslmode: 'disable',
};
const SSL_MODES = ['disable', 'prefer', 'require', 'verify-ca', 'verify-full'] as const;
type SslMode = (typeof SSL_MODES)[number];
const isSslMode = (v: unknown): v is SslMode =>
  typeof v === 'string' && SSL_MODES.some((m) => m === v);
const SSL_OPTS: K.OptInput[] = SSL_MODES.map((v) => [v, v]);
const LICENSE_ZH = `许可与免责声明\n\n欢迎使用 Oh-My-Images（以下简称“本程序”）。在安装、部署或使用本程序之前，请您仔细阅读并充分理解以下许可条款与免责声明。一旦您勾选同意并继续安装，即视为您已阅读、理解并同意接受本协议的全部内容。\n\n一、使用许可与合规要求\n1. 本程序供个人学习、研究、内部协作及合规站点自部署使用，您可以根据自身业务需要进行配置、集成与二次开发。\n2. 严禁将本程序用于任何违反所在地及服务器所在国家/地区法律法规的用途，包括但不限于：传播色情低俗、赌博、诈骗、暴力恐怖、政治敏感、木马病毒、钓鱼欺诈、侵犯他人知识产权或隐私权的内容，以及为上述行为提供图片托管或外链分发服务。\n3. 站点部署者与运营者应建立必要的内容审核、投诉举报处理与访问控制机制，并对站点内存储与分发的全部内容承担独立法律责任。\n\n二、免责声明\n1. 本程序按“现状”（AS IS）提供，作者及贡献者不对本程序的适用性、稳定性、持续可用性或满足特定商业用途作任何明示或默示担保。\n2. 因您使用、误用、配置不当或无法使用本程序所造成的任何直接或间接损失，均由使用者自行承担。\n3. 本程序支持对接第三方对象存储、CDN、支付渠道、第三方登录及 AI 审核/增强服务，相关服务的可用性、费用结算及合规风险由对应服务商及部署者自行负责。\n4. 使用者应自行做好数据库、对象存储与配置文件的定期备份工作。\n5. 若本程序在运行过程中因用户上传或外链传播违规内容引发任何行政处罚、民事诉讼或刑事责任，由站点运营者及内容上传者自行承担全部责任。\n6. 请妥善保管管理员凭据、加密密钥及各类驱动秘钥；若您不同意上述任一条款，请立即停止安装并删除本程序的所有副本。`;
const LICENSE_EN = `Software License & Disclaimer\n\nWelcome to Oh-My-Images (the "Software"). Please read this license and disclaimer carefully before installing, deploying, or using the Software. By checking the box below and proceeding with installation, you acknowledge that you have read, understood, and agreed to all terms herein.\n\n1. License & Compliance\n1.1 You may self-host, configure, integrate, and customize the Software for lawful personal, team, or production image-hosting use.\n1.2 You are strictly prohibited from using the Software for any unlawful purpose or for hosting/distributing illegal content, including fraud, gambling, pornography, malware/trojans, phishing, copyright infringement, or privacy violations.\n1.3 Site operators are solely responsible for content moderation, abuse reporting, access controls, and legal compliance.\n\n2. Disclaimer of Warranty & Liability\n2.1 The Software is provided "AS IS", without warranty of any kind, express or implied.\n2.2 The authors and contributors shall not be liable for any direct, indirect, incidental, or consequential damages arising from installation, misconfiguration, use, or inability to use the Software.\n2.3 Integrations with third-party storage, CDN, payment gateways, OAuth providers, and AI services are governed by their respective terms.\n2.4 Operators are solely responsible for regular backups, safeguarding credentials and secrets, and legal responsibility for hosted content. If you do not agree, stop installation immediately.`;

const validateRules = (checks: ReadonlyArray<readonly [string, boolean, string]>) =>
  Object.fromEntries(checks.filter(([, bad]) => bad).map(([k, , msg]) => [k, msg]));
const StepHead = (p: { icon: IconCmp; title: string }) => (
  <div className="flex items-center gap-2">
    <p.icon className="h-5 w-5 text-muted-foreground" />
    <h2 className="type-heading text-heading-sm">{p.title}</h2>
  </div>
);

function StepFooter(p: {
  onBack?: () => void;
  onNext?: () => void;
  backDisabled?: boolean;
  nextDisabled?: boolean;
  nextBtn?: React.ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <div
      className={cn(
        'flex flex-wrap items-center gap-3 border-t border-border pt-4',
        p.onBack ? 'justify-between' : 'justify-end',
      )}
    >
      {p.onBack && (
        <K.Button
          variant="outline"
          icon={I.ArrowLeft}
          disabled={p.backDisabled}
          onClick={p.onBack}
          className="min-h-10"
        >
          {t('installer.prev')}
        </K.Button>
      )}
      <div className="gap-bridge-row flex items-center gap-3">
        {p.nextBtn ?? (
          <K.Button
            rightIcon={I.ArrowRight}
            disabled={p.nextDisabled}
            onClick={p.onNext}
            className="min-h-10"
          >
            {t('installer.next')}
          </K.Button>
        )}
      </div>
    </div>
  );
}

function DbStep(p: {
  db: A.CheckDBRequest;
  probe: A.CheckDBResponse | null;
  tokenReq: boolean;
  token: string;
  onToken: (v: string) => void;
  onRequireToken: () => void;
  onOk: (db: A.CheckDBRequest, pr: A.CheckDBResponse) => void;
  onClear: () => void;
  onBack: () => void;
  onNext: () => void;
}) {
  const { t: dx } = useTranslation('translation', { keyPrefix: 'installer.db' });
  const vals = useDraft<Record<string, unknown>>(() => ({ ...p.db }));
  const [errs, setErrs] = React.useState<Record<string, string>>({});
  const sub = useSubmit();
  const [unsup, setUnsup] = React.useState<A.CheckDBResponse | null>(null);
  const dbFields: FormFieldSpec[] = [
    {
      name: 'host',
      label: dx('host'),
      type: 'text',
      required: true,
      placeholder: '127.0.0.1',
      colCls: 'sm:col-span-4',
    },
    {
      name: 'port',
      label: dx('port'),
      type: 'number',
      required: true,
      min: 1,
      max: 65535,
      colCls: 'sm:col-span-2',
    },
    {
      name: 'user',
      label: dx('user'),
      type: 'text',
      required: true,
      placeholder: 'omi',
      colCls: 'sm:col-span-3',
    },
    {
      name: 'password',
      label: dx('password'),
      type: 'secret',
      autoComplete: 'new-password',
      colCls: 'sm:col-span-3',
    },
    {
      name: 'database',
      label: dx('database'),
      type: 'text',
      id: 'db-name',
      required: true,
      placeholder: 'oh_my_images',
      colCls: 'sm:col-span-3',
    },
    {
      name: 'sslmode',
      label: dx('sslmode'),
      type: 'select',
      options: SSL_OPTS,
      colCls: 'sm:col-span-3',
    },
  ];
  const clearProbe = () => {
    if (p.probe || unsup || sub.error) {
      p.onClear();
      setUnsup(null);
      sub.setError(null);
    }
  };
  const onTest = (e: React.FormEvent) => {
    e.preventDefault();
    const [host, port, user, database] = [
      String(vals.v.host ?? '').trim(),
      Number(vals.v.port),
      String(vals.v.user ?? '').trim(),
      String(vals.v.database ?? '').trim(),
    ];
    const nextErrs = validateRules([
      ['host', !host, dx('validation.hostRequired')],
      ['port', !Number.isInteger(port) || port < 1 || port > 65535, dx('validation.portInvalid')],
      ['user', !user, dx('validation.userRequired')],
      ['database', !database, dx('validation.databaseRequired')],
    ]);
    setErrs(nextErrs);
    if (Object.keys(nextErrs).length) return;
    const tok = p.token.trim();
    if (p.tokenReq && !tok) return sub.setError(dx('installTokenRequiredError'));
    const body: A.CheckDBRequest = {
      host,
      port,
      user,
      password: String(vals.v.password ?? ''),
      database,
      sslmode: isSslMode(vals.v.sslmode) ? vals.v.sslmode : 'disable',
    };
    setUnsup(null);
    void sub.run(
      async () => {
        const res = await A.api.post<A.CheckDBResponse>(
          '/install/check-db',
          tok ? { ...body, install_token: tok } : body,
          { headers: tok ? { 'X-Install-Token': tok } : {} },
        );
        if (!res.supported || res.pg_major < 18) {
          setUnsup(res);
          p.onClear();
        } else p.onOk(body, res);
      },
      (e2) => {
        p.onClear();
        if (e2 instanceof A.ApiError && e2.code === 'INSTALL_TOKEN_REQUIRED') p.onRequireToken();
      },
    );
  };
  const canGo = Boolean(p.probe?.supported && p.probe.pg_major >= 18);
  const errDesc =
    sub.error ??
    (unsup
      ? dx('probeRejectedDetail', { major: unsup.pg_major, version: unsup.pg_version })
      : null);
  return (
    <div className="space-y-6">
      <StepHead icon={I.Database} title={dx('heading')} />
      <form onSubmit={onTest} className="space-y-4" noValidate>
        {p.tokenReq && (
          <div className="space-y-2 rounded-md border border-border bg-subtle p-4">
            <K.Label htmlFor="install-token" className="flex items-center gap-2">
              <I.KeyRound className="h-4 w-4 text-muted-foreground" />
              <span>{dx('installToken')}</span>
              <span className="text-destructive">*</span>
            </K.Label>
            <K.Input
              id="install-token"
              value={p.token}
              disabled={sub.busy}
              className="font-mono text-xs"
              onChange={(e) => {
                p.onToken(e.target.value);
                clearProbe();
              }}
            />
          </div>
        )}
        <FormGrid
          idPrefix="db-"
          gridCls="sm:grid-cols-6"
          disabled={sub.busy}
          values={vals.v}
          errors={errs}
          onChange={(k, v) => {
            vals.set(k, v);
            setErrs((prev) => ({ ...prev, [k]: '' }));
            clearProbe();
          }}
          fields={dbFields}
        />
        <K.Button
          type="submit"
          variant="secondary"
          loading={sub.busy}
          icon={I.PlugZap}
          className="min-h-10 w-full sm:w-auto"
        >
          {dx(sub.busy ? 'testing' : 'testButton')}
        </K.Button>
      </form>
      {errDesc && <K.ErrAlert title={dx('probeRejected')} msg={errDesc} />}
      {canGo && p.probe && (
        <K.AlertBox variant="success" icon={I.CheckCircle2}>
          <span className="font-medium">{dx('probeSuccess')}</span>
        </K.AlertBox>
      )}
      <StepFooter
        onBack={p.onBack}
        onNext={p.onNext}
        backDisabled={sub.busy}
        nextDisabled={!canGo || sub.busy}
      />
    </div>
  );
}

type InstallStreamState =
  | { phase: 'form' }
  | { phase: 'running'; pct: number; stepLbl: string; logs: LogEntry[] }
  | { phase: 'failed'; pct: number; stepLbl: string; logs: LogEntry[]; errMsg: string };

const readEventError = (ev: A.InstallSSEEvent): string | undefined =>
  ev.step === 'error' && 'error' in ev ? ev.error : undefined;

function useInstallStream() {
  const [st, setSt] = React.useState<InstallStreamState>({ phase: 'form' });
  const logRef = React.useRef<HTMLDivElement>(null);
  const nearBottomRef = React.useRef(true);
  const abortRef = React.useRef<AbortController | null>(null);
  const seqRef = React.useRef(0);
  const onLogScroll = React.useCallback((e: React.UIEvent<HTMLDivElement>) => {
    const el = e.currentTarget;
    nearBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
  }, []);
  const logCount = st.phase === 'form' ? 0 : st.logs.length;
  React.useEffect(() => {
    const el = logRef.current;
    if (logCount && el && nearBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [logCount]);
  React.useEffect(() => () => abortRef.current?.abort(), []);
  const entry = (step: string, msg: string, err = false): LogEntry => ({
    id: ++seqRef.current,
    ts: new Date().toTimeString().slice(0, 8),
    step,
    msg,
    err,
  });

  const start = async (body: unknown, tok: string | undefined, onDone: () => void) => {
    abortRef.current?.abort();
    const ctrl = new AbortController();
    abortRef.current = ctrl;
    nearBottomRef.current = true;
    setSt({ phase: 'running', pct: 2, stepLbl: 'init', logs: [] });
    let done = false;
    try {
      await A.streamSSE<A.InstallSSEEvent>(
        '/install/execute',
        body,
        {
          schema: InstallSSEEventSchema,
          onEvent: (ev) => {
            const evError = readEventError(ev);
            const hasErr = ev.step === 'error' || Boolean(evError);
            const fin = ev.step === 'done' || ev.installed === true;
            setSt((prev): InstallStreamState => {
              const prevPct = prev.phase === 'form' ? 0 : prev.pct;
              const prevLogs = prev.phase === 'form' ? [] : prev.logs;
              const pct = fin
                ? 100
                : Number.isFinite(ev.percent)
                  ? Math.max(0, Math.min(100, ev.percent))
                  : prevPct;
              const stepLbl = ev.step || 'running';
              const logs = [
                ...prevLogs,
                entry(ev.step || 'progress', evError || ev.message || ev.step, hasErr),
              ];
              if (hasErr) {
                return {
                  phase: 'failed',
                  pct,
                  stepLbl,
                  logs,
                  errMsg: evError || ev.message || 'Installation failed',
                };
              }
              if (prev.phase === 'failed') return { ...prev, pct, stepLbl, logs };
              return { phase: 'running', pct, stepLbl, logs };
            });
            if (!hasErr && fin) {
              done = true;
              onDone();
            }
          },
          onComplete: () => {
            if (!done && !ctrl.signal.aborted)
              setSt(
                (prev): InstallStreamState =>
                  prev.phase === 'running'
                    ? {
                        phase: 'failed',
                        pct: prev.pct,
                        stepLbl: prev.stepLbl,
                        logs: prev.logs,
                        errMsg: 'Installation stream closed before completion.',
                      }
                    : prev,
              );
          },
        },
        ctrl.signal,
        tok ? { 'X-Install-Token': tok } : undefined,
      );
    } catch (er) {
      if (!ctrl.signal.aborted && !done) {
        const msg = er instanceof Error ? er.message : String(er);
        setSt(
          (prev): InstallStreamState => ({
            phase: 'failed',
            pct: prev.phase === 'form' ? 0 : prev.pct,
            stepLbl: prev.phase === 'form' ? 'error' : prev.stepLbl,
            logs: [...(prev.phase === 'form' ? [] : prev.logs), entry('error', msg, true)],
            errMsg: msg,
          }),
        );
      }
    }
  };
  return {
    state: st,
    setForm: () => setSt({ phase: 'form' }),
    logRef,
    onLogScroll,
    start,
  };
}

function SiteAdminStep(p: {
  db: A.CheckDBRequest;
  probe: A.CheckDBResponse;
  token?: string;
  onBack: () => void;
  onDone: (s: SiteSummary) => void;
}) {
  const { t } = useTranslation();
  const vals = useDraft<Record<string, unknown>>(() => ({
    siteName: 'Oh-My-Images',
    siteUrl:
      typeof window !== 'undefined' && window.location.origin
        ? window.location.origin
        : 'http://127.0.0.1:8080',
    siteDescription: '',
    lakehousePath: p.probe.lakehouse_path || '/var/lib/lakehouse',
    adminUsername: 'admin',
    adminEmail: '',
    adminPassword: '',
    adminConfirmPassword: '',
  }));
  const [errs, setErrs] = React.useState<Record<string, string>>({});
  const st = useInstallStream();
  const siteFields: FormFieldSpec[] = [
    {
      name: 'siteName',
      label: t('installer.siteAdmin.siteName'),
      type: 'text',
      id: 'site-name',
      required: true,
    },
    {
      name: 'siteUrl',
      label: t('installer.siteAdmin.siteUrl'),
      type: 'text',
      id: 'site-url',
      required: true,
      placeholder: 'https://img.example.com',
    },
    {
      name: 'siteDescription',
      label: t('installer.siteAdmin.siteDesc'),
      type: 'text',
      id: 'site-desc',
    },
    {
      name: 'lakehousePath',
      label: t('installer.siteAdmin.lakehousePath'),
      type: 'text',
      id: 'lakehouse-path',
      placeholder: '/var/lib/lakehouse',
      mono: true,
    },
  ];
  const adminFields: FormFieldSpec[] = [
    {
      name: 'adminUsername',
      label: t('installer.siteAdmin.adminUsername'),
      type: 'text',
      id: 'admin-username',
      required: true,
      autoComplete: 'username',
    },
    {
      name: 'adminEmail',
      label: t('installer.siteAdmin.adminEmail'),
      type: 'email',
      id: 'admin-email',
      required: true,
      placeholder: 'admin@example.com',
      autoComplete: 'email',
    },
    {
      name: 'adminPassword',
      label: t('installer.siteAdmin.adminPassword'),
      type: 'secret',
      id: 'admin-password',
      required: true,
      autoComplete: 'new-password',
    },
    {
      name: 'adminConfirmPassword',
      label: t('installer.siteAdmin.adminConfirmPassword'),
      type: 'password',
      id: 'admin-confirm-password',
      required: true,
      autoComplete: 'new-password',
    },
  ];

  const runInstall = () => {
    const g = (k: string, trim = true) =>
      trim ? String(vals.v[k] ?? '').trim() : String(vals.v[k] ?? '');
    const v = {
      siteName: g('siteName'),
      siteUrl: g('siteUrl'),
      siteDescription: g('siteDescription'),
      lakehousePath: g('lakehousePath'),
      adminUsername: g('adminUsername'),
      adminEmail: g('adminEmail'),
      adminPassword: g('adminPassword', false),
      adminConfirmPassword: g('adminConfirmPassword', false),
    };
    const e = validateRules([
      ['siteName', !v.siteName, t('installer.siteAdmin.validation.siteNameRequired')],
      ['siteUrl', !isSafeHttpUrl(v.siteUrl), t('installer.siteAdmin.validation.siteUrlInvalid')],
      [
        'adminUsername',
        v.adminUsername.length < 3 ||
          v.adminUsername.length > 64 ||
          !/^[a-zA-Z0-9_-]+$/.test(v.adminUsername),
        t('installer.siteAdmin.validation.usernameMin'),
      ],
      [
        'adminEmail',
        !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(v.adminEmail),
        t('installer.siteAdmin.validation.emailInvalid'),
      ],
      [
        'adminPassword',
        v.adminPassword.length < 8,
        t('installer.siteAdmin.validation.passwordMin'),
      ],
      [
        'adminConfirmPassword',
        v.adminPassword !== v.adminConfirmPassword,
        t('installer.siteAdmin.validation.passwordMismatch'),
      ],
    ]);
    setErrs(e);
    if (Object.keys(e).length) return;
    const tok = p.token?.trim() || undefined;
    const siteUrl = v.siteUrl.replace(/\/+$/, '');
    void st.start(
      {
        install_token: tok,
        db: p.db,
        site: {
          name: v.siteName,
          url: siteUrl,
          description: v.siteDescription || undefined,
          lakehouse_path: v.lakehousePath || undefined,
        },
        admin: { username: v.adminUsername, email: v.adminEmail, password: v.adminPassword },
      },
      tok,
      () =>
        p.onDone({
          siteName: v.siteName,
          siteUrl,
          lakehousePath: v.lakehousePath || '/var/lib/lakehouse',
          adminUsername: v.adminUsername,
          adminEmail: v.adminEmail,
        }),
    );
  };

  const cur = st.state;
  if (cur.phase !== 'form') {
    return (
      <div className="space-y-6">
        <div className="space-y-1">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <K.MorphIcon
                swapped={cur.phase === 'failed'}
                a={<I.Loader2 className="h-4 w-4 animate-spin text-muted-foreground" />}
                b={<I.AlertCircle className="h-4 w-4 text-destructive" />}
              />
              <h2 className="type-heading text-heading-sm">
                {t(
                  cur.phase === 'running'
                    ? 'installer.siteAdmin.installing'
                    : 'installer.siteAdmin.installFailed',
                )}
              </h2>
            </div>
            <K.Badge
              variant={cur.phase === 'failed' ? 'destructive' : 'secondary'}
              className="tabular-nums"
            >
              {cur.pct}%
            </K.Badge>
          </div>
          <p className="font-mono text-xs text-muted-foreground">
            {cur.stepLbl || t('installer.siteAdmin.progressTitle')}
          </p>
        </div>
        <K.Progress
          value={cur.pct}
          indicatorClassName={cur.phase === 'failed' ? 'bg-destructive' : undefined}
        />
        <div className="dark overflow-hidden rounded-md border border-border bg-background text-foreground">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-2 text-xs text-muted-foreground">
            <span className="flex items-center gap-2">
              <I.Terminal className="h-4 w-4" />
              {t('installer.siteAdmin.logConsole')}
            </span>
            <span className="tabular-nums">
              {t('installer.siteAdmin.eventCount', { count: cur.logs.length })}
            </span>
          </div>
          <div
            ref={st.logRef}
            onScroll={st.onLogScroll}
            className="h-64 overflow-y-auto overscroll-contain p-4 font-mono text-xs leading-relaxed"
          >
            {!cur.logs.length ? (
              <p className="text-muted-foreground">{t('installer.siteAdmin.waitingLogs')}</p>
            ) : (
              cur.logs.map((l) => (
                <div
                  key={l.id}
                  className={cn(
                    'flex items-start gap-2',
                    l.err
                      ? 'text-destructive'
                      : l.step === 'done'
                        ? 'text-success'
                        : 'text-foreground',
                  )}
                >
                  <span className="shrink-0 text-muted-foreground tabular-nums">[{l.ts}]</span>
                  <span className="shrink-0 text-muted-foreground">[{l.step}]</span>
                  <span className="break-all">{l.msg}</span>
                </div>
              ))
            )}
          </div>
        </div>
        {cur.phase === 'failed' && (
          <>
            <K.ErrAlert title={t('installer.siteAdmin.installFailed')} msg={cur.errMsg} />
            <StepFooter
              onBack={st.setForm}
              nextBtn={
                <K.Button icon={I.RotateCcw} onClick={runInstall}>
                  {t('common.retry')}
                </K.Button>
              }
            />
          </>
        )}
      </div>
    );
  }

  const onCh = (k: string, v: unknown) => {
    vals.set(k, v);
    setErrs((prev) => ({ ...prev, [k]: '' }));
  };
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        runInstall();
      }}
      className="space-y-6"
      noValidate
    >
      <StepHead icon={I.Settings} title={t('installer.siteAdmin.heading')} />
      <div className="space-y-4">
        <p className="text-sm font-medium text-foreground">
          {t('installer.siteAdmin.siteSection')}
        </p>
        <FormGrid values={vals.v} errors={errs} onChange={onCh} fields={siteFields} />
      </div>
      <div className="space-y-4 border-t border-border pt-6">
        <div className="flex items-center gap-2 text-sm font-medium text-foreground">
          <I.ShieldCheck className="h-4 w-4 text-muted-foreground" />
          <span>{t('installer.siteAdmin.adminSection')}</span>
        </div>
        <FormGrid values={vals.v} errors={errs} onChange={onCh} fields={adminFields} />
      </div>
      <StepFooter
        onBack={p.onBack}
        nextBtn={
          <K.Button type="submit" icon={I.Play} className="min-h-10">
            {t('installer.siteAdmin.startInstall')}
          </K.Button>
        }
      />
    </form>
  );
}

export function InstallerPage() {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [step, setStep] = React.useState<StepNum>(1);
  const [accepted, setAccepted] = React.useState(false);
  const [tokenReqOverride, setTokenReqOverride] = React.useState(false);
  const [token, setToken] = React.useState('');
  const [db, setDb] = React.useState<A.CheckDBRequest>(DEFAULT_DB);
  const [probe, setProbe] = React.useState<A.CheckDBResponse | null>(null);
  const [summary, setSummary] = React.useState<SiteSummary | null>(null);
  const steps: Array<[StepNum, string]> = [
    [1, t('installer.steps.license')],
    [2, t('installer.steps.database')],
    [3, t('installer.steps.siteAdmin')],
    [4, t('installer.steps.complete')],
  ];
  const statusQ = useApiQuery<A.InstallStatusResponse>(['install', 'status'], '/install/status', {
    retry: false,
  });
  const tokenReq = Boolean(statusQ.data?.install_token_required) || tokenReqOverride;
  const alreadyInstalled = Boolean(statusQ.data?.installed);
  React.useEffect(() => {
    if (!alreadyInstalled) return;
    void qc
      .invalidateQueries({ queryKey: CONFIGS_QUERY_KEY })
      .then(() => void navigate('/', { replace: true }));
  }, [alreadyInstalled, qc, navigate]);
  const goTarget = async (target: string) => {
    await qc.invalidateQueries({ queryKey: CONFIGS_QUERY_KEY });
    void navigate(target, { replace: true });
  };

  return (
    <div className="min-h-screen min-h-dvh bg-background pb-[env(safe-area-inset-bottom)] text-foreground">
      <header className="glass-nav sticky top-0 z-40 w-full pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)] pl-[env(safe-area-inset-left)]">
        <div className="mx-auto flex h-14 max-w-[1200px] items-center justify-between gap-2 px-4 sm:px-6">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <K.BrandLogo />
            <div className="flex min-w-0 items-center gap-2">
              <p className="truncate text-body font-medium leading-none tracking-[-0.011em] text-foreground">
                {t('installer.title')}
              </p>
              <span className="hidden shrink-0 font-mono text-xs tabular-nums text-muted-foreground sm:inline">
                / {t('installer.stepOf', { current: step, total: 4 })}
              </span>
            </div>
          </div>
          <div className="gap-bridge-row flex shrink-0 items-center gap-1 sm:gap-2">
            <LangThemeBtns />
          </div>
        </div>
      </header>
      <main className="mx-auto max-w-4xl px-4 py-6 pr-[calc(var(--space-4)+env(safe-area-inset-right))] pl-[calc(var(--space-4)+env(safe-area-inset-left))] sm:px-6 sm:py-8">
        <div className="mb-6 text-center sm:text-left">
          <h1 className="type-heading text-heading-sm">{t('installer.title')}</h1>
        </div>
        <nav aria-label="Installation steps" className="mb-6">
          <ol className="grid grid-cols-2 gap-2 sm:grid-cols-4">
            {steps.map(([num, label]) => (
              <li
                key={num}
                className={cn(
                  'flex items-center gap-2 rounded-md border px-3 py-2 transition-colors',
                  step === num
                    ? 'border-border-strong bg-card'
                    : step > num
                      ? 'border-border bg-subtle'
                      : 'border-border bg-transparent opacity-65',
                )}
              >
                <span
                  className={cn(
                    'flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-xs font-semibold tabular-nums',
                    step > num
                      ? 'bg-success text-success-foreground'
                      : step === num
                        ? 'bg-control-active text-control-active-foreground'
                        : 'border border-border bg-badge-surface text-muted-foreground',
                  )}
                >
                  <K.MorphIcon
                    swapped={step > num}
                    a={<span className="tabular-nums">{num}</span>}
                    b={<I.Check className="h-3 w-3 stroke-[2.5]" />}
                  />
                </span>
                <span className="min-w-0 truncate text-xs font-medium text-muted-foreground sm:text-foreground">
                  {label}
                </span>
              </li>
            ))}
          </ol>
        </nav>
        <K.Card className="p-4 sm:p-6">
          {step === 1 && (
            <div className="space-y-6">
              <StepHead icon={I.FileText} title={t('installer.license.heading')} />
              <div className="h-72 w-full overflow-y-auto overscroll-contain rounded-md border border-border bg-subtle p-4">
                <pre className="whitespace-pre-wrap font-sans text-xs leading-relaxed text-secondary-foreground">
                  {i18n.language === 'zh-CN' ? LICENSE_ZH : LICENSE_EN}
                </pre>
              </div>
              <div className="flex items-start gap-3 pt-1">
                <K.Checkbox
                  id="license-accept"
                  checked={accepted}
                  onCheckedChange={(c) => setAccepted(Boolean(c))}
                  className="mt-1"
                />
                <K.Label htmlFor="license-accept" className="cursor-pointer text-sm leading-snug">
                  {t('installer.license.agreeLabel')}
                </K.Label>
              </div>
              <StepFooter onNext={() => setStep(2)} nextDisabled={!accepted} />
            </div>
          )}
          {step === 2 && (
            <DbStep
              db={db}
              probe={probe}
              tokenReq={tokenReq}
              token={token}
              onToken={setToken}
              onRequireToken={() => setTokenReqOverride(true)}
              onOk={(d, pr) => {
                setDb(d);
                setProbe(pr);
              }}
              onClear={() => setProbe(null)}
              onBack={() => setStep(1)}
              onNext={() => setStep(3)}
            />
          )}
          {step === 3 && probe && (
            <SiteAdminStep
              db={db}
              probe={probe}
              token={token}
              onBack={() => setStep(2)}
              onDone={(s) => {
                setSummary(s);
                setStep(4);
              }}
            />
          )}
          {step === 4 && summary && probe && (
            <div className="space-y-6">
              <div className="flex flex-col items-center space-y-2 pt-2 text-center">
                <I.CheckCircle2 className="h-8 w-8 text-success" />
                <h2 className="type-heading text-heading-sm">{t('installer.complete.heading')}</h2>
              </div>
              <K.DlList
                grid
                rows={[
                  [
                    t('installer.complete.summarySite'),
                    summary.siteName,
                    'font-medium break-words',
                  ],
                  [
                    t('installer.complete.summaryUrl'),
                    summary.siteUrl,
                    'font-mono text-xs tabular-nums break-all',
                  ],
                  [
                    t('installer.complete.summaryAdmin'),
                    `${summary.adminUsername} (${summary.adminEmail})`,
                    'text-xs break-all',
                  ],
                  [
                    t('installer.complete.summaryDb'),
                    `PostgreSQL ${probe.pg_major}`,
                    'font-mono text-xs tabular-nums',
                  ],
                  [
                    t('installer.complete.summaryTiering'),
                    <div key="tiering" className="flex flex-wrap items-center gap-2">
                      <K.Badge variant={probe.ducklake_ready ? 'success' : 'secondary'}>
                        {t(probe.ducklake_ready ? 'common.ready' : 'common.degraded')}
                      </K.Badge>
                      <span className="break-all font-mono text-xs text-muted-foreground">
                        {summary.lakehousePath}
                      </span>
                    </div>,
                  ],
                ]}
              />
              <div className="gap-bridge-col-sm-row flex flex-col justify-center gap-3 pt-2 sm:flex-row">
                <K.Button
                  icon={I.LogIn}
                  className="min-h-10"
                  onClick={() => void goTarget('/login')}
                >
                  {t('installer.complete.goLogin')}
                </K.Button>
                <K.Button
                  variant="outline"
                  icon={I.Home}
                  className="min-h-10"
                  onClick={() => void goTarget('/')}
                >
                  {t('installer.complete.goHome')}
                </K.Button>
              </div>
            </div>
          )}
        </K.Card>
      </main>
    </div>
  );
}
