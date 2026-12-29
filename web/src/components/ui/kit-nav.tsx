import * as React from 'react';
import * as I from '@/components/ui/icons';
import {
  type IconLike,
  type OptInput,
  type RN,
  renderIcon,
  type SO,
} from '@/components/ui/kit-primitives';
import { cn } from '@/lib/utils';

const C = {
  sel: 'h-full w-full appearance-none rounded-md border border-input bg-input-bg pl-3 pr-8 text-foreground [background-clip:padding-box] transition-[border-color,background-color,color] duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 [&_option]:bg-popover [&_option]:text-popover-foreground',
  tabs: 'gap-bridge-row inline-flex items-center gap-1 border-b border-border text-muted-foreground',
  tab: 'hit-target text-box-trim relative -mb-px inline-flex h-9 items-center justify-center gap-2 whitespace-nowrap border-b-2 border-transparent px-3 text-sm font-medium transition-[color,border-color,transform] duration-150 ease-snappy active:scale-[0.98] hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring data-[state=active]:border-foreground data-[state=active]:text-foreground',
  segTrack:
    'inline-flex w-fit items-center divide-x divide-border overflow-hidden rounded-button border border-border bg-transparent [background-clip:padding-box]',
  segBtn:
    'hit-target text-box-trim relative inline-flex h-8 items-center justify-center gap-1 whitespace-nowrap px-3 text-xs font-medium transition-[background-color,color] duration-150 ease-snappy',
  segPillBtn:
    'hit-target text-box-trim relative inline-flex h-8 items-center justify-center gap-1 whitespace-nowrap rounded-full border px-3 text-xs font-medium transition-[background-color,border-color,color,transform] duration-150 ease-snappy active:scale-[0.98]',
};

export type SelectFieldProps<V extends string = string> = SO<
  'id' | 'placeholder' | 'className' | 'aria-label' | 'name'
> & {
  value: V;
  onChange: (v: V) => void;
  options: ReadonlyArray<OptInput<V>>;
  disabled?: boolean;
  required?: boolean;
};

export function SelectField<V extends string = string>(p: SelectFieldProps<V>) {
  const opts: ReadonlyArray<readonly [V, string]> = p.options.map((r) =>
    'value' in r ? ([r.value, r.label] as const) : r,
  );
  const hasCurrent = opts.some(([v]) => v === p.value);
  return (
    <div className={cn('relative flex h-9 w-full min-w-0 items-center text-sm', p.className)}>
      <select
        id={p.id}
        name={p.name}
        aria-label={p['aria-label']}
        disabled={p.disabled}
        required={p.required}
        value={p.value}
        onChange={(e) => {
          const hit = opts.find(([v]) => v === e.target.value);
          if (hit) p.onChange(hit[0]);
        }}
        className={cn(C.sel, !hasCurrent && p.placeholder && 'text-muted-foreground')}
      >
        {p.placeholder && !hasCurrent && (
          <option value="" disabled>
            {p.placeholder}
          </option>
        )}
        {opts.map(([v, label]) => (
          <option key={v} value={v}>
            {label}
          </option>
        ))}
      </select>
      <I.ChevronDown
        aria-hidden="true"
        className="pointer-events-none absolute right-2 h-4 w-4 shrink-0 text-muted-foreground"
      />
    </div>
  );
}

export type TabBarItem<V extends string = string> = {
  value: V;
  label: RN;
  icon?: IconLike;
  body?: RN;
};

export function TabBar<V extends string = string>(
  p: SO<'listCls' | 'contentCls'> & {
    value?: V;
    defaultValue?: V;
    onChange?: (v: V) => void;
    keepAlive?: boolean;
    items: ReadonlyArray<TabBarItem<V>>;
  },
) {
  const id = React.useId();
  const [inner, setInner] = React.useState<V | undefined>(p.defaultValue ?? p.items[0]?.value);
  const cur = p.value ?? inner;
  const body = p.items.find((it) => it.value === cur)?.body;
  const pick = (v: V) => {
    setInner(v);
    p.onChange?.(v);
  };
  return (
    <div className="w-full">
      <div role="tablist" className={cn(C.tabs, p.listCls)}>
        {p.items.map((it) => (
          <button
            key={it.value}
            id={`${id}-${it.value}`}
            type="button"
            role="tab"
            aria-selected={it.value === cur}
            data-state={it.value === cur ? 'active' : 'inactive'}
            onClick={() => pick(it.value)}
            className={C.tab}
          >
            {renderIcon(it.icon)}
            {it.label}
          </button>
        ))}
      </div>
      {p.keepAlive
        ? p.items.map(
            (it) =>
              it.body !== undefined && (
                <React.Activity key={it.value} mode={it.value === cur ? 'visible' : 'hidden'}>
                  <div
                    role="tabpanel"
                    aria-labelledby={`${id}-${it.value}`}
                    data-state={it.value === cur ? 'active' : 'inactive'}
                    className={cn('mt-3', p.contentCls)}
                  >
                    {it.body}
                  </div>
                </React.Activity>
              ),
          )
        : body !== undefined && (
            <div
              role="tabpanel"
              aria-labelledby={`${id}-${cur}`}
              data-state="active"
              className={cn('mt-3', p.contentCls)}
            >
              {body}
            </div>
          )}
    </div>
  );
}

export function SegSwitch<V extends string | number>(p: {
  value: V;
  onChange: (v: V) => void;
  items: ReadonlyArray<readonly [V, RN, IconLike?]>;
  pill?: boolean;
  className?: string;
  'aria-label'?: string;
}) {
  const name = React.useId();
  return (
    <div
      role="radiogroup"
      aria-label={p['aria-label']}
      className={cn(
        p.pill ? 'gap-bridge-row flex w-fit flex-wrap items-center gap-2' : C.segTrack,
        p.className,
      )}
    >
      {p.items.map(([v, label, icon]) => {
        const on = p.value === v;
        const cls = cn(
          p.pill ? C.segPillBtn : C.segBtn,
          'cursor-pointer has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring',
          !p.pill && 'has-[:focus-visible]:ring-inset',
          on
            ? p.pill
              ? 'border-border-strong bg-control-active text-control-active-foreground'
              : 'bg-muted text-foreground'
            : p.pill
              ? 'border-border bg-badge-surface text-secondary-foreground hover:border-border-strong hover:text-foreground'
              : 'bg-transparent text-muted-foreground hover:bg-subtle hover:text-foreground',
        );
        return (
          <label key={String(v)} className={cls}>
            <input
              type="radio"
              name={name}
              checked={on}
              onChange={() => p.onChange(v)}
              className="sr-only"
            />
            {renderIcon(icon)}
            {label}
          </label>
        );
      })}
    </div>
  );
}
