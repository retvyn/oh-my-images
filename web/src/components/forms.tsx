import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { enumOpts, type StatusMap } from '@/components/shell/status';
import * as I from '@/components/ui/icons';
import * as K from '@/components/ui/kit';
import {
  CAPACITY_UNITS,
  type CapacityUnit,
  composeBytes,
  composeDuration,
  type DurationUnit,
  decomposeBytes,
  decomposeDuration,
} from '@/lib/format';
import { cn, safeJsonParse } from '@/lib/utils';

type BaseIn = { id?: string; disabled?: boolean; placeholder?: string; className?: string };
const CAP_OPTS: ReadonlyArray<K.OptInput<CapacityUnit>> = CAPACITY_UNITS.map(
  (u): readonly [CapacityUnit, string] => [u, u],
);
const DUR_UNITS: readonly DurationUnit[] = ['minutes', 'hours', 'days', 'months', 'permanent'];

function UnitInput<U extends string, V>(
  p: BaseIn & {
    value: V;
    decode: (v: V) => { unit: U; raw: string };
    encode: (raw: string, unit: U) => V;
    rawOnUnitChange?: (unit: U, prevRaw: string) => string;
    isPermanent?: (unit: U) => boolean;
    options: ReadonlyArray<K.OptInput<U>>;
    selectCls: string;
    onChange: (v: V) => void;
  },
) {
  const { t } = useTranslation();
  const [st, setSt] = React.useState(() => ({ prevVal: p.value, ...p.decode(p.value) }));
  if (st.prevVal !== p.value) {
    setSt({ prevVal: p.value, ...p.decode(p.value) });
  }
  const isPerm = Boolean(p.isPermanent?.(st.unit));
  const onNum = (e: React.ChangeEvent<HTMLInputElement>) => {
    const raw = e.target.value;
    const next = p.encode(raw, st.unit);
    setSt({ prevVal: next, unit: st.unit, raw });
    p.onChange(next);
  };
  const onUnit = (u: U) => {
    const raw = p.rawOnUnitChange ? p.rawOnUnitChange(u, st.raw) : st.raw;
    const next = p.encode(raw, u);
    setSt({ prevVal: next, unit: u, raw });
    p.onChange(next);
  };
  return (
    <div className={cn('flex items-center gap-2', p.className)}>
      <K.Input
        id={p.id}
        type="number"
        min={0}
        step="any"
        disabled={Boolean(p.disabled || isPerm)}
        placeholder={isPerm ? t('common.permanent') : (p.placeholder ?? '0')}
        value={isPerm ? '' : st.raw}
        onChange={onNum}
        className="tabular-nums"
      />
      <K.SelectField<U>
        value={st.unit}
        onChange={onUnit}
        options={p.options}
        disabled={p.disabled}
        className={p.selectCls}
      />
    </div>
  );
}

const decodeCap = (v: number): { unit: CapacityUnit; raw: string } => {
  const d = decomposeBytes(v);
  return { unit: d.unit, raw: d.amount <= 0 ? '' : String(d.amount) };
};
const encodeCap = (raw: string, unit: CapacityUnit): number => {
  const n = Number.parseFloat(raw);
  return Number.isFinite(n) && n > 0 ? composeBytes(n, unit) : 0;
};
const decodeDur = (v: number | null): { unit: DurationUnit; raw: string } => {
  const d = decomposeDuration(v);
  return { unit: d.unit, raw: d.unit === 'permanent' ? '' : String(d.amount) };
};
const encodeDur = (raw: string, unit: DurationUnit): number | null => {
  if (unit === 'permanent') return null;
  const n = Number.parseFloat(raw);
  return Number.isFinite(n) && n > 0 ? composeDuration(n, unit) : 0;
};
const isDurPerm = (u: DurationUnit) => u === 'permanent';
const durRawOnUnit = (u: DurationUnit, prev: string) => (u === 'permanent' ? '' : prev || '1');

function DurationField(
  p: BaseIn & { value?: number | null; onChange: (s: number | null) => void },
) {
  const { t } = useTranslation();
  const opts = React.useMemo(
    () => DUR_UNITS.map((u): readonly [DurationUnit, string] => [u, t(`units.${u}`)]),
    [t],
  );
  return (
    <UnitInput<DurationUnit, number | null>
      id={p.id}
      disabled={p.disabled}
      placeholder={p.placeholder}
      className={p.className}
      value={p.value ?? null}
      decode={decodeDur}
      encode={encodeDur}
      rawOnUnitChange={durRawOnUnit}
      isPermanent={isDurPerm}
      options={opts}
      selectCls="w-32 shrink-0"
      onChange={p.onChange}
    />
  );
}

