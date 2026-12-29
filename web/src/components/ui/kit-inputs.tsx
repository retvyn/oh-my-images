import * as React from 'react';
import { useTranslation } from 'react-i18next';
import * as I from '@/components/ui/icons';
import {
  Badge,
  Input,
  Label,
  type P,
  type RN,
  type RO,
  type SO,
  Textarea,
  Tooltip,
} from '@/components/ui/kit-primitives';
import { CopyButton, MorphIcon } from '@/components/ui/motion';
import { cn } from '@/lib/utils';

const C = {
  chk: "relative h-4 w-4 appearance-none rounded-2xs border border-input bg-input-bg [background-clip:padding-box] transition-[background-color,border-color] duration-150 after:absolute after:-inset-2 after:content-[''] [@media(pointer:coarse)]:after:-inset-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 checked:border-control-active checked:bg-control-active indeterminate:border-control-active indeterminate:bg-control-active",
  sw: "relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border-2 border-transparent transition-colors duration-150 after:absolute after:-inset-2 after:content-[''] [@media(pointer:coarse)]:after:-inset-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 data-[state=checked]:bg-control-active data-[state=unchecked]:bg-border-strong",
  swKnob:
    'pointer-events-none block h-4 w-4 rounded-full transition-transform duration-[160ms] ease-snappy data-[state=checked]:translate-x-4 data-[state=checked]:bg-control-active-foreground data-[state=unchecked]:bg-background dark:data-[state=unchecked]:bg-secondary-foreground',
  swRow: 'flex min-h-9 items-center justify-between gap-3 border-b border-border py-2',
  eyeBtn:
    'hit-target inline-flex h-8 w-8 items-center justify-center rounded-inset-1 text-muted-foreground transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50',
  srchI:
    'pointer-events-none absolute left-3 top-1/2 h-4 w-4 shrink-0 -translate-y-1/2 text-muted-foreground',
  srchX:
    'hit-target inline-flex h-8 w-8 items-center justify-center rounded-inset-1 text-muted-foreground transition-[color,transform] duration-150 ease-snappy hover:text-foreground active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
};

