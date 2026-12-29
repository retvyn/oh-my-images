import * as React from 'react';
import { useTranslation } from 'react-i18next';
import * as I from '@/components/ui/icons';
import {
  Button,
  type ButtonProps,
  type IconLike,
  renderIcon,
} from '@/components/ui/kit-primitives';
import { cn, copyToClipboard } from '@/lib/utils';
import { toast } from '@/stores/toast-store';

type MorphIconSwapProps = {
  swapped: boolean;
  a: IconLike;
  b: IconLike;
  states?: never;
  active?: never;
  className?: string;
  iconClassName?: string;
};

type MorphIconStatesProps<K extends string> = {
  states: Record<K, IconLike>;
  active: K;
  swapped?: never;
  a?: never;
  b?: never;
  className?: string;
  iconClassName?: string;
};

type MorphIconProps<K extends string = string> = MorphIconSwapProps | MorphIconStatesProps<K>;

export function MorphIcon<K extends string = string>(props: MorphIconProps<K>) {
  const { className, iconClassName = 'h-4 w-4 shrink-0' } = props;
  const entries: ReadonlyArray<readonly [string, IconLike, boolean]> =
    typeof props.swapped === 'boolean'
      ? [
          ['a', props.a, !props.swapped],
          ['b', props.b, props.swapped],
        ]
      : Object.entries<IconLike>(props.states).map(([k, ic]) => [k, ic, k === props.active]);

  return (
    <span className={cn('morph-icon-slot', className)}>
      {entries.map(([key, ic, isActive]) => (
        <span
          key={key}
          className="morph-icon-layer"
          data-active={String(isActive)}
          aria-hidden={!isActive || undefined}
        >
          {renderIcon(ic, iconClassName)}
        </span>
      ))}
    </span>
  );
}

type CopyButtonProps = Omit<ButtonProps, 'onClick' | 'icon'> & {
  value: string;
  description?: string;
  label?: string;
  copiedLabel?: string;
  flashMs?: number;
  icon?: IconLike;
  copiedIcon?: IconLike;
  iconClassName?: string;
  onCopied?: (value: string) => void;
};

export function CopyButton({
  value,
  description,
  label,
  copiedLabel,
  flashMs = 1400,
  icon = I.Copy,
  copiedIcon,
  iconClassName = 'h-4 w-4 shrink-0',
  onCopied,
  variant = 'ghost',
  size = 'icon-sm',
  children,
  'aria-label': ariaLabel,
  title,
  ...rest
}: CopyButtonProps) {
  const { t } = useTranslation();
  const [copied, setCopied] = React.useState(false);
  const timer = React.useRef<number | null>(null);
  React.useEffect(
    () => () => void (timer.current !== null && window.clearTimeout(timer.current)),
    [],
  );
  const resolvedLabel = copied ? (copiedLabel ?? t('common.copied')) : (label ?? t('common.copy'));

  const handleClick = React.useCallback(async () => {
    if (!(await copyToClipboard(value))) return;
    toast({ variant: 'success', title: t('common.copied'), description });
    setCopied(true);
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setCopied(false), flashMs);
    onCopied?.(value);
  }, [value, description, flashMs, onCopied, t]);

  return (
    <Button
      variant={variant}
      size={size}
      aria-label={ariaLabel ?? (children ? undefined : resolvedLabel)}
      title={title ?? (children ? undefined : resolvedLabel)}
      data-copied={copied ? 'true' : undefined}
      icon={
        <MorphIcon
          swapped={copied}
          a={icon}
          b={copiedIcon ?? <I.Check className={cn(iconClassName, 'text-success')} />}
          iconClassName={iconClassName}
        />
      }
      onClick={() => void handleClick()}
      {...rest}
    >
      {children}
    </Button>
  );
}