function TagsInput(p: BaseIn & { value?: readonly string[]; onChange: (t: string[]) => void }) {
  const { t } = useTranslation();
  const val = p.value ?? [];
  const [draft, setDraft] = React.useState('');
  const add = (r: string) => {
    const list = r
      .split(/[,\n]/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (list.length) p.onChange(Array.from(new Set([...val, ...list])));
  };
  const commit = () => {
    if (!draft.trim()) return;
    add(draft);
    setDraft('');
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' || e.key === ',') {
      e.preventDefault();
      commit();
    } else if (e.key === 'Backspace' && !draft && val.length) p.onChange(val.slice(0, -1));
  };
  const onPaste = (e: React.ClipboardEvent) => {
    const txt = e.clipboardData.getData('text');
    if (/[,\n]/.test(txt)) {
      e.preventDefault();
      add(txt);
      setDraft('');
    }
  };
  return (
    <div
      className={cn(
        'flex min-h-9 w-full flex-wrap items-center gap-2 rounded-md border border-input bg-input-bg px-2 py-2 text-sm [background-clip:padding-box] transition-[border-color,background-color] duration-150 focus-within:ring-2 focus-within:ring-ring',
        p.disabled && 'opacity-50',
        p.className,
      )}
    >
      {val.map((tag) => (
        <K.Badge
          key={tag}
          variant="secondary"
          className="text-box-trim gap-1 rounded-inset-2 pr-1 font-normal"
        >
          {tag}
          {!p.disabled && (
            <button
              type="button"
              onClick={() => p.onChange(val.filter((x) => x !== tag))}
              aria-label={t('common.removeItem', { item: tag })}
              className="relative inline-flex items-center justify-center rounded-2xs p-1 text-muted-foreground transition-[color,transform] duration-150 ease-snappy after:absolute after:-inset-2 after:content-[''] [@media(pointer:coarse)]:after:-inset-4 hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <I.X className="h-3 w-3 shrink-0" />
            </button>
          )}
        </K.Badge>
      ))}
      <div className="flex min-w-28 flex-1 items-center gap-1">
        <input
          id={p.id}
          type="text"
          disabled={p.disabled}
          value={draft}
          placeholder={!val.length ? (p.placeholder ?? '') : ''}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={commit}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
          className="min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
        />
        {!p.disabled && (
          <K.Tooltip content={t('common.add')} disabled={!draft.trim()}>
            <button
              type="button"
              disabled={!draft.trim()}
              aria-label={t('viewer.addTagBtn')}
              onPointerDown={(e) => e.preventDefault()}
              onClick={commit}
              className="hit-target inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-inset-2 border border-border bg-card text-foreground transition-[background-color,transform] duration-150 ease-snappy hover:bg-muted active:scale-[0.98] disabled:pointer-events-none disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <I.Plus className="h-4 w-4 shrink-0" />
            </button>
          </K.Tooltip>
        )}
      </div>
    </div>
  );
}

function PemField(p: BaseIn & { value?: string; onChange: (v: string) => void }) {
  const { t } = useTranslation();
  const ref = React.useRef<HTMLInputElement>(null);
  const [name, setName] = React.useState('');
  const [raw, setRaw] = React.useState(false);
  const val = p.value ?? '';
  const lbl = val.match(/-----BEGIN ([A-Z0-9 ]+)-----/)?.[1];
  const onFile = (e: React.ChangeEvent<HTMLInputElement>) => {
    const f = e.target.files?.[0];
    if (f)
      void f.text().then((txt) => {
        setName(f.name);
        p.onChange(txt.trim());
      });
    e.target.value = '';
  };
  return (
    <div className="space-y-2">
      <input
        ref={ref}
        type="file"
        accept=".pem,.crt,.cer,.key,.pub,.txt"
        className="hidden"
        disabled={p.disabled}
        onChange={onFile}
      />
      <div className="flex flex-wrap items-center gap-2 gap-bridge-items">
        <K.Button
          variant="outline"
          size="sm"
          icon={I.Upload}
          disabled={p.disabled}
          onClick={() => ref.current?.click()}
        >
          {t('common.uploadPem')}
        </K.Button>
        <K.Button
          variant="ghost"
          size="sm"
          icon={<K.MorphIcon swapped={raw} a={I.FileText} b={I.X} />}
          disabled={p.disabled}
          onClick={() => setRaw((v) => !v)}
        >
          {raw ? t('common.close') : 'PEM'}
        </K.Button>
        {val && (
          <>
            <K.Badge
              variant={lbl ? 'success' : 'warning'}
              icon={
                <K.MorphIcon
                  swapped={Boolean(lbl)}
                  a={I.AlertTriangle}
                  b={I.FileKey2}
                  iconClassName="h-3 w-3 shrink-0"
                />
              }
              className="gap-1 tabular-nums"
            >
              {`${name || lbl || t('common.pemLoaded')} (${val.length} B)`}
            </K.Badge>
            <K.Button
              variant="ghost"
              size="icon-sm"
              icon={I.Trash2}
              label={t('common.clear')}
              disabled={p.disabled}
              onClick={() => {
                setName('');
                p.onChange('');
              }}
            />
          </>
        )}
      </div>
      {(raw || (!name && !val)) && (
        <K.Textarea
          id={p.id}
          rows={4}
          disabled={p.disabled}
          value={val}
          placeholder={p.placeholder ?? '-----BEGIN CERTIFICATE-----'}
          onChange={(e) => p.onChange(e.target.value)}
          className="font-mono text-xs"
        />
      )}
    </div>
  );
}

