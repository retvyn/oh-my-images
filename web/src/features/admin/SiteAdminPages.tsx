import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import { useApiMutation, useOptimisticMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  idempOpt,
  numOr,
  okIcon,
  patchPagedItem,
  stat,
  useAdminT,
  useOptimisticPagedDelete,
} from '@/features/admin/admin-helpers';
import { act, delAct, editAct, fEn, mkCols, pathLink, str, sub, when } from '@/features/admin/crud';
import { api } from '@/lib/api';
import type * as T from '@/lib/types';
import { isSafeHttpUrl } from '@/lib/utils';

const PAGE_TYPE = stat('admin.pagesAdmin.type', 'internal:secondary external:info');
const FB_STAT = stat('', 'pending:warning reviewed:info resolved:success');

type NoticeDraft = {
  title: string;
  content: string;
  is_pinned: boolean;
  is_popup: boolean;
  is_enabled: boolean;
};

const noticeToDraft = (n: T.NoticeItem | null): NoticeDraft => ({
  title: n?.title ?? '',
  content: n?.content ?? '',
  is_pinned: Boolean(n?.is_pinned),
  is_popup: Boolean(n?.is_popup),
  is_enabled: n ? Boolean(n.is_enabled) : true,
});

export function NoticesPage() {
  const { t, tx, i18n } = useAdminT('admin.noticesAdmin');
  const m = useApiMutation(['admin', 'notices'], ['public', 'notices']);
  const delMut = useOptimisticPagedDelete<T.NoticeItem>(
    ['admin', 'notices'],
    '/api/v2/admin/notices',
    { successMessage: t('common.deletedSuccess'), invalidateKeys: [['public', 'notices']] },
  );
  const C = mkCols<T.NoticeItem>(t, i18n.language);
  const mod = useEntityModal<T.NoticeItem, NoticeDraft>(noticeToDraft);

  const fields: FormFieldSpec[] = [
    { name: 'title', label: tx('noticeTitle'), type: 'text', required: true },
    { name: 'content', label: tx('content'), type: 'textarea', required: true },
    { name: 'is_pinned', label: tx('isPinned'), type: 'switch' },
    { name: 'is_popup', label: tx('isPopup'), type: 'switch' },
    { name: 'is_enabled', label: t('common.enabled'), type: 'switch' },
  ];

  const save = () => {
    const f = mod.draft.v;
    const title = str(f.title);
    const content = str(f.content);
    if (!title || !content) return;
    const body = {
      title,
      content,
      is_pinned: Boolean(f.is_pinned),
      is_popup: Boolean(f.is_popup),
      is_enabled: Boolean(f.is_enabled),
    };
    const editing = mod.editing;
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(`/api/v2/admin/notices/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v2/admin/notices', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.NoticeItem>
        queryKey={['admin', 'notices']}
        endpoint="/api/v2/admin/notices"
        getRowId={(r) => r.id}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createNotice')}
          </K.Button>
        }
        columns={[
          C.col('title', tx('noticeTitle'), (n) => sub(n.title, n.content, 'max-w-72')),
          C.custom('flags', tx('isPinned'), (n) => (
            <div className="flex flex-wrap gap-1 text-xs text-muted-foreground">
              {n.is_pinned && (
                <K.Badge variant="info" className="text-box-trim">
                  {tx('isPinned')}
                </K.Badge>
              )}
              {n.is_popup && (
                <K.Badge variant="warning" className="text-box-trim">
                  {tx('isPopup')}
                </K.Badge>
              )}
              {!n.is_pinned && !n.is_popup && '—'}
            </div>
          )),
          C.on(),
          C.dt('created_at'),
          C.acts((n) => [
            editAct(t, () => mod.openFor(n)),
            delAct(t, () => delMut.confirmOne(n.id, tx('deleteConfirm', { title: n.title }))),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="max-w-lg"
        title={tx(mod.editing ? 'editNotice' : 'createNotice')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid idPrefix="ntc-" cols={1} fields={fields} {...mod.draft.bind} />
      </K.Modal>
    </PageHeader>
  );
}

type PageDraft = {
  type: 'internal' | 'external';
  slug: string;
  name: string;
  title: string;
  content: string;
  url: string;
  is_show: boolean;
  show_in_nav: boolean;
  show_in_footer: boolean;
  footer_group: string;
  sort_order: number;
};

const pageToDraft = (pg: T.CustomPageItem | null): PageDraft => ({
  type: pg?.type ?? 'internal',
  slug: pg?.slug ?? '',
  name: pg?.name ?? '',
  title: pg?.title ?? '',
  content: pg?.content ?? '',
  url: pg?.url ?? '',
  is_show: pg ? Boolean(pg.is_show) : true,
  show_in_nav: Boolean(pg?.show_in_nav),
  show_in_footer: pg ? pg.show_in_footer !== false : true,
  footer_group: pg?.footer_group ?? '',
  sort_order: pg?.sort_order ?? 0,
});

export function PagesPage() {
  const { t, tx, i18n } = useAdminT('admin.pagesAdmin');
  const m = useApiMutation(['admin', 'pages'], ['public', 'pages']);
  const delMut = useOptimisticPagedDelete<T.CustomPageItem>(
    ['admin', 'pages'],
    '/api/v2/admin/pages',
    { successMessage: t('common.deletedSuccess'), invalidateKeys: [['public', 'pages']] },
  );
  const C = mkCols<T.CustomPageItem>(t, i18n.language);
  const mod = useEntityModal<T.CustomPageItem, PageDraft>(pageToDraft);
  const f = mod.draft.v;

  const fields: FormFieldSpec[] = [
    { name: 'type', label: tx('type'), type: 'select', map: PAGE_TYPE },
    {
      name: 'slug',
      label: tx('slug'),
      type: 'text',
      required: true,
      placeholder: 'terms',
      mono: true,
    },
    { name: 'name', label: tx('name'), type: 'text', required: true },
    { name: 'title', label: tx('pageTitle'), type: 'text' },
    { name: 'sort_order', label: tx('sortOrder'), type: 'number' },
    { name: 'is_show', label: tx('isShow'), type: 'switch', span: true },
    { name: 'show_in_nav', label: tx('showInNav'), type: 'switch' },
    { name: 'show_in_footer', label: tx('showInFooter'), type: 'switch' },
    ...when<FormFieldSpec>(Boolean(f.show_in_footer), {
      name: 'footer_group',
      label: tx('footerGroup'),
      type: 'text',
      span: true,
    }),
    f.type === 'external'
      ? {
          name: 'url',
          label: tx('externalUrl'),
          type: 'text',
          required: true,
          placeholder: 'https://docs.example.com',
          mono: true,
          span: true,
        }
      : { name: 'content', label: tx('content'), type: 'textarea', span: true },
  ];

  const save = () => {
    const slug = str(f.slug).toLowerCase();
    const name = str(f.name);
    if (!slug || !name) return;
    const type = f.type === 'external' ? 'external' : 'internal';
    const body = {
      type,
      slug,
      name,
      title: str(f.title) || name,
      content: type === 'internal' ? String(f.content ?? '') : '',
      url: type === 'external' ? str(f.url) : '',
      is_show: Boolean(f.is_show),
      show_in_nav: Boolean(f.show_in_nav),
      show_in_footer: Boolean(f.show_in_footer),
      footer_group: f.show_in_footer ? str(f.footer_group) : '',
      sort_order: numOr(f.sort_order, 0),
    };
    const editing = mod.editing;
    m.fire(
      ({ idempotencyKey }) =>
        editing
          ? api.put(`/api/v2/admin/pages/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v2/admin/pages', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.CustomPageItem>
        queryKey={['admin', 'pages']}
        endpoint="/api/v2/admin/pages"
        getRowId={(r) => r.id}
        toolbarActions={
          <K.Button icon={I.Plus} onClick={() => mod.openFor(null)}>
            {tx('createPage')}
          </K.Button>
        }
        columns={[
          C.col('name', tx('name'), (pg) => sub(pg.name, pg.title !== pg.name && pg.title)),
          C.col('slug', tx('slug'), (pg) =>
            pg.type === 'external' && pg.url && isSafeHttpUrl(pg.url) ? (
              <a
                href={pg.url}
                target="_blank"
                rel="noopener noreferrer"
                className="hit-target inline-flex max-w-56 items-center gap-1 truncate font-mono text-xs text-muted-foreground transition-colors hover:text-foreground"
              >
                <span className="truncate">{pg.url}</span>
                <I.ArrowUpRight className="h-3 w-3 shrink-0" />
              </a>
            ) : (
              pathLink(`/p/${pg.slug}`)
            ),
          ),
          C.en('type', PAGE_TYPE, tx('type')),
          C.col('is_show', tx('placement'), (pg) => {
            if (!pg.is_show) {
              return (
                <K.Badge variant="secondary" className="text-box-trim">
                  {t('common.disabled')}
                </K.Badge>
              );
            }
            const inNav = pg.show_in_nav === true;
            const inFooter = pg.show_in_footer !== false;
            if (!inNav && !inFooter) {
              return <span className="text-xs text-muted-foreground">{tx('placeStandalone')}</span>;
            }
            const parts = [
              inNav ? tx('placeNav') : null,
              inFooter
                ? pg.footer_group
                  ? `${tx('placeFooter')} · ${pg.footer_group}`
                  : tx('placeFooter')
                : null,
            ].filter(Boolean);
            return <span className="text-xs text-muted-foreground">{parts.join(' · ')}</span>;
          }),
          C.col('sort_order', tx('sortOrder'), (pg) => (
            <span className="font-mono text-xs tabular-nums text-muted-foreground">
              {pg.sort_order}
            </span>
          )),
          C.acts((pg) => [
            editAct(t, () => mod.openFor(pg)),
            delAct(t, () => delMut.confirmOne(pg.id, tx('deleteConfirm', { name: pg.name }))),
          ]),
        ]}
      />
      <K.Modal
        {...mod.modalProps}
        className="max-w-lg"
        title={tx(mod.editing ? 'editPage' : 'createPage')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid idPrefix="pg-" cols={2} fields={fields} {...mod.draft.bind} />
      </K.Modal>
    </PageHeader>
  );
}

export function FeedbacksPage() {
  const { t, tx, i18n } = useAdminT('admin.feedbacksAdmin');
  const statusMut = useOptimisticMutation<unknown, { id: string; status: T.FeedbackStatus }>({
    queryKey: ['admin', 'feedbacks'],
    idempotencyKey: true,
    successMessage: t('common.savedSuccess'),
    mutationFn: ({ id, status }, { idempotencyKey }) =>
      api.put(`/api/v2/admin/feedbacks/${id}`, { status }, idempOpt(idempotencyKey)),
    update: (prev, { id, status }) =>
      patchPagedItem<T.FeedbackItem>(prev, (it) => it.id === id, { status }),
  });
  const delMut = useOptimisticPagedDelete<T.FeedbackItem>(
    ['admin', 'feedbacks'],
    '/api/v2/admin/feedbacks',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.FeedbackItem>(t, i18n.language);

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.FeedbackItem>
        queryKey={['admin', 'feedbacks']}
        endpoint="/api/v2/admin/feedbacks"
        getRowId={(r) => r.id}
        filters={[fEn('status', t('common.status'), FB_STAT, t)]}
        columns={[
          C.col('contact', tx('contact'), (r) =>
            sub(
              r.contact ? (
                <span className="tabular-nums">{r.contact}</span>
              ) : (
                r.username || t('common.guest')
              ),
              r.username && r.contact && `@${r.username}`,
              'text-xs',
            ),
          ),
          C.col('content', tx('content'), (r) => (
            <p className="max-w-lg whitespace-pre-wrap text-xs">{r.content}</p>
          )),
          C.en('status', FB_STAT),
          C.dt('created_at'),
          C.acts((r) => [
            act(tx('markReviewed'), I.Eye, () =>
              statusMut.mutate({ id: r.id, status: 'reviewed' }),
            ),
            act(tx('markResolved'), okIcon('text-success'), () =>
              statusMut.mutate({ id: r.id, status: 'resolved' }),
            ),
            delAct(t, () => delMut.confirmOne(r.id, tx('deleteConfirm'))),
          ]),
        ]}
      />
    </PageHeader>
  );
}
