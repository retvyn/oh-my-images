import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { QrCodeCanvas } from '@/components/qr/QrCodeCanvas';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { Repeater } from '@/features/admin/crud';
import type * as T from '@/lib/types';
import { isSafeUrl } from '@/lib/utils';

type LayoutMode = 'compact' | 'columns';
type QrMode = 'none' | 'auto_site' | 'custom_image';

function normalizeFooter(
  raw?: T.FooterConfig | null,
): Required<
  Pick<
    T.FooterConfig,
    | 'description'
    | 'columns'
    | 'contact_title'
    | 'contacts'
    | 'qr_image_url'
    | 'qr_target_url'
    | 'qr_title'
    | 'qr_subtitle'
  >
> & { layout: LayoutMode; qr_mode: QrMode } {
  const f = raw ?? {};
  const layout: LayoutMode = f.layout === 'compact' ? 'compact' : 'columns';
  const qr_mode: QrMode =
    f.qr_mode === 'none' || f.qr_mode === 'custom_image' ? f.qr_mode : 'auto_site';
  return {
    layout,
    description: f.description ?? '',
    columns: Array.isArray(f.columns) ? f.columns.slice(0, 4) : [],
    contact_title: f.contact_title ?? '',
    contacts: Array.isArray(f.contacts) ? f.contacts.slice(0, 6) : [],
    qr_mode,
    qr_image_url: f.qr_image_url ?? '',
    qr_target_url: f.qr_target_url ?? '',
    qr_title: f.qr_title ?? '',
    qr_subtitle: f.qr_subtitle ?? '',
  };
}

function buildPresetFooter(isZh: boolean): T.FooterConfig {
  if (isZh) {
    return {
      layout: 'columns',
      description:
        '提供专业、高速、稳定的图片托管与外链分享服务，支持 JPG / PNG / GIF / WebP / AVIF 等多种格式，为博客、电商、论坛与创作者提供可靠的云端图片存储方案。',
      columns: [
        {
          title: '产品服务',
          links: [
            { label: '立即上传', href: '/upload' },
            { label: '价格方案', href: '/pricing' },
            { label: '我的相册', href: '/albums' },
            { label: '我的分享', href: '/shares' },
            { label: 'API 接口', href: '/settings/tokens' },
          ],
        },
        {
          title: '帮助中心',
          links: [
            { label: '图片广场', href: '/explore' },
            { label: '我的图片', href: '/photos' },
            { label: '工单支持', href: '/user/tickets' },
          ],
        },
        {
          title: '关于我们',
          links: [],
        },
      ],
      contact_title: '联系我们',
      contacts: [
        { icon: 'qq', label: 'QQ 客服', value: '100000', href: '' },
        { icon: 'wechat', label: '微信客服', value: 'omi_support', href: '' },
        {
          icon: 'mail',
          label: '邮箱咨询',
          value: 'support@example.com',
          href: 'mailto:support@example.com',
        },
      ],
      qr_mode: 'auto_site',
      qr_image_url: '',
      qr_target_url: '',
      qr_title: '扫码访问本站',
      qr_subtitle: '',
    };
  }
  return {
    layout: 'columns',
    description:
      'Self-hosted image archive and direct-link delivery supporting JPEG, PNG, GIF, WebP, and AVIF.',
    columns: [
      {
        title: 'Products',
        links: [
          { label: 'Upload', href: '/upload' },
          { label: 'Pricing', href: '/pricing' },
          { label: 'Albums', href: '/albums' },
          { label: 'Shares', href: '/shares' },
          { label: 'API Tokens', href: '/settings/tokens' },
        ],
      },
      {
        title: 'Support',
        links: [
          { label: 'Explore', href: '/explore' },
          { label: 'My Photos', href: '/photos' },
          { label: 'Tickets', href: '/user/tickets' },
        ],
      },
      {
        title: 'About',
        links: [],
      },
    ],
    contact_title: 'Contact Us',
    contacts: [
      {
        icon: 'mail',
        label: 'Email',
        value: 'support@example.com',
        href: 'mailto:support@example.com',
      },
      { icon: 'message', label: 'Support', value: 'Open Ticket', href: '/user/tickets' },
    ],
    qr_mode: 'auto_site',
    qr_image_url: '',
    qr_target_url: '',
    qr_title: 'Scan to Visit',
    qr_subtitle: '',
  };
}

