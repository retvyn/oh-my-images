import * as React from 'react';
import { useTranslation } from 'react-i18next';
import { FieldControl } from '@/components/forms';
import * as K from '@/components/ui/kit';
import type { SchemaField } from '@/lib/api';
import { cn, safeJsonParse } from '@/lib/utils';

type Rec = Record<string, unknown>;

function normalizeDefaults(fields: SchemaField[], init?: Rec): Rec {
  const out: Rec = {};
  for (const f of fields) {
    const raw = init && init[f.name] !== undefined ? init[f.name] : f.default;
    if (f.type === 'boolean') out[f.name] = Boolean(raw ?? false);
    else if (f.type === 'number') out[f.name] = raw == null || raw === '' ? '' : Number(raw);
    else if (f.type === 'capacity')
      out[f.name] = typeof raw === 'number' && Number.isFinite(raw) ? raw : 0;
    else if (f.type === 'duration')
      out[f.name] = typeof raw === 'number' && Number.isFinite(raw) ? raw : null;
    else if (f.type === 'tags')
      out[f.name] = Array.isArray(raw)
        ? raw.map(String)
        : typeof raw === 'string'
          ? raw
              .split(',')
              .map((s) => s.trim())
              .filter(Boolean)
          : [];
    else if (f.type === 'json')
      out[f.name] = typeof raw === 'string' ? raw : raw != null ? JSON.stringify(raw, null, 2) : '';
    else if (f.type === 'select')
      out[f.name] = raw != null ? String(raw) : (f.options?.[0]?.value ?? '');
    else out[f.name] = raw != null ? String(raw) : '';
  }
  return out;
}

function validateField(
  f: SchemaField,
  v: unknown,
  req: string,
  badJson: string,
): string | undefined {
  if (f.type === 'boolean') return undefined;
  if (f.type === 'number')
    return v === '' || v == null
      ? f.required
        ? req
        : undefined
      : Number.isFinite(Number(v))
        ? undefined
        : req;
  if (f.type === 'capacity')
    return f.required && !(typeof v === 'number' && v > 0) ? req : undefined;
  if (f.type === 'duration')
    return f.required && v !== null && !(typeof v === 'number' && v > 0) ? req : undefined;
  if (f.type === 'tags') return f.required && !(Array.isArray(v) && v.length > 0) ? req : undefined;
  if (f.type === 'json') {
    const s = String(v ?? '').trim();
    if (!s) return f.required ? req : undefined;
    const r = safeJsonParse(s);
    return r.ok ? undefined : `${badJson}: ${r.error}`;
  }
  return f.required && !String(v ?? '').trim() ? req : undefined;
}

function prepareOut(fields: SchemaField[], vals: Rec, parseJson: boolean): Rec {
  const res: Rec = {};
  for (const f of fields) {
    const v = vals[f.name];
    if (f.type === 'number') res[f.name] = v === '' || v == null ? undefined : Number(v);
    else if (f.type === 'json' && parseJson && typeof v === 'string') {
      const s = v.trim();
      const parsed = s ? safeJsonParse(s) : null;
      res[f.name] = !s ? {} : parsed?.ok ? parsed.value : v;
    } else res[f.name] = v;
  }
  return res;
}

function renderSchemaControl(
  f: SchemaField,
  id: string,
  val: unknown,
  onChange: (v: unknown) => void,
  onBlur: () => void,
  disabled: boolean,
  showLabel: string,
  hideLabel: string,
): React.ReactNode {
  const base = { id, placeholder: f.placeholder, disabled };
  const str = typeof val === 'string' ? val : '';
  switch (f.type) {
    case 'password':
      return (
        <FieldControl
          {...base}
          type="secret"
          value={str}
          onChange={onChange}
          onBlur={onBlur}
          mono
          autoComplete="new-password"
          showLabel={showLabel}
          hideLabel={hideLabel}
        />
      );
    case 'number':
      return (
        <FieldControl
          {...base}
          type="number"
          value={typeof val === 'number' || typeof val === 'string' ? val : ''}
          onChange={onChange}
          onBlur={onBlur}
          mono
          step="any"
          rawNumber
        />
      );
    case 'textarea':
      return (
        <FieldControl {...base} type="textarea" value={str} onChange={onChange} onBlur={onBlur} />
      );
    case 'json':
      return <FieldControl {...base} type="json" value={str} onChange={onChange} onBlur={onBlur} />;
    case 'select':
      return (
        <FieldControl {...base} type="select" value={str} onChange={onChange} options={f.options} />
      );
    case 'capacity':
      return (
        <FieldControl
          {...base}
          type="capacity"
          value={typeof val === 'number' ? val : undefined}
          onChange={onChange}
        />
      );
    case 'duration':
      return (
        <FieldControl
          {...base}
          type="duration"
          value={typeof val === 'number' || val === null ? val : undefined}
          onChange={onChange}
        />
      );
    case 'tags':
      return (
        <FieldControl
          {...base}
          type="tags"
          value={Array.isArray(val) ? val.filter((x): x is string => typeof x === 'string') : []}
          onChange={onChange}
        />
      );
    case 'pem_file':
      return (
        <FieldControl
          {...base}
          type="pem_file"
          value={typeof val === 'string' ? val : undefined}
          onChange={onChange}
        />
      );
    case 'text':
      return <FieldControl {...base} type="text" value={str} onChange={onChange} onBlur={onBlur} />;
    case 'boolean':
      return null;
  }
}