function JsonField(
  p: BaseIn & { value: string; onChange: (v: string) => void; onBlur?: () => void },
) {
  const { t } = useTranslation();
  const parsed = React.useMemo(() => (p.value.trim() ? safeJsonParse(p.value) : null), [p.value]);
  const fmt = () => parsed?.ok && p.onChange(JSON.stringify(parsed.value, null, 2));
  return (
    <div className="space-y-2">
      <div className="flex min-h-8 items-center justify-between gap-2">
        <div>
          {parsed && (
            <K.Badge
              variant={parsed.ok ? 'success' : 'destructive'}
              icon={
                <K.MorphIcon
                  swapped={parsed.ok}
                  a={I.AlertCircle}
                  b={I.CheckCircle2}
                  iconClassName="h-3 w-3 shrink-0"
                />
              }
            >
              {parsed.ok ? t('common.validJson') : t('common.invalidJson')}
            </K.Badge>
          )}
        </div>
        <K.Button
          variant="ghost"
          size="sm"
          icon={I.Braces}
          disabled={p.disabled || !parsed?.ok}
          onClick={fmt}
          className="h-8 px-2 text-xs"
        >
          {t('common.formatJson')}
        </K.Button>
      </div>
      <K.Textarea
        id={p.id}
        rows={5}
        value={p.value}
        onChange={(e) => p.onChange(e.target.value)}
        onBlur={p.onBlur}
        placeholder={p.placeholder ?? '{"key":"value"}'}
        disabled={p.disabled}
        spellCheck={false}
        className="font-mono text-xs"
      />
    </div>
  );
}

type TextKind = 'text' | 'email' | 'tel' | 'password' | 'datetime-local';

type ReqIn = BaseIn & { required?: boolean };
type TextControlProps = ReqIn & {
  type?: TextKind;
  value: string;
  onChange: (v: string) => void;
  onBlur?: () => void;
  minLength?: number;
  maxLength?: number;
  mono?: boolean;
  autoComplete?: string;
};
type NumberControlProps = ReqIn & {
  type: 'number';
  value: number | string | null | undefined;
  onChange: (v: number | string) => void;
  onBlur?: () => void;
  min?: number;
  max?: number;
  step?: number | 'any';
  mono?: boolean;
  autoComplete?: string;
  rawNumber?: boolean;
};
type SecretControlProps = ReqIn & {
  type: 'secret';
  value: string;
  onChange: (v: string) => void;
  onBlur?: () => void;
  mono?: boolean;
  autoComplete?: string;
  showLabel?: string;
  hideLabel?: string;
};
type TextareaControlProps = ReqIn & {
  type: 'textarea';
  value: string;
  onChange: (v: string) => void;
  onBlur?: () => void;
  rows?: number;
  mono?: boolean;
};
type SelectControlProps = ReqIn & {
  type: 'select';
  value: string;
  onChange: (v: string) => void;
  options?: ReadonlyArray<K.OptInput>;
};
type SwitchControlProps = ReqIn & {
  type: 'switch';
  value: boolean;
  onChange: (v: boolean) => void;
};
type CapacityControlProps = ReqIn & {
  type: 'capacity';
  value?: number;
  onChange: (v: number) => void;
};
type DurationControlProps = ReqIn & {
  type: 'duration';
  value?: number | null;
  onChange: (v: number | null) => void;
};
type TagsControlProps = ReqIn & {
  type: 'tags';
  value?: readonly string[];
  onChange: (v: string[]) => void;
};
type JsonControlProps = ReqIn & {
  type: 'json';
  value: string;
  onChange: (v: string) => void;
  onBlur?: () => void;
};
type PemControlProps = ReqIn & {
  type: 'pem_file';
  value?: string;
  onChange: (v: string) => void;
};

