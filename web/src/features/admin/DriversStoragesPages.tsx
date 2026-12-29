import { useQuery } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import type { FormFieldSpec } from '@/components/forms';
import { PageHeader } from '@/components/shell/chrome';
import { useApiMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  act,
  delAct,
  editAct,
  mkCols,
  ProviderSchemaModal,
  type Rec,
  str,
  useProviderSchemaModal,
} from '@/features/admin/crud';
import { api, type DriverCategory, type ProviderSchema, type SchemaField } from '@/lib/api';
import { type DriverSchemasCatalog, extractDriverSchemas } from '@/lib/driver-i18n';
import { DriverCatalogSchema, ProviderSchemaListSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';
import { resolveAbsoluteUrl } from '@/lib/utils';

const filterHandleField = (f: SchemaField, vals: Rec): boolean => {
  if (!f.name.startsWith('watermark_') || f.name === 'watermark_type') return true;
  const wm = String(vals.watermark_type ?? 'none');
  if (wm === 'text') return f.name !== 'watermark_image_base64';
  if (wm === 'image') return f.name !== 'watermark_text' && f.name !== 'watermark_font_size';
  return false;
};

export interface DriverCategoryPageProps {
  category: DriverCategory;
  titleKey: string;
  supportsTestSend?: 'mail' | 'sms';
}

type DriverDraft = {
  name: string;
  provider: string;
  is_enabled: boolean;
  is_default: boolean;
};

export function DriverCategoryPage({
  category,
  titleKey,
  supportsTestSend,
}: DriverCategoryPageProps) {
  const { t, i18n } = useTranslation();
  const dx = (k: string) => t(`admin.driversPage.${k}`);
  const m = useApiMutation(['admin', 'drivers', category]);
  const discMut = useApiMutation();
  const C = mkCols<T.AdminDriver>(t, i18n.language);
  const [isPayment, isScan] = [category === 'payment', category === 'scan'];
  const [testTarget, setTestTarget] = React.useState<T.AdminDriver | null>(null);
  const [testTo, setTestTo] = React.useState('');

  const sq = useQuery<DriverSchemasCatalog, Error, ProviderSchema[]>({
    queryKey: ['admin', 'schemas', 'drivers'],
    staleTime: Number.POSITIVE_INFINITY,
    queryFn: ({ signal }) =>
      api.get<DriverSchemasCatalog>('/api/v1/admin/schemas/drivers', undefined, {
        signal,
        schema: DriverCatalogSchema,
      }),
    select: (raw) => extractDriverSchemas(raw, category),
  });

  const sm = useProviderSchemaModal<T.AdminDriver, DriverDraft>({
    rawSchemas: sq.data,
    scope: category,
    t,
    language: i18n.language,
    initForm: (d, first) => ({
      name: d?.name ?? '',
      provider: d?.provider ?? first ?? '',
      is_enabled: d ? Boolean(d.is_enabled) : true,
      is_default: isScan ? false : Boolean(d?.is_default),
    }),
  });

  const webhookUrl = (d: T.AdminDriver) =>
    resolveAbsoluteUrl(d.webhook_url || `/api/v1/payments/notify/${d.id}`);
  const returnUrl = (d: T.AdminDriver) =>
    resolveAbsoluteUrl(d.return_url || `/api/v1/payments/return/${d.id}`);

  const onDiscover = (vals: Rec) => {
    const discovery_url = String(vals.discovery_url ?? '').trim();
    if (!discovery_url) {
      K.toast({
        variant: 'destructive',
        title: dx('discoverFailed'),
        description: dx('discoverUrlRequired'),
      });
      return;
    }
    discMut.fire(
      () =>
        api.post<T.OIDCDiscoveryResult>('/api/v1/admin/drivers/oauth/discover', {
          discovery_url,
        }),
      false,
      (d) => {
        const scopes = Array.isArray(d.scopes)
          ? d.scopes
          : typeof d.scopes === 'string' && d.scopes.trim()
            ? d.scopes.split(/[\s,]+/).filter(Boolean)
            : vals.scopes;
        sm.replaceDraftOpts({
          ...vals,
          discovery_url,
          auth_url: d.auth_url || vals.auth_url,
          token_url: d.token_url || vals.token_url,
          userinfo_url: d.userinfo_url || vals.userinfo_url,
          scopes,
          pkce: d.pkce !== undefined ? Boolean(d.pkce) : vals.pkce,
        });
        K.toast({
          variant: 'success',
          title: dx('discoverSuccess'),
          description: d.issuer || d.auth_url,
        });
      },
    );
  };

  const handleSave = (options: Rec) => {
    const name = str(sm.form.name);
    if (!name) {
      K.toast({ variant: 'destructive', title: t('common.required') });
      return;
    }
    return sm.save(m, '/api/v1/admin/drivers', {
      category,
      provider: sm.effectiveProvider,
      name,
      is_enabled: Boolean(sm.form.is_enabled),
      is_default: isScan ? false : Boolean(sm.form.is_default),
      options,
    });
  };

  const fields: FormFieldSpec[] = [
    { name: 'name', label: dx('name'), type: 'text', id: 'drv-name', required: true },
    {
      name: 'provider',
      label: dx('provider'),
      type: 'select',
      disabled: Boolean(sm.editing),
      options: sm.providerOptions,
    },
    { name: 'is_enabled', label: dx('isEnabled'), type: 'switch', id: 'drv-enabled' },
    ...(!isScan
      ? [{ name: 'is_default', label: dx('isDefault'), type: 'switch' as const, id: 'drv-default' }]
      : []),
  ];

  return (
    <PageHeader title={t(titleKey)}>
      <ResourceDataTable<T.AdminDriver>
        queryKey={['admin', 'drivers', category]}
        endpoint={`/api/v1/admin/drivers?category=${category}`}
        getRowId={(r) => r.id}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => sm.openModal(null)}>
            {dx('createDriver')}
          </K.Button>
        }
        columns={[
          C.col('name', dx('name'), (r) => (
            <div className="flex items-center gap-2">
              <span className="font-medium">{r.name}</span>
              {!isScan && r.is_default && (
                <K.Badge variant="secondary" className="text-box-trim">
                  {t('common.default')}
                </K.Badge>
              )}
            </div>
          )),
          C.col('provider', dx('provider'), (r) => (
            <K.Badge variant="outline" className="text-xs text-box-trim">
              {sm.schemas.find((sc) => sc.provider === r.provider)?.label || r.provider}
            </K.Badge>
          )),
          ...(isPayment
            ? [
                C.custom('webhook', 'Webhook', (r) => {
                  const u = webhookUrl(r);
                  return (
                    <div className="flex items-center gap-2">
                      <code className="max-w-52 truncate font-mono text-xs tabular-nums text-muted-foreground">
                        {u}
                      </code>
                      <K.CopyButton
                        value={u}
                        iconClassName="h-3 w-3"
                        label={t('common.copy')}
                        className="hit-target shrink-0"
                      />
                    </div>
                  );
                }),
              ]
            : []),
          C.on(),
          C.dt('created_at'),
          C.acts((r) => [
            ...(!isScan && !r.is_default
              ? [
                  act(dx('setDefault'), I.Star, () =>
                    m.fire(
                      () =>
                        api.put(`/api/v1/admin/drivers/${r.id}`, {
                          name: r.name,
                          is_enabled: true,
                          is_default: true,
                        }),
                      t('common.savedSuccess'),
                    ),
                  ),
                ]
              : []),
            ...(supportsTestSend
              ? [
                  act(dx('testSend'), I.Send, () => {
                    setTestTo('');
                    setTestTarget(r);
                  }),
                ]
              : []),
            editAct(t, () => sm.openModal(r)),
            delAct(t, () =>
              m.del(
                `/api/v1/admin/drivers/${r.id}`,
                t('admin.driversPage.deleteConfirm', { name: r.name }),
              ),
            ),
          ]),
        ]}
      />
      <ProviderSchemaModal
        {...sm.modalProps}
        title={dx(sm.editing ? 'editDriver' : 'createDriver')}
        fields={fields}
        filterField={category === 'handle' ? filterHandleField : undefined}
        isSubmitting={m.isPending}
        onSubmit={handleSave}
        top={
          isPayment &&
          sm.editing && (
            <div className="space-y-3 rounded-card border border-border bg-subtle p-4">
              {(
                [
                  ['webhookUrl', webhookUrl(sm.editing)],
                  ['returnUrl', returnUrl(sm.editing)],
                ] as const
              ).map(([k, u]) => (
                <div key={k} className="space-y-2">
                  <span className="block text-xs font-medium text-foreground text-box-trim">
                    {t(`admin.paymentAdmin.${k}`)}
                  </span>
                  <K.CopyInput value={u} />
                </div>
              ))}
            </div>
          )
        }
        extraActions={
          category === 'oauth' && sm.selected?.fields.some((f) => f.name === 'discovery_url')
            ? (gv) => (
                <K.Button
                  variant="secondary"
                  icon={I.Radar}
                  loading={discMut.isPending}
                  disabled={m.isPending}
                  className="hit-target text-box-trim"
                  onClick={() => onDiscover(gv())}
                >
                  {dx(discMut.isPending ? 'discovering' : 'discoverOidc')}
                </K.Button>
              )
            : undefined
        }
      />
      {supportsTestSend && (
        <K.Modal
          {...K.bindOpen(testTarget, setTestTarget)}
          className="w-[calc(100%-1.5rem)] max-w-md sm:w-[calc(100%-2rem)]"
          title={`${dx('testSend')} — ${testTarget?.name ?? ''}`}
          submitLabel={dx('testSend')}
          busy={m.isPending}
          disabled={!testTo.trim()}
          onSubmit={() => {
            if (!testTarget || !testTo.trim()) return;
            const target = testTarget;
            const dest = testTo.trim();
            m.fire(
              () => api.post(`/api/v1/admin/drivers/${target.id}/test`, { target: dest, to: dest }),
              dx('testSuccess'),
              () => {
                setTestTarget(null);
                setTestTo('');
              },
            );
          }}
        >
          <K.TextField
            id="drv-test-target"
            label={dx(supportsTestSend === 'mail' ? 'testTargetEmail' : 'testTargetPhone')}
            type={supportsTestSend === 'mail' ? 'email' : 'tel'}
            required
            value={testTo}
            onValue={setTestTo}
            placeholder={t(
              supportsTestSend === 'mail' ? 'auth.emailPlaceholder' : 'auth.phonePlaceholder',
            )}
          />
        </K.Modal>
      )}
    </PageHeader>
  );
}

