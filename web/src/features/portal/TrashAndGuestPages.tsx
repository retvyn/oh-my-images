import { useQuery, useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useParams } from 'react-router';
import { ThumbHashImage } from '@/components/media';
import { PageHeader } from '@/components/shell/chrome';
import { configsQueryOptions, useApiMutation, usePagedList } from '@/components/shell/queries';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { api } from '@/lib/api';
import { formatBytes, formatDateTime } from '@/lib/format';
import { TrashedPhotoListSchema } from '@/lib/schemas';
import type * as T from '@/lib/types';
import { toggleSet } from '@/lib/utils';

const TRASH_KEY = ['user', 'trash'] as const;

export function TrashPage() {
  const { t, i18n } = useTranslation();
  const qc = useQueryClient();
  const list = usePagedList<T.TrashedPhotoItem>(
    TRASH_KEY,
    '/api/v1/user/trash',
    24,
    undefined,
    true,
    TrashedPhotoListSchema,
  );
  const [selected, setSelected] = React.useState<Set<string>>(() => new Set());
  const mut = useApiMutation(TRASH_KEY, ['user', 'photos'], configsQueryOptions.queryKey);

  const items = list.items;
  const ids = Array.from(selected).filter((id) => items.some((p) => p.id === id));

  const onRestore = (targetIds: string[]) => {
    if (!targetIds.length) return;
    mut.fire(
      () => api.post('/api/v1/user/trash/restore', { ids: targetIds }),
      t('trash.restoredSuccess'),
      () => {
        setSelected(new Set());
        void qc.invalidateQueries({ queryKey: TRASH_KEY });
      },
    );
  };

  const onPurge = (targetIds: string[]) => {
    if (!targetIds.length) return;
    if (!window.confirm(t('trash.purgeConfirm', { count: targetIds.length }))) return;
    mut.fire(
      () => api.post('/api/v1/user/trash/purge', { ids: targetIds }),
      t('common.deletedSuccess'),
      () => setSelected(new Set()),
    );
  };

  const onEmpty = () => {
    if (!window.confirm(t('trash.emptyConfirm'))) return;
    mut.fire(
      () => api.delete('/api/v1/user/trash/empty'),
      t('common.deletedSuccess'),
      () => {
        setSelected(new Set());
      },
    );
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title={t('trash.title')}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <Link to="/photos" className={K.btnClass('outline', 'sm')}>
              <I.ArrowLeft className="h-4 w-4" />
              <span>{t('portal.nav.photos')}</span>
            </Link>
            {items.length > 0 && (
              <K.Button
                size="sm"
                variant="destructive"
                icon={I.Trash2}
                loading={mut.isPending}
                onClick={onEmpty}
              >
                {t('trash.emptyBtn')}
              </K.Button>
            )}
          </div>
        }
      />

      {ids.length > 0 && (
        <div className="vercel-card flex flex-wrap items-center justify-between gap-3 rounded-card bg-card px-4 py-3 text-sm">
          <span className="font-medium text-foreground tabular-nums">
            {t('trash.selectedCount', { count: ids.length })}
          </span>
          <div className="gap-bridge-row flex items-center gap-2">
            <K.Button
              size="sm"
              variant="outline"
              icon={I.RotateCcw}
              loading={mut.isPending}
              onClick={() => onRestore(ids)}
            >
              {t('trash.restore')}
            </K.Button>
            <K.Button
              size="sm"
              variant="destructive"
              icon={I.Trash2}
              loading={mut.isPending}
              onClick={() => onPurge(ids)}
            >
              {t('trash.purge')}
            </K.Button>
          </div>
        </div>
      )}

      <K.AsyncBlock
        q={list.query}
        empty={!items.length}
        emptyIcon={I.Trash2}
        emptyTitle={t('trash.emptyTitle')}
      >
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
          {items.map((p) => {
            const checked = selected.has(p.id);
            return (
              <K.Card key={p.id} className="stagger-item overflow-hidden">
                <div className="relative aspect-[4/3] bg-muted">
                  <ThumbHashImage
                    src={`/api/v1/user/trash/${p.id}/preview`}
                    alt={p.original_name || p.short_key}
                    thumbhash={p.thumbhash}
                    className="h-full w-full"
                  />
                  <button
                    type="button"
                    onClick={() => setSelected((prev) => toggleSet(prev, p.id))}
                    className="hit-target absolute top-2 left-2 inline-flex h-8 w-8 items-center justify-center rounded-inset-2 border border-border bg-card/90 text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-card active:scale-[0.98]"
                    aria-label={t('common.selectItem', { item: p.original_name || p.short_key })}
                  >
                    <K.MorphIcon
                      swapped={checked}
                      a={<span className="h-3 w-3 rounded-2xs border border-border-strong" />}
                      b={<I.Check className="h-4 w-4 text-primary" />}
                    />
                  </button>
                </div>
                <div className="space-y-2 p-3 text-xs">
                  <p className="truncate font-medium text-foreground">
                    {p.original_name || p.short_key}
                  </p>
                  <p className="text-muted-foreground tabular-nums">
                    {formatBytes(p.size_bytes)}
                    {p.purge_after
                      ? ` · ${t('trash.expiresAt', { date: formatDateTime(p.purge_after, i18n.language) })}`
                      : ''}
                  </p>
                  <div className="gap-bridge-row flex gap-2 pt-1">
                    <K.Button
                      size="sm"
                      variant="outline"
                      className="flex-1"
                      icon={I.RotateCcw}
                      onClick={() => onRestore([p.id])}
                    >
                      {t('trash.restore')}
                    </K.Button>
                    <K.Button
                      size="sm"
                      variant="ghost"
                      icon={I.Trash2}
                      label={t('trash.purge')}
                      onClick={() => onPurge([p.id])}
                    />
                  </div>
                </div>
              </K.Card>
            );
          })}
        </div>
        {list.totalPages > 1 && (
          <div className="mt-6">
            <K.Pager
              page={list.page}
              total={list.meta.total}
              totalPages={list.totalPages}
              onPage={list.setPage}
            />
          </div>
        )}
      </K.AsyncBlock>
    </div>
  );
}