export type ControlProps =
  | TextControlProps
  | NumberControlProps
  | SecretControlProps
  | TextareaControlProps
  | SelectControlProps
  | SwitchControlProps
  | CapacityControlProps
  | DurationControlProps
  | TagsControlProps
  | JsonControlProps
  | PemControlProps;

export function FieldControl(p: ControlProps) {
  const b: BaseIn = {
    id: p.id,
    placeholder: p.placeholder,
    disabled: p.disabled,
    className: p.className,
  };
  switch (p.type) {
    case 'switch':
      return (
        <K.Switch
          id={p.id}
          disabled={p.disabled}
          checked={p.value}
          onCheckedChange={p.onChange}
          className={p.className}
        />
      );
    case 'select':
      return (
        <K.SelectField
          {...b}
          required={p.required}
          value={p.value}
          onChange={p.onChange}
          options={p.options ?? []}
        />
      );
    case 'secret':
      return (
        <K.PasswordInput
          {...b}
          required={p.required}
          autoComplete={p.autoComplete}
          showLabel={p.showLabel}
          hideLabel={p.hideLabel}
          value={p.value}
          onChange={(e) => p.onChange(e.target.value)}
          onBlur={p.onBlur}
          className={cn(p.mono && 'font-mono text-xs', p.className)}
        />
      );
    case 'textarea':
      return (
        <K.Textarea
          {...b}
          required={p.required}
          rows={p.rows ?? 3}
          value={p.value}
          onChange={(e) => p.onChange(e.target.value)}
          onBlur={p.onBlur}
          className={cn(p.mono && 'font-mono text-xs', p.className)}
        />
      );
    case 'capacity':
      return (
        <UnitInput<CapacityUnit, number>
          {...b}
          value={p.value ?? 0}
          decode={decodeCap}
          encode={encodeCap}
          options={CAP_OPTS}
          selectCls="w-24 shrink-0"
          onChange={p.onChange}
        />
      );
    case 'duration':
      return <DurationField {...b} value={p.value} onChange={p.onChange} />;
    case 'tags':
      return <TagsInput {...b} value={p.value} onChange={p.onChange} />;
    case 'json':
      return <JsonField {...b} value={p.value} onChange={p.onChange} onBlur={p.onBlur} />;
    case 'pem_file':
      return <PemField {...b} value={p.value} onChange={p.onChange} />;
    case 'number':
      return (
        <K.Input
          {...b}
          type="number"
          required={p.required}
          min={p.min}
          max={p.max}
          step={p.step}
          autoComplete={p.autoComplete}
          value={p.value == null ? '' : String(p.value)}
          onBlur={p.onBlur}
          className={cn(p.mono && 'font-mono text-xs', 'tabular-nums', p.className)}
          onChange={(e) =>
            p.onChange(
              p.rawNumber ? e.target.value : e.target.value === '' ? '' : Number(e.target.value),
            )
          }
        />
      );
    default:
      return (
        <K.Input
          {...b}
          type={p.type ?? 'text'}
          required={p.required}
          minLength={p.minLength}
          maxLength={p.maxLength}
          autoComplete={p.autoComplete}
          value={p.value}
          onBlur={p.onBlur}
          className={cn(p.mono && 'font-mono text-xs', p.className)}
          onChange={(e) => p.onChange(e.target.value)}
        />
      );
  }
}

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;
type FieldSpecMeta = { name: string; label: string; span?: boolean; colCls?: string };
type StrippedControlKeys =
  'value' | 'onChange' | 'onBlur' | 'rawNumber' | 'showLabel' | 'hideLabel';
export type FormFieldSpec =
  | (DistributiveOmit<Exclude<ControlProps, SelectControlProps>, StrippedControlKeys> &
      FieldSpecMeta)
  | (Omit<SelectControlProps, StrippedControlKeys> & FieldSpecMeta & { map?: StatusMap });

