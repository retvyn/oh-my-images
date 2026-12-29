import { Link } from 'react-router';
import { ResourceDataTable } from '@/components/data-table/ResourceDataTable';
import { type FormFieldSpec, FormGrid } from '@/components/forms';
import { PageHeader } from '@/components/shell/chrome';
import { useEntityModal } from '@/components/shell/hooks';
import { useApiMutation, useOptimisticMutation } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  idempOpt,
  okIcon,
  patchPagedItem,
  stat,
  useAdminT,
  useOptimisticPagedDelete,
} from '@/features/admin/admin-helpers';
import { act, delAct, editAct, fEn, mkCols, str, sub } from '@/features/admin/crud';
import { api } from '@/lib/api';
import type * as T from '@/lib/types';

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
    '/api/v1/admin/notices',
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
          ? api.put(`/api/v1/admin/notices/${editing.id}`, body, idempOpt(idempotencyKey))
          : api.post('/api/v1/admin/notices', body, idempOpt(idempotencyKey)),
      t('common.savedSuccess'),
      mod.close,
      { idempotencyKey: true },
    );
  };

  return (
    <PageHeader title={tx('title')}>
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-card border border-border bg-subtle/60 px-4 py-3 text-xs text-secondary-foreground">
        <span>{tx('boundaryHint')}</span>
        <Link
          to="/admin/notifications-ops"
          className={K.btnClass('outline', 'sm', 'hit-target text-box-trim shrink-0')}
        >
          <I.Send className="h-4 w-4 shrink-0" />
          <span>{t('admin.console.notifOps')}</span>
          <I.ArrowUpRight className="h-3 w-3 shrink-0 opacity-70" />
        </Link>
      </div>
      <ResourceDataTable<T.NoticeItem>
        queryKey={['admin', 'notices']}
        endpoint="/api/v1/admin/notices"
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
        className="w-[calc(100%-1.5rem)] max-w-lg sm:w-[calc(100%-2rem)]"
        title={tx(mod.editing ? 'editNotice' : 'createNotice')}
        busy={m.isPending}
        onSubmit={save}
      >
        <FormGrid idPrefix="ntc-" cols={1} fields={fields} {...mod.draft.bind} />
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
      api.put(`/api/v1/admin/feedbacks/${id}`, { status }, idempOpt(idempotencyKey)),
    update: (prev, { id, status }) =>
      patchPagedItem<T.FeedbackItem>(prev, (it) => it.id === id, { status }),
  });
  const delMut = useOptimisticPagedDelete<T.FeedbackItem>(
    ['admin', 'feedbacks'],
    '/api/v1/admin/feedbacks',
    { successMessage: t('common.deletedSuccess') },
  );
  const C = mkCols<T.FeedbackItem>(t, i18n.language);

  return (
    <PageHeader title={tx('title')}>
      <ResourceDataTable<T.FeedbackItem>
        queryKey={['admin', 'feedbacks']}
        endpoint="/api/v1/admin/feedbacks"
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
