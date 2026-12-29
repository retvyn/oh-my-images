import { useQueryClient } from '@tanstack/react-query';
import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { LoginGateCard, NavViewer } from '@/components/shell/chrome';
import { configsQueryOptions, useConfigs, useCurrentUser } from '@/components/shell/queries';
import { UploadWorkbench } from '@/components/uploader/UploadWorkbench';
import { formatBytes } from '@/lib/format';
import type * as T from '@/lib/types';

export function UploadPage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const { data: configs } = useConfigs();
  const user = useCurrentUser();
  const [photos, setPhotos] = React.useState<T.PhotoItem[]>([]);
  const [viewerIdx, setViewerIdx] = React.useState<number | null>(null);
  if (!user && !configs?.auth?.allow_guest_upload)
    return (
      <LoginGateCard
        asH1
        title={t('uploader.guestDisabledTitle')}
        btnLabel={t('common.login')}
        from="/upload"
      />
    );
  return (
    <div className="mx-auto max-w-4xl space-y-6">
      <div className="flex flex-wrap items-end justify-between gap-3 border-b border-border pb-4">
        <h1 className="type-vercel-heading text-box-trim text-foreground">
          {t('portal.nav.upload')}
        </h1>
        {user?.total_capacity ? (
          <span className="text-box-trim text-xs text-muted-foreground tabular-nums">
            {formatBytes(user.used_capacity ?? 0)} / {formatBytes(user.total_capacity)}
          </span>
        ) : null}
      </div>
      <UploadWorkbench
        onUploaded={(p) => {
          setPhotos((prev) => [p, ...prev.filter((x) => x.id !== p.id)]);
          void qc.invalidateQueries({ queryKey: configsQueryOptions.queryKey });
          void qc.invalidateQueries({ queryKey: ['user', 'photos'] });
        }}
        onSelectPhoto={(p) => {
          const i = photos.findIndex((x) => x.id === p.id);
          if (i >= 0) setViewerIdx(i);
          else {
            setPhotos((prev) => [p, ...prev]);
            setViewerIdx(0);
          }
        }}
      />
      <NavViewer
        photos={photos}
        index={viewerIdx}
        setIndex={setViewerIdx}
        readOnly={!user}
        onDeleted={(id) => {
          setPhotos((p) => p.filter((x) => x.id !== id));
          setViewerIdx(null);
          void qc.invalidateQueries({ queryKey: configsQueryOptions.queryKey });
          void qc.invalidateQueries({ queryKey: ['user', 'photos'] });
        }}
      />
    </div>
  );
}