export function PasswordInput({
  className,
  showLabel,
  hideLabel,
  ...p
}: Omit<P<'input'>, 'type'> & SO<'showLabel' | 'hideLabel'>) {
  const { t } = useTranslation();
  const [show, setShow] = React.useState(false);
  const toggleLabel = show
    ? (hideLabel ?? t('common.hidePassword'))
    : (showLabel ?? t('common.showPassword'));
  const isPill = Boolean(className?.includes('rounded-full'));
  return (
    <div className="relative">
      <Input type={show ? 'text' : 'password'} className={cn('pr-10', className)} {...p} />
      <div className="absolute right-1 top-1/2 -translate-y-1/2">
        <Tooltip content={toggleLabel} disabled={Boolean(p.disabled)}>
          <button
            type="button"
            disabled={p.disabled}
            onClick={() => setShow((v) => !v)}
            aria-label={toggleLabel}
            className={cn(C.eyeBtn, isPill && 'rounded-full')}
          >
            <MorphIcon swapped={show} a={I.Eye} b={I.EyeOff} iconClassName="h-4 w-4 shrink-0" />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}

export function CopyInput({ value, className }: { value: string; className?: string }) {
  return (
    <div className={cn('gap-bridge-row flex items-center gap-2', className)}>
      <Input readOnly value={value} className="font-mono text-xs" />
      <CopyButton value={value} variant="outline" size="icon-sm" />
    </div>
  );
}

export const Checkbox = ({
  className,
  checked,
  onCheckedChange,
  ref,
  ...p
}: Omit<P<'input'>, 'onChange' | 'checked' | 'type'> & {
  checked?: boolean | 'indeterminate';
  onCheckedChange?: (v: boolean) => void;
}) => {
  const mixed = checked === 'indeterminate';
  const markState = mixed ? 'mixed' : checked ? 'checked' : 'unchecked';
  const setRef = React.useCallback(
    (node: HTMLInputElement | null) => {
      if (node) node.indeterminate = mixed;
      if (typeof ref === 'function') return ref(node);
      if (ref) ref.current = node;
    },
    [mixed, ref],
  );
  return (
    <span className="relative inline-flex shrink-0">
      <input
        type="checkbox"
        {...p}
        ref={setRef}
        checked={checked === true}
        onChange={(e) => onCheckedChange?.(e.target.checked)}
        className={cn(C.chk, className)}
      />
      <MorphIcon
        active={markState}
        states={{
          unchecked: null,
          checked: <I.Check className="h-3 w-3 stroke-[2.5] text-control-active-foreground" />,
          mixed: <I.Minus className="h-3 w-3 stroke-[2.5] text-control-active-foreground" />,
        }}
        className="pointer-events-none absolute inset-0"
      />
    </span>
  );
};

export const Switch = ({
  className,
  checked,
  onCheckedChange,
  ...p
}: Omit<P<'button'>, 'onChange'> & {
  checked?: boolean;
  onCheckedChange?: (v: boolean) => void;
}) => {
  const st = checked ? 'checked' : 'unchecked';
  return (
    <button
      type="button"
      role="switch"
      aria-checked={Boolean(checked)}
      data-state={st}
      onClick={() => onCheckedChange?.(!checked)}
      className={cn(C.sw, className)}
      {...p}
    >
      <span data-state={st} className={C.swKnob} />
    </button>
  );
};

export const SwitchRow = (
  p: SO<'id' | 'className'> & {
    label: RN;
    checked: boolean;
    onChange: (v: boolean) => void;
    disabled?: boolean;
  },
) => (
  <div className={cn(C.swRow, p.className)}>
    <Label htmlFor={p.id} className="text-box-trim min-w-0 cursor-pointer text-xs leading-snug">
      {p.label}
    </Label>
    <Switch id={p.id} checked={p.checked} disabled={p.disabled} onCheckedChange={p.onChange} />
  </div>
);

export const CheckGrid = (p: {
  items: ReadonlyArray<{ id: string; label: RN; badge?: RN; mono?: boolean }>;
  selected: readonly string[] | ReadonlySet<string>;
  onToggle: (id: string) => void;
  prefix: string;
  className?: string;
}) => (
  <div
    className={cn(
      'gap-bridge-grid grid gap-2 border-y border-border py-3',
      p.items.length <= 1 || p.items.some((it) => it.badge) ? 'grid-cols-1' : 'grid-cols-2',
      p.className,
    )}
  >
    {p.items.map((it) => {
      const ch = 'has' in p.selected ? p.selected.has(it.id) : p.selected.includes(it.id);
      return (
        <label
          key={it.id}
          htmlFor={`${p.prefix}-${it.id}`}
          className="flex cursor-pointer items-center gap-2 rounded-inset-3 text-xs"
        >
          <Checkbox
            id={`${p.prefix}-${it.id}`}
            checked={ch}
            onCheckedChange={() => p.onToggle(it.id)}
          />
          <span className={cn('text-box-trim truncate', it.mono && 'font-mono tabular-nums')}>
            {it.label}
          </span>
          {it.badge && (
            <Badge variant="outline" className="ml-auto shrink-0">
              {it.badge}
            </Badge>
          )}
        </label>
      );
    })}
  </div>
);

type FieldMeta = RO<'label'> &
  SO<'htmlFor' | 'error' | 'className'> & { required?: boolean; reserveError?: boolean };
export const Field = (p: FieldMeta & { children: RN }) => (
  <div className={cn('flex flex-col gap-2', p.className)}>
    {p.label && (
      <Label htmlFor={p.htmlFor} className="text-box-trim text-xs font-medium">
        {p.label}
        {p.required && <span className="ml-1 text-destructive">*</span>}
      </Label>
    )}
    {p.children}
    {(p.error || p.reserveError) && (
      <p aria-live="polite" className="min-h-4 text-xs leading-4 font-normal text-destructive">
        {p.error ?? ''}
      </p>
    )}
  </div>
);

export function TextField({
  label,
  error,
  reserveError,
  fieldClassName,
  required,
  id,
  multiline,
  rows,
  onChange,
  onValue,
  ...p
}: Omit<P<'input'>, 'onChange'> &
  Omit<FieldMeta, 'htmlFor' | 'className'> & {
    fieldClassName?: string;
    multiline?: boolean;
    rows?: number;
    onChange?: React.ChangeEventHandler<HTMLInputElement | HTMLTextAreaElement>;
    onValue?: (v: string) => void;
  }) {
  const h =
    onChange ??
    (onValue ? (e: { target: { value: string } }) => onValue(e.target.value) : undefined);
  return (
    <Field {...{ label, htmlFor: id, required, error, reserveError, className: fieldClassName }}>
      {multiline ? (
        <Textarea id={id} required={required} rows={rows} onChange={h} {...(p as P<'textarea'>)} />
      ) : (
        <Input id={id} required={required} onChange={h} {...p} />
      )}
    </Field>
  );
}

export function SearchBox(
  p: SO<'placeholder' | 'className'> & { value: string; onChange: (v: string) => void },
) {
  const { t } = useTranslation();
  return (
    <div className={cn('relative w-full sm:w-64', p.className)}>
      <I.Search className={C.srchI} />
      <Input
        value={p.value}
        onChange={(e) => p.onChange(e.target.value)}
        placeholder={p.placeholder}
        className="pl-9 pr-10"
      />
      <div
        className={cn(
          'absolute right-1 top-1/2 -translate-y-1/2',
          !p.value && 'pointer-events-none',
        )}
      >
        <Tooltip content={t('common.clear')} disabled={!p.value}>
          <button
            type="button"
            disabled={!p.value}
            tabIndex={p.value ? 0 : -1}
            aria-hidden={!p.value || undefined}
            onClick={() => p.onChange('')}
            aria-label={t('common.clear')}
            className={C.srchX}
          >
            <MorphIcon
              swapped={Boolean(p.value)}
              a={null}
              b={I.X}
              iconClassName="h-4 w-4 shrink-0"
            />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}