export function SchemaForm(p: {
  fields: SchemaField[];
  initialValues?: Rec;
  onSubmit: (v: Rec) => Promise<void> | void;
  onCancel?: () => void;
  submitLabel?: string;
  cancelLabel?: string;
  isSubmitting?: boolean;
  disabled?: boolean;
  parseJsonFields?: boolean;
  columns?: 1 | 2;
  filterField?: (field: SchemaField, values: Rec) => boolean;
  extraActions?: (getValues: () => Rec) => React.ReactNode;
  className?: string;
}) {
  const { t } = useTranslation();
  const [parseJson, cols] = [p.parseJsonFields ?? true, p.columns ?? 1];
  const [vals, setVals] = React.useState<Rec>(() => normalizeDefaults(p.fields, p.initialValues));
  const [errs, setErrs] = React.useState<Record<string, string | undefined>>({});
  const [localSub, setLocalSub] = React.useState(false);

  const submitting = Boolean(p.isSubmitting) || localSub;
  const off = Boolean(p.disabled) || submitting;
  const [reqMsg, badJsonMsg] = [t('common.required'), t('common.invalidJson')];

  const visible = p.filterField ? p.fields.filter((f) => p.filterField?.(f, vals)) : p.fields;

  const setField = (f: SchemaField, v: unknown) => {
    setVals((prev) => ({ ...prev, [f.name]: v }));
    if (errs[f.name])
      setErrs((prev) => ({ ...prev, [f.name]: validateField(f, v, reqMsg, badJsonMsg) }));
  };

  const onSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const next: Record<string, string | undefined> = {};
    let bad = false;
    for (const f of visible) {
      const msg = validateField(f, vals[f.name], reqMsg, badJsonMsg);
      if (msg) {
        next[f.name] = msg;
        bad = true;
      }
    }
    setErrs(next);
    if (bad) return;
    setLocalSub(true);
    try {
      await p.onSubmit(prepareOut(visible, vals, parseJson));
    } finally {
      setLocalSub(false);
    }
  };

  return (
    <form
      onSubmit={(e) => void onSubmit(e)}
      className={cn('space-y-stack-group', p.className)}
      noValidate
    >
      <div
        className={cn(
          'grid gap-gutter-sm',
          cols === 2 ? 'grid-cols-1 md:grid-cols-2' : 'grid-cols-1',
        )}
      >
        {visible.map((f) => {
          const id = `schema-field-${f.name}`;
          const full = cols === 2 && ['textarea', 'json', 'pem_file', 'boolean'].includes(f.type);
          if (f.type === 'boolean') {
            return (
              <K.SwitchRow
                key={f.name}
                id={id}
                label={f.label}
                checked={Boolean(vals[f.name])}
                onChange={(v) => setField(f, v)}
                disabled={off}
                className={cn('bg-subtle py-3', full && 'md:col-span-2')}
              />
            );
          }
          return (
            <K.Field
              key={f.name}
              label={f.label}
              htmlFor={id}
              required={f.required}
              error={errs[f.name]}
              className={cn(full && 'md:col-span-2')}
            >
              {renderSchemaControl(
                f,
                id,
                vals[f.name],
                (v) => setField(f, v),
                () =>
                  setErrs((prev) => ({
                    ...prev,
                    [f.name]: validateField(f, vals[f.name], reqMsg, badJsonMsg),
                  })),
                off,
                t('common.showSecret'),
                t('common.hideSecret'),
              )}
            </K.Field>
          );
        })}
      </div>
      <div className="flex flex-wrap items-center justify-end gap-2 gap-bridge-row border-t border-border pt-4">
        {p.extraActions?.(() => prepareOut(visible, vals, parseJson))}
        {p.onCancel && (
          <K.Button variant="outline" disabled={submitting} onClick={p.onCancel}>
            {p.cancelLabel ?? t('common.cancel')}
          </K.Button>
        )}
        <K.Button type="submit" loading={submitting} disabled={p.disabled}>
          {p.submitLabel ?? t('common.save')}
        </K.Button>
      </div>
    </form>
  );
}
