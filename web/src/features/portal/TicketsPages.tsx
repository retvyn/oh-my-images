import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useParams } from 'react-router';
import { FormDialog, type FormFieldSpec } from '@/components/forms';
import { PageHeader } from '@/components/shell/chrome';
import { useDraft } from '@/components/shell/hooks';
import { useApiMutation, useApiQuery, useSelectList } from '@/components/shell/queries';
import { enumBadge, TICKET_STATUS } from '@/components/shell/status';
import { TicketMessages, TicketReplyForm } from '@/components/support-blocks';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { formatDateTime } from '@/lib/format';
import type * as T from '@/lib/types';
import { dtCell, scopeT } from './user-helpers';

export function TicketsPage() {
  const { t, i18n } = useTranslation();
  const tx = scopeT(t, 'tickets');
  const m = useApiMutation(['user', 'tickets']);
  const [open, setOpen] = React.useState(false);
  const form = useDraft({ subject: '', content: '' });
  const q = useSelectList<T.TicketItem>(['user', 'tickets'], '/api/v1/user/tickets', true, 50);
  const makeCreateBtn = (variant: K.ButtonVariant = 'default') => (
    <K.Button
      variant={variant}
      size="sm"
      icon={I.Plus}
      className="min-h-10 sm:min-h-8"
      onClick={() => setOpen(true)}
    >
      {tx('createBtn')}
    </K.Button>
  );
  const ticketFields: FormFieldSpec[] = [
    {
      name: 'subject',
      label: tx('subject'),
      type: 'text',
      id: 'tk-subject',
      required: true,
    },
    {
      name: 'content',
      label: tx('content'),
      type: 'textarea',
      id: 'tk-content',
      required: true,
      rows: 5,
    },
  ];
  return (
    <div className="space-y-6">
      <PageHeader title={tx('title')} actions={makeCreateBtn()} />
      <K.DataCardTable
        q={q}
        rows={q.data ?? []}
        rowKey={(tk) => tk.id}
        empty={tx('noTickets')}
        emptyIcon={I.Ticket}
        emptyAction={makeCreateBtn('neutral')}
        headers={[
          tx('issueNo'),
          tx('subject'),
          t('common.status'),
          t('common.createdAt'),
          [t('common.actions'), 'w-28 text-right'],
        ]}
        cells={(tk) => [
          [tk.issue_no, 'font-mono text-xs font-medium tabular-nums'],
          <Link
            key="s"
            to={`/user/tickets/${tk.issue_no}`}
            className="font-medium underline-offset-4 hover:underline"
          >
            {tk.subject}
          </Link>,
          enumBadge(TICKET_STATUS, tk.status, t, 'open'),
          dtCell(tk.created_at, i18n.language),
          [
            <Link
              key="a"
              to={`/user/tickets/${tk.issue_no}`}
              className={K.btnClass('ghost', 'sm', 'min-h-10 sm:min-h-8')}
            >
              <I.MessageSquare className="h-4 w-4 shrink-0" />
              {t('common.view')}
            </Link>,
            'text-right',
          ],
        ]}
      />
      <FormDialog
        open={open}
        onOpenChange={setOpen}
        className="w-[calc(100%-1.5rem)] max-w-lg"
        title={tx('createBtn')}
        busy={m.isPending}
        disabled={!form.v.subject.trim() || !form.v.content.trim()}
        submitLabel={t('common.submit')}
        {...form.bind}
        fields={ticketFields}
        onSubmit={() => {
          if (!form.v.subject.trim() || !form.v.content.trim()) return;
          m.fire(
            () =>
              api.post('/api/v1/user/tickets', {
                subject: form.v.subject.trim(),
                content: form.v.content.trim(),
              }),
            t('common.savedSuccess'),
            () => {
              setOpen(false);
              form.reset();
            },
          );
        }}
      />
    </div>
  );
}

export function TicketDetailPage() {
  const { t, i18n } = useTranslation();
  const tx = scopeT(t, 'tickets');
  const { issueNo } = useParams<{ issueNo: string }>();
  const m = useApiMutation(['user', 'ticket', issueNo], ['user', 'tickets']);
  const [reply, setReply] = React.useState('');
  const q = useApiQuery<T.TicketItem>(
    ['user', 'ticket', issueNo],
    `/api/v1/user/tickets/${issueNo}`,
    { enabled: Boolean(issueNo) },
  );
  if (q.isLoading) return <K.Skeleton className="h-72 w-full rounded-card" />;
  if (q.isError || !q.data)
    return <K.ErrAlert title={t('common.loadError')} msg={q.error?.message} />;
  const tk = q.data;
  return (
    <div className="mx-auto max-w-3xl space-y-5">
      <div className="gap-bridge-row flex flex-wrap items-center justify-between gap-3">
        <Link to="/user/tickets" className={K.btnClass('ghost', 'sm', 'min-h-10 sm:min-h-8')}>
          <I.ArrowLeft className="h-4 w-4 shrink-0" />
          {tx('title')}
        </Link>
        {tk.status !== 'closed' && (
          <K.Button
            variant="outline"
            size="sm"
            icon={I.CheckCircle2}
            loading={m.isPending}
            className="min-h-10 sm:min-h-8"
            onClick={() =>
              issueNo &&
              m.confirm(
                tx('closeConfirm'),
                () => api.put(`/api/v1/user/tickets/${issueNo}/close`),
                t('common.savedSuccess'),
              )
            }
          >
            {tx('closeTicket')}
          </K.Button>
        )}
      </div>
      <K.Box
        title={
          <span className="type-vercel-heading-sm text-box-trim break-words text-foreground">
            {tk.subject}
          </span>
        }
        desc={K.mono(tk.issue_no)}
        right={enumBadge(TICKET_STATUS, tk.status, t, 'open')}
        bodyCls="space-y-2"
      >
        <p className="whitespace-pre-wrap text-sm leading-relaxed">{tk.content}</p>
        <p className="text-xs text-muted-foreground tabular-nums">
          {formatDateTime(tk.created_at, i18n.language)}
        </p>
      </K.Box>
      <TicketMessages ticket={tk} />
      {tk.status !== 'closed' && (
        <K.Card className="p-4">
          <TicketReplyForm
            value={reply}
            onChange={setReply}
            busy={m.isPending}
            rows={4}
            onSubmit={() => {
              if (!issueNo) return;
              m.fire(
                () => api.post(`/api/v1/user/tickets/${issueNo}/reply`, { content: reply.trim() }),
                false,
                () => setReply(''),
              );
            }}
          />
        </K.Card>
      )}
    </div>
  );
}