export function FooterDesignerPanel(p: {
  value?: T.FooterConfig;
  siteUrl?: string;
  hideTitle?: boolean;
  onChange: (next: T.FooterConfig) => void;
}) {
  const { t, i18n } = useTranslation();
  const tx = (k: string) => t(`admin.settingsAdmin.${k}`);
  const fc = React.useMemo(() => normalizeFooter(p.value), [p.value]);
  const patch = (u: Partial<T.FooterConfig>) => p.onChange({ ...fc, ...u });

  const contactIconOpts: K.OptInput[] = [
    ['qq', tx('footerIconQq')],
    ['wechat', tx('footerIconWechat')],
    ['mail', tx('footerIconMail')],
    ['phone', tx('footerIconPhone')],
    ['globe', tx('footerIconGlobe')],
    ['message', tx('footerIconMessage')],
  ];

  const qrPreviewUrl =
    fc.qr_target_url.trim() ||
    p.siteUrl?.trim() ||
    (typeof window !== 'undefined' ? window.location.origin : 'https://example.com');

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        {!p.hideTitle && (
          <h3 className="text-sm font-medium text-foreground text-box-trim">
            {tx('footerSectionTitle')}
          </h3>
        )}
        <div className="gap-bridge-row flex flex-wrap items-center gap-2">
          <K.SegSwitch<LayoutMode>
            aria-label={tx('footerLayout')}
            value={fc.layout}
            onChange={(layout) => patch({ layout })}
            className="max-w-full overflow-x-auto"
            items={[
              ['compact', tx('footerLayoutCompact')],
              ['columns', tx('footerLayoutColumns')],
            ]}
          />
          <K.Button
            type="button"
            variant="outline"
            size="sm"
            icon={I.LayoutGrid}
            onClick={() => p.onChange(buildPresetFooter(i18n.language.startsWith('zh')))}
          >
            {tx('footerApplyPreset')}
          </K.Button>
        </div>
      </div>

      {fc.layout === 'columns' && (
        <div className="space-y-5">
          <K.TextField
            id="set-footer-desc"
            label={tx('footerDesc')}
            multiline
            rows={3}
            maxLength={400}
            value={fc.description}
            onValue={(description) => patch({ description })}
          />

          <Repeater<T.FooterColumn>
            label={tx('footerColumnsTitle')}
            add={tx('footerAddColumn')}
            addCls="hit-target px-2 text-xs text-box-trim"
            hideAddAtMax
            max={4}
            items={fc.columns}
            set={(columns) => patch({ columns })}
            blank={{ title: '', links: [{ label: '', href: '/' }] }}
            className="space-y-3 border-t border-border pt-4"
            listCls={
              fc.columns.length > 0 ? 'divide-y divide-border border-t border-border' : undefined
            }
            rowCls="stagger-item space-y-2 py-3 first:pt-3 last:pb-0"
            delCls="hit-target shrink-0 text-destructive"
            customDelete
            row={(col, patchCol, delBtn) => (
              <>
                <div className="flex items-center gap-2">
                  <K.Input
                    value={col.title}
                    maxLength={60}
                    placeholder={tx('footerColumnTitlePlaceholder')}
                    onChange={(e) => patchCol({ title: e.target.value })}
                    className="min-w-0 font-medium"
                  />
                  {delBtn}
                </div>
                <Repeater<T.FooterLinkItem>
                  add={tx('footerAddLink')}
                  addVariant="ghost"
                  addCls="hit-target px-2 text-xs text-box-trim"
                  addPosition="footer"
                  hideAddAtMax
                  max={10}
                  items={col.links ?? []}
                  set={(links) => patchCol({ links })}
                  blank={{ label: '', href: '/' }}
                  rowCls="grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] sm:items-center"
                  delIcon={I.X}
                  delCls="hit-target shrink-0 justify-self-end sm:justify-self-auto"
                  row={(lnk, patchLnk) => (
                    <>
                      <K.Input
                        value={lnk.label}
                        maxLength={60}
                        placeholder={tx('footerLinkLabelPlaceholder')}
                        onChange={(e) => patchLnk({ label: e.target.value })}
                        className="min-w-0 text-xs"
                      />
                      <K.Input
                        value={lnk.href ?? ''}
                        maxLength={512}
                        placeholder="/upload"
                        onChange={(e) => patchLnk({ href: e.target.value })}
                        className="min-w-0 font-mono text-xs"
                      />
                    </>
                  )}
                />
              </>
            )}
          />

          <Repeater<T.FooterContactItem>
            label={tx('footerContactSection')}
            add={tx('footerAddContact')}
            addCls="hit-target px-2 text-xs text-box-trim"
            hideAddAtMax
            max={6}
            items={fc.contacts}
            set={(contacts) => patch({ contacts })}
            blank={{ icon: 'mail', label: '', value: '', href: '' }}
            className="space-y-3 border-t border-border pt-4"
            listCls={fc.contacts.length > 0 ? 'space-y-2' : undefined}
            rowCls="grid grid-cols-1 gap-2 sm:grid-cols-[6rem_minmax(0,1fr)_minmax(0,1fr)_minmax(0,1fr)_auto] sm:items-center"
            delIcon={I.X}
            delCls="hit-target shrink-0 justify-self-end sm:justify-self-auto"
            head={
              <K.TextField
                id="set-footer-contact-title"
                label={tx('footerContactTitle')}
                maxLength={60}
                placeholder={t('portal.footer.contactTitle')}
                value={fc.contact_title}
                onValue={(contact_title) => patch({ contact_title })}
              />
            }
            row={(c, patchItem) => (
              <>
                <K.SelectField
                  value={c.icon || 'message'}
                  onChange={(icon) => patchItem({ icon })}
                  options={contactIconOpts}
                  aria-label={tx('footerContactLabel')}
                  className="min-w-0"
                />
                <K.Input
                  value={c.label}
                  maxLength={40}
                  placeholder={tx('footerContactLabel')}
                  onChange={(e) => patchItem({ label: e.target.value })}
                  className="min-w-0 text-xs"
                />
                <K.Input
                  value={c.value}
                  maxLength={120}
                  placeholder={tx('footerContactValue')}
                  onChange={(e) => patchItem({ value: e.target.value })}
                  className="min-w-0 text-xs"
                />
                <K.Input
                  value={c.href ?? ''}
                  maxLength={512}
                  placeholder={tx('footerContactHref')}
                  onChange={(e) => patchItem({ href: e.target.value })}
                  className="min-w-0 font-mono text-xs"
                />
              </>
            )}
          />

          <div className="space-y-4 border-t border-border pt-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <span className="text-xs font-medium text-foreground text-box-trim">
                {tx('footerQrSection')}
              </span>
              <K.SegSwitch<QrMode>
                aria-label={tx('footerQrMode')}
                value={fc.qr_mode}
                onChange={(qr_mode) => patch({ qr_mode })}
                className="max-w-full overflow-x-auto"
                items={[
                  ['none', tx('footerQrNone')],
                  ['auto_site', tx('footerQrAuto')],
                  ['custom_image', tx('footerQrCustom')],
                ]}
              />
            </div>
            {fc.qr_mode !== 'none' && (
              <div className="grid grid-cols-1 items-start gap-4 sm:grid-cols-[minmax(0,1fr)_auto]">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  {fc.qr_mode === 'auto_site' ? (
                    <K.TextField
                      id="set-footer-qr-target"
                      label={tx('footerQrTargetUrl')}
                      maxLength={130}
                      placeholder={p.siteUrl || 'https://img.example.com'}
                      fieldClassName="sm:col-span-2"
                      className="font-mono text-xs"
                      value={fc.qr_target_url}
                      onValue={(qr_target_url) => patch({ qr_target_url })}
                    />
                  ) : (
                    <K.TextField
                      id="set-footer-qr-image"
                      label={tx('footerQrImageUrl')}
                      maxLength={512}
                      placeholder="https://..."
                      fieldClassName="sm:col-span-2"
                      className="font-mono text-xs"
                      value={fc.qr_image_url}
                      onValue={(qr_image_url) => patch({ qr_image_url })}
                    />
                  )}
                  <K.TextField
                    id="set-footer-qr-title"
                    label={tx('footerQrTitle')}
                    maxLength={60}
                    placeholder={t('portal.footer.qrDefaultTitle')}
                    value={fc.qr_title}
                    onValue={(qr_title) => patch({ qr_title })}
                  />
                  <K.TextField
                    id="set-footer-qr-subtitle"
                    label={tx('footerQrSubtitle')}
                    maxLength={80}
                    value={fc.qr_subtitle}
                    onValue={(qr_subtitle) => patch({ qr_subtitle })}
                  />
                </div>
                <div className="flex flex-col items-center gap-2 rounded-inset-1 border border-border bg-background p-3 text-center">
                  {fc.qr_mode === 'auto_site' ? (
                    <QrCodeCanvas
                      value={qrPreviewUrl}
                      className="block h-20 w-20 rounded-inset-2"
                    />
                  ) : isSafeUrl(fc.qr_image_url) ? (
                    <img
                      src={fc.qr_image_url}
                      alt=""
                      width={80}
                      height={80}
                      loading="lazy"
                      decoding="async"
                      className="block h-20 w-20 rounded-inset-2 object-contain"
                    />
                  ) : (
                    <div className="flex h-20 w-20 items-center justify-center rounded-inset-2 border border-dashed border-border text-muted-foreground">
                      <I.Image className="h-5 w-5" />
                    </div>
                  )}
                  <span className="text-eyebrow text-muted-foreground text-box-trim">
                    {fc.qr_title || t('portal.footer.qrDefaultTitle')}
                  </span>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