const DEF_RULE = '{Y}/{m}/{d}/{uniqid}.{ext}';

type StorageDraft = {
  name: string;
  intro: string;
  prefix: string;
  provider: string;
  naming_rule: string;
  enable_thumbnail: boolean;
  is_enabled: boolean;
};

export function StoragesPage() {
  const { t, i18n } = useTranslation();
  const sx = (k: string) => t(`admin.storagesPage.${k}`);
  const m = useApiMutation(['admin', 'storages']);
  const testMut = useApiMutation();
  const C = mkCols<T.AdminStorage>(t, i18n.language);

  const sq = useQuery<ProviderSchema[], Error>({
    queryKey: ['admin', 'schemas', 'storages'],
    staleTime: Number.POSITIVE_INFINITY,
    queryFn: ({ signal }) =>
      api.get<ProviderSchema[]>('/api/v1/admin/schemas/storages', undefined, {
        signal,
        schema: ProviderSchemaListSchema,
      }),
  });

  const sm = useProviderSchemaModal<T.AdminStorage, StorageDraft>({
    rawSchemas: sq.data,
    scope: 'storage',
    t,
    language: i18n.language,
    defaultProvider: 'local',
    initForm: (st, first) => ({
      name: st?.name ?? '',
      intro: st?.intro ?? '',
      prefix: st?.prefix ?? '',
      provider: st?.provider ?? (first || 'local'),
      naming_rule: st?.naming_rule || DEF_RULE,
      enable_thumbnail: st ? Boolean(st.enable_thumbnail) : true,
      is_enabled: st ? Boolean(st.is_enabled) : true,
    }),
  });

  const testConn = (body?: Rec, st?: T.AdminStorage) =>
    testMut.fire(
      () =>
        st
          ? api.post(`/api/v1/admin/storages/${st.id}/test`)
          : api.post('/api/v1/admin/storages/test', {
              id: sm.editing?.id,
              provider: sm.effectiveProvider,
              options: body,
            }),
      sx('testPassed'),
    );

  const handleSave = (options: Rec) => {
    const [name, prefix] = [str(sm.form.name), str(sm.form.prefix)];
    if (!name || !prefix) {
      K.toast({ variant: 'destructive', title: t('common.required') });
      return;
    }
    return sm.save(m, '/api/v1/admin/storages', {
      name,
      intro: str(sm.form.intro),
      prefix,
      provider: sm.effectiveProvider,
      naming_rule: str(sm.form.naming_rule) || DEF_RULE,
      enable_thumbnail: Boolean(sm.form.enable_thumbnail),
      is_enabled: Boolean(sm.form.is_enabled),
      options,
    });
  };

  const fields: FormFieldSpec[] = [
    { name: 'name', label: sx('name'), type: 'text', required: true },
    {
      name: 'prefix',
      label: sx('prefix'),
      type: 'text',
      required: true,
      placeholder: 'local-default',
      mono: true,
    },
    { name: 'intro', label: t('common.description'), type: 'text', span: true },
    {
      name: 'provider',
      label: sx('provider'),
      type: 'select',
      disabled: Boolean(sm.editing),
      options: sm.providerOptions,
    },
    { name: 'naming_rule', label: sx('namingRule'), type: 'text', mono: true },
    { name: 'enable_thumbnail', label: sx('enableThumbnail'), type: 'switch' },
    { name: 'is_enabled', label: sx('isEnabled'), type: 'switch' },
  ];

  return (
    <PageHeader title={sx('title')}>
      <K.AlertBox variant="info" icon={I.Info} className="mb-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span>{sx('boundaryHint')}</span>
          <div className="flex items-center gap-3">
            <Link
              to="/admin/settings/storage"
              className="font-medium text-foreground underline underline-offset-4"
            >
              {t('admin.settingsAdmin.tabStorage')}
            </Link>
            <Link
              to="/admin/delivery-ops"
              className="font-medium text-foreground underline underline-offset-4"
            >
              {t('admin.console.deliveryOps')}
            </Link>
          </div>
        </div>
      </K.AlertBox>
      <ResourceDataTable<T.AdminStorage>
        queryKey={['admin', 'storages']}
        endpoint="/api/v1/admin/storages"
        getRowId={(r) => r.id}
        exportResourceType="storages"
        filters={[
          {
            key: 'provider',
            label: sx('provider'),
            type: 'select',
            options: sm.schemas.map((sc) => ({ label: sc.label, value: sc.provider })),
          },
        ]}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => sm.openModal(null)}>
            {sx('createStorage')}
          </K.Button>
        }
        columns={[
          C.sub('name', sx('name'), 'intro'),
          C.col('provider', sx('provider'), (r) => (
            <K.Badge variant="outline" className="font-mono uppercase text-box-trim">
              {r.provider}
            </K.Badge>
          )),
          C.mono('prefix', sx('prefix'), 'text-muted-foreground'),
          C.mono('naming_rule', sx('namingRule'), 'text-muted-foreground'),
          C.on(),
          C.dt('created_at'),
          C.acts((r) => [
            act(sx('testConnection'), I.PlugZap, () => testConn(undefined, r)),
            editAct(t, () => sm.openModal(r)),
            delAct(t, () =>
              m.del(
                `/api/v1/admin/storages/${r.id}`,
                t('admin.storagesPage.deleteConfirm', { name: r.name }),
              ),
            ),
          ]),
        ]}
      />
      <ProviderSchemaModal
        {...sm.modalProps}
        title={sx(sm.editing ? 'editStorage' : 'createStorage')}
        idPrefix="st-"
        fields={fields}
        schemaHeading={sm.selected ? `${sx('providerConfig')}: ${sm.selected.label}` : undefined}
        isSubmitting={m.isPending}
        onSubmit={handleSave}
        extraActions={(gv) => (
          <K.Button
            variant="secondary"
            icon={I.PlugZap}
            loading={testMut.isPending}
            disabled={m.isPending}
            className="hit-target text-box-trim"
            onClick={() => testConn(gv())}
          >
            {sx(testMut.isPending ? 'testing' : 'testConnection')}
          </K.Button>
        )}
      />
    </PageHeader>
  );
}