export function GuestDeletePage() {
  const { t, i18n } = useTranslation();
  const { token = '' } = useParams();
  const [done, setDone] = React.useState(false);
  const mut = useApiMutation();

  const infoQ = useQuery({
    queryKey: ['public', 'guest-delete', token],
    enabled: Boolean(token),
    retry: false,
    queryFn: ({ signal }) =>
      api.get<T.GuestDeletionInfo>(
        `/api/v1/public/guest-deletions/${encodeURIComponent(token)}`,
        undefined,
        { signal },
      ),
  });

  return (
    <div className="mx-auto max-w-md py-12">
      <K.Card className="space-y-5 p-6">
        <div className="flex items-center gap-3">
          <I.Trash2 className="h-5 w-5 text-destructive" />
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            {t('trash.guestDeleteTitle')}
          </h1>
        </div>
        {done ? (
          <div className="space-y-4">
            <p className="text-sm text-success">{t('trash.guestDeleteDone')}</p>
            <Link to="/" className={K.btnClass('outline', 'sm', 'w-full')}>
              {t('common.backToPortal')}
            </Link>
          </div>
        ) : infoQ.isLoading ? (
          <K.Skeleton className="h-40 w-full rounded-lg" />
        ) : infoQ.isError || !infoQ.data ? (
          <p className="text-sm text-destructive">{t('trash.guestTokenInvalid')}</p>
        ) : (
          <div className="space-y-4">
            <img
              src={infoQ.data.thumbnail_url}
              alt={infoQ.data.original_name}
              className="aspect-[16/10] w-full rounded-lg border border-border bg-muted object-cover"
            />
            <div className="space-y-1 text-xs text-muted-foreground">
              <p className="font-medium text-foreground">
                {infoQ.data.original_name || infoQ.data.short_key}
              </p>
              <p className="tabular-nums">{formatDateTime(infoQ.data.created_at, i18n.language)}</p>
            </div>
            <K.Button
              variant="destructive"
              className="w-full"
              icon={I.Trash2}
              loading={mut.isPending}
              onClick={() =>
                mut.fire(
                  () => api.post(`/api/v1/public/guest-deletions/${encodeURIComponent(token)}`),
                  t('common.deletedSuccess'),
                  () => setDone(true),
                )
              }
            >
              {t('trash.confirmPermanentDelete')}
            </K.Button>
          </div>
        )}
      </K.Card>
    </div>
  );
}