function renderGridControl(
  f: FormFieldSpec,
  id: string | undefined,
  disabled: boolean,
  raw: unknown,
  onChange: (v: unknown) => void,
  t: (k: string) => string,
) {
  const b = { id, disabled, placeholder: f.placeholder, required: f.required };
  const s = String(raw ?? '');
  switch (f.type) {
    case 'select':
      return (
        <FieldControl
          {...b}
          type="select"
          value={s}
          onChange={onChange}
          options={f.options ?? (f.map ? enumOpts(f.map, t) : undefined)}
        />
      );
    case 'secret':
      return (
        <FieldControl
          {...b}
          type="secret"
          mono={f.mono}
          autoComplete={f.autoComplete}
          value={s}
          onChange={onChange}
        />
      );
    case 'textarea':
      return (
        <FieldControl
          {...b}
          type="textarea"
          rows={f.rows}
          mono={f.mono}
          value={s}
          onChange={onChange}
        />
      );
    case 'capacity':
      return (
        <FieldControl
          {...b}
          type="capacity"
          value={typeof raw === 'number' ? raw : Number(raw ?? 0)}
          onChange={onChange}
        />
      );
    case 'duration':
      return (
        <FieldControl
          {...b}
          type="duration"
          value={raw == null ? null : Number(raw)}
          onChange={onChange}
        />
      );
    case 'tags':
      return (
        <FieldControl
          {...b}
          type="tags"
          value={Array.isArray(raw) ? raw.filter((x): x is string => typeof x === 'string') : []}
          onChange={onChange}
        />
      );
    case 'json':
      return <FieldControl {...b} type="json" value={s} onChange={onChange} />;
    case 'pem_file':
      return <FieldControl {...b} type="pem_file" value={s} onChange={onChange} />;
    case 'switch':
      return <FieldControl {...b} type="switch" value={Boolean(raw)} onChange={onChange} />;
    case 'number':
      return (
        <FieldControl
          {...b}
          type="number"
          min={f.min}
          max={f.max}
          step={f.step}
          mono={f.mono}
          autoComplete={f.autoComplete}
          value={raw == null ? '' : typeof raw === 'number' ? raw : s}
          onChange={onChange}
        />
      );
    default:
      return (
        <FieldControl
          {...b}
          type={f.type}
          minLength={f.minLength}
          maxLength={f.maxLength}
          mono={f.mono}
          autoComplete={f.autoComplete}
          value={s}
          onChange={onChange}
        />
      );
  }
}

export function FormGrid(p: {
  fields: ReadonlyArray<FormFieldSpec>;
  values: Record<string, unknown>;
  onChange: (k: string, v: unknown) => void;
  errors?: Record<string, string | undefined>;
  cols?: 1 | 2;
  gridCls?: string;
  idPrefix?: string;
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  const cols = p.cols ?? 2;
  const hasErrors = Boolean(p.errors);
  return (
    <div
      className={cn(
        'grid grid-cols-1',
        hasErrors ? 'gap-x-4 gap-y-2' : 'gap-4',
        p.gridCls ?? (cols === 2 && 'sm:grid-cols-2'),
      )}
    >
      {p.fields.map((f) => {
        const id = f.id ?? (p.idPrefix ? `${p.idPrefix}${f.name}` : undefined);
        const dis = Boolean(p.disabled || f.disabled);
        const span = f.colCls ?? (f.span && cols === 2 ? 'sm:col-span-2' : undefined);
        if (f.type === 'switch')
          return (
            <K.SwitchRow
              key={f.name}
              id={id}
              label={f.label}
              checked={Boolean(p.values[f.name])}
              disabled={dis}
              onChange={(v) => p.onChange(f.name, v)}
              className={cn('self-end', hasErrors && 'mb-6', span)}
            />
          );
        return (
          <K.Field
            key={f.name}
            htmlFor={id}
            label={f.label}
            required={f.required}
            error={p.errors?.[f.name]}
            reserveError={hasErrors}
            className={span}
          >
            {renderGridControl(f, id, dis, p.values[f.name], (v) => p.onChange(f.name, v), t)}
          </K.Field>
        );
      })}
    </div>
  );
}

export const FormDialog = ({
  fields,
  values,
  onChange,
  cols = 1,
  idPrefix,
  className = 'max-w-md',
  ...p
}: Omit<K.FormModalProps, 'children'> & {
  fields: ReadonlyArray<FormFieldSpec>;
  values: Record<string, unknown>;
  onChange: (k: string, v: unknown) => void;
  cols?: 1 | 2;
  idPrefix?: string;
}) => (
  <K.Modal {...p} className={className}>
    <FormGrid {...{ idPrefix, cols, values, onChange, fields }} />
  </K.Modal>
);
