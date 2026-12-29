import * as React from 'react';
import { useTranslation } from 'react-i18next';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import { setOverlayOpen } from '@/lib/android-bridge';

type Mime = 'image/png' | 'image/webp' | 'image/jpeg';
const RATIOS = { free: 0, '1:1': 1, '16:9': 16 / 9, '4:3': 4 / 3, '3:2': 3 / 2 } as const;
type Aspect = keyof typeof RATIOS;
const ASPECTS: readonly Aspect[] = ['free', '1:1', '16:9', '4:3', '3:2'];
const EXT: Record<Mime, string> = { 'image/png': 'png', 'image/webp': 'webp', 'image/jpeg': 'jpg' };
const MIMES: ReadonlyArray<K.OptInput<Mime>> = [
  ['image/png', 'PNG (Alpha)'],
  ['image/webp', 'WebP (Alpha)'],
  ['image/jpeg', 'JPEG'],
];
type EditorState = {
  rot: number;
  fh: boolean;
  fv: boolean;
  aspect: Aspect;
  crop: { x: number; y: number; w: number; h: number };
  mime: Mime;
};
function initialMime(type: string): Mime {
  if (type === 'image/webp') return 'image/webp';
  if (type === 'image/jpeg' || type === 'image/jpg') return 'image/jpeg';
  return 'image/png';
}
const CROP = [
  ['x', 'cropX', 0, 90],
  ['y', 'cropY', 0, 90],
  ['w', 'cropWidth', 10, 100],
  ['h', 'cropHeight', 10, 100],
] as const;
const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

async function decodeFullSource(
  file: File,
): Promise<{ source: CanvasImageSource; width: number; height: number; close: () => void }> {
  if (typeof createImageBitmap === 'function') {
    const bmp = await createImageBitmap(file);
    return { source: bmp, width: bmp.width, height: bmp.height, close: () => bmp.close() };
  }
  const url = URL.createObjectURL(file);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error('Failed to decode image'));
      el.src = url;
    });
    return {
      source: img,
      width: img.naturalWidth,
      height: img.naturalHeight,
      close: () => URL.revokeObjectURL(url),
    };
  } catch (err) {
    URL.revokeObjectURL(url);
    throw err;
  }
}

