import { useTranslation } from 'react-i18next';
import { isSafeBlockColor } from '@/components/BlockPageRenderer';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import type * as T from '@/lib/types';
import { type AssetPickerTarget, FEATURE_ICONS, GRADIENT_PRESETS } from './helpers';

export function BlockPropertyEditor({
  block: b,
  blockStyle: bStyle,
  schemeOpts,
  updateBlockProps,
  updateBlockStyle,
  setAssetPicker,
  nextUid,
}: {
  block: T.PageBlockItem;
  blockStyle: T.BlockStyleConfig;
  schemeOpts: K.OptInput[];
  updateBlockProps: (id: string, patch: Record<string, unknown>) => void;
  updateBlockStyle: (id: string, stylePatch: Partial<T.BlockStyleConfig>) => void;
  setAssetPicker: (target: AssetPickerTarget) => void;
  nextUid: (prefix: string) => string;
}) {
  const { t } = useTranslation();
  return (
    <div className="mt-3 space-y-3 border-t border-border pt-3">
      <K.Field label={t('studio.blockScheme')}>
        <K.SelectField
          value={typeof b.props.schemeIndex === 'number' ? String(b.props.schemeIndex) : '-1'}
          onChange={(v) =>
            updateBlockProps(b.id, {
              schemeIndex: v === '-1' ? undefined : Number(v),
            })
          }
          options={schemeOpts}
        />
      </K.Field>

      {/* Per-Block Modular Style & Visibility Controls */}
      <div className="space-y-3 border-t border-border pt-3">
        <p className="text-xs font-semibold text-foreground">{t('studio.blockStyleTitle')}</p>
        <K.Field label={t('studio.bgMode')}>
          <K.SelectField
            value={bStyle.bgMode ?? 'default'}
            onChange={(v) =>
              updateBlockStyle(b.id, {
                bgMode: v as T.BlockStyleConfig['bgMode'],
              })
            }
            options={[
              ['default', t('studio.bgModeDefault')],
              ['color', t('studio.bgModeColor')],
              ['gradient', t('studio.bgModeGradient')],
              ['image', t('studio.bgModeImage')],
            ]}
          />
        </K.Field>

        {bStyle.bgMode === 'color' && (
          <div className="space-y-1">
            <span className="block text-xs text-muted-foreground">{t('studio.bgColor')}</span>
            <div className="flex items-center gap-2 rounded-md border border-border bg-background px-2 py-1">
              <input
                type="color"
                aria-label={t('studio.bgColor')}
                value={
                  isSafeBlockColor(bStyle.bgColor) && /^#[0-9a-f]{6}$/i.test(bStyle.bgColor)
                    ? bStyle.bgColor
                    : '#f8fafc'
                }
                onChange={(e) => updateBlockStyle(b.id, { bgColor: e.target.value })}
                className="h-5 w-5 shrink-0 cursor-pointer border-0 bg-transparent p-0"
              />
              <input
                type="text"
                value={bStyle.bgColor ?? ''}
                placeholder="#f8fafc"
                onChange={(e) => updateBlockStyle(b.id, { bgColor: e.target.value })}
                className="w-full min-w-0 bg-transparent font-mono text-xs text-foreground focus:outline-none"
              />
            </div>
          </div>
        )}

        {bStyle.bgMode === 'gradient' && (
          <div className="space-y-2">
            <div className="gap-bridge-row flex flex-wrap gap-1">
              {GRADIENT_PRESETS.map((gp) => (
                <button
                  key={gp.id}
                  type="button"
                  onClick={() => updateBlockStyle(b.id, { bgGradient: gp.value })}
                  className="hit-target text-box-trim inline-flex items-center gap-1 rounded-inset-2 border border-border bg-subtle px-2 py-1 text-xs text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98]"
                >
                  <span
                    className="h-3 w-3 rounded-full border border-border"
                    style={{ backgroundImage: gp.value }}
                  />
                  <span>{t(gp.labelKey)}</span>
                </button>
              ))}
            </div>
            <K.TextField
              label={t('studio.bgGradient')}
              placeholder="linear-gradient(135deg, #e0f2fe 0%, #ecfeff 100%)"
              value={bStyle.bgGradient ?? ''}
              onValue={(v) => updateBlockStyle(b.id, { bgGradient: v })}
            />
          </div>
        )}

        {bStyle.bgMode === 'image' && (
          <div className="flex items-end gap-2">
            <div className="min-w-0 flex-1">
              <K.TextField
                label={t('studio.bgImageUrl')}
                value={bStyle.bgImage ?? ''}
                onValue={(v) => updateBlockStyle(b.id, { bgImage: v })}
              />
            </div>
            <K.Button
              size="icon-sm"
              variant="outline"
              icon={I.ImagePlus}
              label={t('studio.pickAsset')}
              onClick={() => setAssetPicker({ kind: 'block_style_image', blockId: b.id })}
            />
          </div>
        )}

        <div className="grid grid-cols-2 gap-2">
          <K.Field label={t('studio.containerWidth')}>
            <K.SelectField
              value={bStyle.containerWidth ?? 'wide'}
              onChange={(v) =>
                updateBlockStyle(b.id, {
                  containerWidth: v as T.BlockStyleConfig['containerWidth'],
                })
              }
              options={[
                ['narrow', t('studio.optWidthNarrow')],
                ['standard', t('studio.optWidthStandard')],
                ['wide', t('studio.optWidthWide')],
                ['full', t('studio.optWidthFull')],
              ]}
            />
          </K.Field>
          <K.Field label={t('studio.paddingY')}>
            <K.SelectField
              value={bStyle.paddingY ?? 'md'}
              onChange={(v) =>
                updateBlockStyle(b.id, {
                  paddingY: v as T.BlockStyleConfig['paddingY'],
                })
              }
              options={[
                ['none', t('studio.optNone')],
                ['sm', t('studio.optSmall')],
                ['md', t('studio.optStandard')],
                ['lg', t('studio.optLarge')],
              ]}
            />
          </K.Field>
        </div>

        <div className="grid grid-cols-2 gap-3 pt-1 text-xs text-foreground">
          <div className="flex items-center justify-between gap-2 py-1">
            <span className="truncate">{t('studio.hideOnDesktop')}</span>
            <K.Switch
              aria-label={t('studio.hideOnDesktop')}
              checked={Boolean(bStyle.hideOnDesktop)}
              onCheckedChange={(v) => updateBlockStyle(b.id, { hideOnDesktop: v })}
            />
          </div>
          <div className="flex items-center justify-between gap-2 py-1">
            <span className="truncate">{t('studio.hideOnMobile')}</span>
            <K.Switch
              aria-label={t('studio.hideOnMobile')}
              checked={Boolean(bStyle.hideOnMobile)}
              onCheckedChange={(v) => updateBlockStyle(b.id, { hideOnMobile: v })}
            />
          </div>
        </div>
      </div>

      {'title' in b.props && (
        <K.TextField
          label={t('common.title')}
          value={String(b.props.title ?? '')}
          onValue={(v) => updateBlockProps(b.id, { title: v })}
        />
      )}
      {'subtitle' in b.props && (
        <K.TextField
          label={t('studio.subtitle')}
          value={String(b.props.subtitle ?? '')}
          onValue={(v) => updateBlockProps(b.id, { subtitle: v })}
        />
      )}
      {'text' in b.props && (
        <K.TextField
          label={t('studio.text')}
          value={String(b.props.text ?? '')}
          onValue={(v) => updateBlockProps(b.id, { text: v })}
        />
      )}
      {'body' in b.props && (
        <K.TextField
          label={t('studio.body')}
          multiline
          rows={3}
          value={String(b.props.body ?? '')}
          onValue={(v) => updateBlockProps(b.id, { body: v })}
        />
      )}
      {'markdown' in b.props && (
        <K.TextField
          label="Markdown"
          multiline
          rows={4}
          value={String(b.props.markdown ?? '')}
          onValue={(v) => updateBlockProps(b.id, { markdown: v })}
        />
      )}
      {b.type === 'carousel' && (
        <div className="flex items-center justify-between text-xs text-foreground">
          <span>{t('studio.carouselAutoplay')}</span>
          <K.Switch
            checked={b.props.autoplay !== false}
            onCheckedChange={(v) => updateBlockProps(b.id, { autoplay: v })}
          />
        </div>
      )}
      {b.type === 'hero' && (
        <>
          <K.Field label={t('studio.layout')}>
            <K.SelectField
              value={String(b.props.layout ?? 'centered')}
              onChange={(v) => updateBlockProps(b.id, { layout: v })}
              options={[
                ['centered', t('studio.optCentered')],
                ['split', t('studio.optSplit')],
                ['aurora', 'Aurora'],
              ]}
            />
          </K.Field>
          <div className="flex items-center justify-between text-xs text-foreground">
            <span>{t('studio.showUploadCard')}</span>
            <K.Switch
              checked={b.props.showUploadCard !== false}
              onCheckedChange={(v) => updateBlockProps(b.id, { showUploadCard: v })}
            />
          </div>
          <div className="flex items-end gap-2">
            <div className="min-w-0 flex-1">
              <K.TextField
                label={t('studio.imageUrl')}
                value={String(b.props.backgroundUrl ?? '')}
                onValue={(v) => updateBlockProps(b.id, { backgroundUrl: v })}
              />
            </div>
            <K.Button
              size="icon-sm"
              variant="outline"
              icon={I.ImagePlus}
              label={t('studio.pickAsset')}
              onClick={() =>
                setAssetPicker({
                  kind: 'block_prop',
                  blockId: b.id,
                  propKey: 'backgroundUrl',
                })
              }
            />
          </div>
        </>
      )}
      {b.type === 'media_text' && (
        <div className="flex items-end gap-2">
          <div className="min-w-0 flex-1">
            <K.TextField
              label={t('studio.imageUrl')}
              value={String(b.props.imageUrl ?? '')}
              onValue={(v) => updateBlockProps(b.id, { imageUrl: v })}
            />
          </div>
          <K.Button
            size="icon-sm"
            variant="outline"
            icon={I.ImagePlus}
            label={t('studio.pickAsset')}
            onClick={() =>
              setAssetPicker({
                kind: 'block_prop',
                blockId: b.id,
                propKey: 'imageUrl',
              })
            }
          />
        </div>
      )}
      {'limit' in b.props && (
        <K.TextField
          label={t('studio.itemsLimit')}
          value={String(b.props.limit ?? 8)}
          onValue={(v) =>
            updateBlockProps(b.id, {
              limit: Math.max(1, Math.min(24, Number(v) || 8)),
            })
          }
        />
      )}
      {b.type === 'spacer' && (
        <K.Field label={t('studio.density')}>
          <K.SelectField
            value={String(b.props.size ?? 'md')}
            onChange={(v) => updateBlockProps(b.id, { size: v })}
            options={[
              ['sm', t('studio.optSmall')],
              ['md', t('studio.optStandard')],
              ['lg', t('studio.optLarge')],
            ]}
          />
        </K.Field>
      )}
      {'buttonLabel' in b.props && (
        <K.TextField
          label={t('studio.buttonLabel')}
          value={String(b.props.buttonLabel ?? '')}
          onValue={(v) => updateBlockProps(b.id, { buttonLabel: v })}
        />
      )}
      {'buttonHref' in b.props && (
        <K.TextField
          label={t('studio.buttonHref')}
          value={String(b.props.buttonHref ?? '')}
          onValue={(v) => updateBlockProps(b.id, { buttonHref: v })}
        />
      )}

      {/* Features Cards List Editor */}
      {b.type === 'features' && (
        <div className="space-y-2 border-t border-border pt-2">
          <div className="divide-y divide-border">
            {(
              (b.props.items as Array<{
                id?: string;
                icon?: string;
                title?: string;
                desc?: string;
              }>) ?? []
            ).map((it, fi) => (
              <div
                key={it.id ?? `${b.id}-feat-${it.icon ?? ''}-${it.title ?? ''}`}
                className="space-y-2 py-3 first:pt-1 last:pb-1"
              >
                <div className="flex items-center gap-2">
                  <K.SelectField
                    value={it.icon ?? 'sparkles'}
                    onChange={(v) => {
                      const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
                      arr[fi] = {
                        ...arr[fi],
                        id: it.id ?? nextUid('ft'),
                        icon: v,
                      };
                      updateBlockProps(b.id, { items: arr });
                    }}
                    options={FEATURE_ICONS}
                    className="h-8 w-28 text-xs"
                  />
                  <K.Input
                    value={it.title ?? ''}
                    placeholder={t('common.title')}
                    onChange={(e) => {
                      const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
                      arr[fi] = {
                        ...arr[fi],
                        id: it.id ?? nextUid('ft'),
                        title: e.target.value,
                      };
                      updateBlockProps(b.id, { items: arr });
                    }}
                    className="h-8 flex-1 text-xs"
                  />
                  <K.Button
                    size="icon-sm"
                    variant="ghost"
                    icon={I.Trash2}
                    label={t('common.delete')}
                    onClick={() => {
                      const arr = ((b.props.items as Array<Record<string, string>>) ?? []).filter(
                        (_, i) => i !== fi,
                      );
                      updateBlockProps(b.id, { items: arr });
                    }}
                  />
                </div>
                <K.Input
                  value={it.desc ?? ''}
                  placeholder={t('common.description')}
                  onChange={(e) => {
                    const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
                    arr[fi] = {
                      ...arr[fi],
                      id: it.id ?? nextUid('ft'),
                      desc: e.target.value,
                    };
                    updateBlockProps(b.id, { items: arr });
                  }}
                  className="h-8 text-xs"
                />
              </div>
            ))}
          </div>
          <K.Button
            size="sm"
            variant="outline"
            icon={I.Plus}
            className="w-full"
            onClick={() => {
              const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
              arr.push({
                id: nextUid('ft'),
                icon: 'sparkles',
                title: t('studio.defaults.newFeatureTitle'),
                desc: t('studio.defaults.newFeatureDesc'),
              });
              updateBlockProps(b.id, { items: arr });
            }}
          >
            {t('studio.addFeatureItem')}
          </K.Button>
        </div>
      )}

      {/* FAQ List Editor */}
      {b.type === 'faq' && (
        <div className="space-y-2 border-t border-border pt-2">
          <div className="divide-y divide-border">
            {(
              (b.props.items as Array<{
                id?: string;
                q?: string;
                a?: string;
              }>) ?? []
            ).map((it, qi) => (
              <div
                key={it.id ?? `${b.id}-faq-${it.q ?? ''}`}
                className="space-y-2 py-3 first:pt-1 last:pb-1"
              >
                <div className="flex items-center gap-2">
                  <K.Input
                    value={it.q ?? ''}
                    placeholder={t('studio.faqQuestion')}
                    onChange={(e) => {
                      const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
                      arr[qi] = {
                        ...arr[qi],
                        id: it.id ?? nextUid('fq'),
                        q: e.target.value,
                      };
                      updateBlockProps(b.id, { items: arr });
                    }}
                    className="h-8 flex-1 text-xs"
                  />
                  <K.Button
                    size="icon-sm"
                    variant="ghost"
                    icon={I.Trash2}
                    label={t('common.delete')}
                    onClick={() => {
                      const arr = ((b.props.items as Array<Record<string, string>>) ?? []).filter(
                        (_, i) => i !== qi,
                      );
                      updateBlockProps(b.id, { items: arr });
                    }}
                  />
                </div>
                <K.Input
                  value={it.a ?? ''}
                  placeholder={t('studio.faqAnswer')}
                  onChange={(e) => {
                    const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
                    arr[qi] = {
                      ...arr[qi],
                      id: it.id ?? nextUid('fq'),
                      a: e.target.value,
                    };
                    updateBlockProps(b.id, { items: arr });
                  }}
                  className="h-8 text-xs"
                />
              </div>
            ))}
          </div>
          <K.Button
            size="sm"
            variant="outline"
            icon={I.Plus}
            className="w-full"
            onClick={() => {
              const arr = [...((b.props.items as Array<Record<string, string>>) ?? [])];
              arr.push({
                id: nextUid('fq'),
                q: t('studio.defaults.newFaqQ'),
                a: t('studio.defaults.newFaqA'),
              });
              updateBlockProps(b.id, { items: arr });
            }}
          >
            {t('studio.addFaqItem')}
          </K.Button>
        </div>
      )}
    </div>
  );
}