export function ImageEditorDialog(p: {
  file: File;
  onClose: () => void;
  onApply: (f: File) => void;
}) {
  const { t } = useTranslation();
  const et = (k: string) => t(`uploader.editor.${k}`);
  const [previewUrl, setPreviewUrl] = React.useState('');
  const [dims, setDims] = React.useState<{ w: number; h: number } | null>(null);
  const [saving, setSaving] = React.useState(false);
  const [containerW, setContainerW] = React.useState(440);
  const stageMeasureRef = React.useRef<HTMLDivElement>(null);
  const previewBoxRef = React.useRef<HTMLDivElement>(null);
  const cropDragRef = React.useRef<{
    pointerId: number;
    mode: 'move' | 'resize';
    startX: number;
    startY: number;
    startCrop: EditorState['crop'];
  } | null>(null);
  const [ed, setEd] = React.useState<EditorState>(() => ({
    rot: 0,
    fh: false,
    fv: false,
    aspect: 'free',
    crop: { x: 0, y: 0, w: 100, h: 100 },
    mime: initialMime(p.file.type),
  }));
  const set = (u: Partial<typeof ed>) => setEd((s) => ({ ...s, ...u }));

  React.useEffect(() => {
    setOverlayOpen(true);
    return () => {
      setOverlayOpen(false);
    };
  }, []);

  React.useEffect(() => {
    const el = stageMeasureRef.current;
    if (!el) return;
    const sync = () => {
      const w = el.getBoundingClientRect().width || el.clientWidth;
      if (w > 0) setContainerW(Math.max(160, Math.min(Math.floor(w), 440)));
    };
    sync();
    if (typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(sync);
      ro.observe(el);
      return () => ro.disconnect();
    }
    window.addEventListener('resize', sync, { passive: true });
    return () => window.removeEventListener('resize', sync);
  }, []);

  React.useEffect(() => {
    const url = URL.createObjectURL(p.file);
    setPreviewUrl(url);
    return () => URL.revokeObjectURL(url);
  }, [p.file]);

  const swap = ed.rot % 180 !== 0;
  const nw = dims?.w ?? 0;
  const nh = dims?.h ?? 0;
  const [W, H] = !dims ? [0, 0] : swap ? [nh, nw] : [nw, nh];
  const maxPreviewW = Math.min(containerW, 440);
  const previewScale = W && H ? Math.min(maxPreviewW / W, 288 / H, 1) : 1;
  const boxW = Math.max(1, Math.round(W * previewScale));
  const boxH = Math.max(1, Math.round(H * previewScale));

  const apply = async () => {
    if (!W || !H) return;
    setSaving(true);
    let decoded: Awaited<ReturnType<typeof decodeFullSource>> | null = null;
    try {
      await new Promise<void>((r) => window.requestAnimationFrame(() => r()));
      decoded = await decodeFullSource(p.file);
      const [srcW, srcH] = [decoded.width, decoded.height];
      const [rotW, rotH] = swap ? [srcH, srcW] : [srcW, srcH];
      const sx = Math.round((ed.crop.x / 100) * rotW);
      const sy = Math.round((ed.crop.y / 100) * rotH);
      const cw = clamp(Math.round((ed.crop.w / 100) * rotW), 1, rotW - sx);
      const ch = clamp(Math.round((ed.crop.h / 100) * rotH), 1, rotH - sy);
      const out = document.createElement('canvas');
      out.width = cw;
      out.height = ch;
      const ctx = out.getContext('2d');
      if (!ctx) throw new Error('Canvas 2D context is unavailable');
      ctx.translate(rotW / 2 - sx, rotH / 2 - sy);
      ctx.rotate((ed.rot * Math.PI) / 180);
      ctx.scale(ed.fh ? -1 : 1, ed.fv ? -1 : 1);
      ctx.drawImage(decoded.source, -srcW / 2, -srcH / 2, srcW, srcH);
      const blob = await new Promise<Blob | null>((r) =>
        out.toBlob(r, ed.mime, ed.mime === 'image/jpeg' ? 0.92 : 0.95),
      );
      if (!blob) throw new Error('Failed to encode image');
      p.onApply(
        new File([blob], `${p.file.name.replace(/\.[^.]+$/, '') || 'image'}.${EXT[ed.mime]}`, {
          type: ed.mime,
          lastModified: Date.now(),
        }),
      );
      p.onClose();
    } catch (err) {
      K.showErrorToast(t('common.operationFailed'), err);
    } finally {
      decoded?.close();
      setSaving(false);
    }
  };
  const setCrop = (u: Partial<typeof ed.crop>) =>
    setEd((s) => {
      const m = { ...s.crop, ...u };
      const [w, h] = [clamp(m.w, 10, 100), clamp(m.h, 10, 100)];
      return { ...s, crop: { x: clamp(m.x, 0, 100 - w), y: clamp(m.y, 0, 100 - h), w, h } };
    });
  const setAspect = (aspect: Aspect) => {
    const [r, tgt] = [W / (H || 1), RATIOS[aspect]];
    const [w, h] =
      !tgt || !W ? [100, 100] : r > tgt ? [(tgt / r) * 100, 100] : [100, (r / tgt) * 100];
    const [cw, ch] = [clamp(Math.round(w), 10, 100), clamp(Math.round(h), 10, 100)];
    set({
      aspect,
      crop: { x: Math.round((100 - cw) / 2), y: Math.round((100 - ch) / 2), w: cw, h: ch },
    });
  };
  const resetCrop = () =>
    set({
      aspect: 'free',
      crop: { x: 0, y: 0, w: 100, h: 100 },
    });
  const isDefaultCrop =
    ed.crop.x === 0 &&
    ed.crop.y === 0 &&
    ed.crop.w === 100 &&
    ed.crop.h === 100 &&
    ed.aspect === 'free';

  const startCropDrag = (e: React.PointerEvent<HTMLElement>, mode: 'move' | 'resize') => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    e.stopPropagation();
    cropDragRef.current = {
      pointerId: e.pointerId,
      mode,
      startX: e.clientX,
      startY: e.clientY,
      startCrop: { ...ed.crop },
    };
    previewBoxRef.current?.setPointerCapture?.(e.pointerId);
  };
  const onPreviewPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = cropDragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const rect = previewBoxRef.current?.getBoundingClientRect();
    const spanW = rect && rect.width > 0 ? rect.width : boxW;
    const spanH = rect && rect.height > 0 ? rect.height : boxH;
    if (spanW <= 0 || spanH <= 0) return;
    const dxPct = Math.round(((e.clientX - drag.startX) / spanW) * 100);
    const dyPct = Math.round(((e.clientY - drag.startY) / spanH) * 100);
    if (drag.mode === 'move') {
      setCrop({ x: drag.startCrop.x + dxPct, y: drag.startCrop.y + dyPct });
    } else {
      const maxW = 100 - drag.startCrop.x;
      const maxH = 100 - drag.startCrop.y;
      setCrop({
        w: clamp(drag.startCrop.w + dxPct, 10, maxW),
        h: clamp(drag.startCrop.h + dyPct, 10, maxH),
      });
    }
  };
  const endCropDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    if (cropDragRef.current?.pointerId === e.pointerId) {
      cropDragRef.current = null;
    }
  };

  return (
    <K.Modal
      open
      onOpenChange={(o) => !o && p.onClose()}
      className="max-w-2xl"
      icon={I.Crop}
      title={et('title')}
      busy={saving}
      disabled={!dims}
      submitLabel={et('apply')}
      onSubmit={() => void apply()}
    >
      <div className="space-y-2">
        <div className="dark flex min-h-64 items-center justify-center overflow-hidden rounded-md border border-border bg-background p-4 sm:p-6">
          <div ref={stageMeasureRef} className="flex w-full items-center justify-center">
            {previewUrl && (
              <div
                ref={previewBoxRef}
                onPointerMove={onPreviewPointerMove}
                onPointerUp={endCropDrag}
                onPointerCancel={endCropDrag}
                className="relative touch-none overflow-hidden select-none"
                style={dims ? { width: boxW, height: boxH } : undefined}
              >
                <img
                  src={previewUrl}
                  alt={p.file.name}
                  decoding="async"
                  draggable={false}
                  onLoad={(e) =>
                    setDims({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })
                  }
                  style={
                    dims
                      ? {
                          width: nw * previewScale,
                          height: nh * previewScale,
                          transform: `translate3d(-50%, -50%, 0) rotate(${ed.rot}deg) scale(${ed.fh ? -1 : 1}, ${ed.fv ? -1 : 1})`,
                        }
                      : undefined
                  }
                  className={
                    dims
                      ? 'pointer-events-none absolute left-1/2 top-1/2 max-w-none select-none'
                      : 'max-h-72 max-w-full opacity-0'
                  }
                />
                {dims && (
                  <>
                    {ed.crop.w * ed.crop.h < 10000 && (
                      <div
                        aria-hidden="true"
                        className="pointer-events-none absolute inset-0 bg-overlay"
                        style={{
                          clipPath: `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${ed.crop.x}% ${ed.crop.y}%, ${ed.crop.x + ed.crop.w}% ${ed.crop.y}%, ${ed.crop.x + ed.crop.w}% ${ed.crop.y + ed.crop.h}%, ${ed.crop.x}% ${ed.crop.y + ed.crop.h}%, ${ed.crop.x}% ${ed.crop.y}%)`,
                        }}
                      />
                    )}
                    <div
                      data-crop-region="true"
                      onPointerDown={(e) => startCropDrag(e, 'move')}
                      className="absolute cursor-move touch-none border border-foreground"
                      style={{
                        left: `${ed.crop.x}%`,
                        top: `${ed.crop.y}%`,
                        width: `${ed.crop.w}%`,
                        height: `${ed.crop.h}%`,
                      }}
                    >
                      <button
                        type="button"
                        data-crop-handle="se"
                        aria-label={`${et('cropWidth')} / ${et('cropHeight')}`}
                        onPointerDown={(e) => startCropDrag(e, 'resize')}
                        className="absolute right-0 bottom-0 h-5 w-5 cursor-nwse-resize touch-none border-t border-l border-border bg-card/90"
                      />
                    </div>
                  </>
                )}
              </div>
            )}
          </div>
        </div>
        <p className="text-center text-xs text-muted-foreground">{et('dragCropHint')}</p>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 gap-bridge-row">
          <K.Button
            variant="outline"
            size="sm"
            icon={I.RotateCcw}
            onClick={() => set({ rot: (ed.rot + 270) % 360 })}
            className="min-h-10 sm:min-h-0"
          >
            {et('rotateLeft')}
          </K.Button>
          <K.Button
            variant="outline"
            size="sm"
            icon={I.RotateCw}
            onClick={() => set({ rot: (ed.rot + 90) % 360 })}
            className="min-h-10 sm:min-h-0"
          >
            {et('rotateRight')}
          </K.Button>
          <K.Button
            variant={ed.fh ? 'secondary' : 'outline'}
            size="sm"
            icon={I.FlipHorizontal2}
            onClick={() => set({ fh: !ed.fh })}
            className="min-h-10 sm:min-h-0"
          >
            {et('flipH')}
          </K.Button>
          <K.Button
            variant={ed.fv ? 'secondary' : 'outline'}
            size="sm"
            icon={I.FlipVertical2}
            onClick={() => set({ fv: !ed.fv })}
            className="min-h-10 sm:min-h-0"
          >
            {et('flipV')}
          </K.Button>
          <K.Button
            variant="outline"
            size="sm"
            icon={I.RefreshCw}
            disabled={isDefaultCrop}
            onClick={resetCrop}
            className="min-h-10 sm:min-h-0"
          >
            {et('resetCrop')}
          </K.Button>
        </div>
        <K.SegSwitch
          pill
          value={ed.aspect}
          onChange={setAspect}
          className="max-w-full"
          items={ASPECTS.map((a) => [a, a === 'free' ? et('aspectFree') : a] as const)}
        />
      </div>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-5">
        {CROP.map(([k, l, min, max]) => (
          <K.TextField
            key={k}
            id={`crop-${k}`}
            label={et(l)}
            type="number"
            {...{ min, max }}
            value={ed.crop[k]}
            onValue={(v) => setCrop({ [k]: Number(v) })}
            className="h-8 text-xs tabular-nums"
          />
        ))}
        <K.Field label={et('outputFormat')} className="col-span-2 sm:col-span-1">
          <K.SelectField
            value={ed.mime}
            onChange={(mime) => set({ mime })}
            options={MIMES}
            className="h-8 text-xs"
          />
        </K.Field>
      </div>
    </K.Modal>
  );
}
