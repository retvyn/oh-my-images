import * as React from 'react';
import { Link } from 'react-router';
import * as I from '@/components/ui/icons';
import { prefetchRoute } from '@/lib/prefetch';
import type { HomeFeatureIcon } from '@/lib/types';
import { cn, isSafeHttpUrl, isSafeInternalPath, isSafeUrl, safeCssUrl } from '@/lib/utils';

type IconCmp = React.ComponentType<{ className?: string }>;

const HOME_ICON_MAP: Record<HomeFeatureIcon, IconCmp> = {
  upload: I.Upload,
  images: I.Images,
  folder: I.FolderOpen,
  share: I.Share2,
  key: I.KeyRound,
  'hard-drive': I.HardDrive,
  shield: I.Shield,
  sparkles: I.Sparkles,
  zap: I.Zap,
  compass: I.Compass,
  globe: I.Globe,
  layers: I.Layers,
};

const isHomeIcon = (name: string): name is HomeFeatureIcon => Object.hasOwn(HOME_ICON_MAP, name);

export function resolveHomeIcon(name?: string | null): IconCmp {
  return name && isHomeIcon(name) ? HOME_ICON_MAP[name] : I.Sparkles;
}

export function createKeyPool(): (base: string) => string {
  const seen = new Map<string, number>();
  return (base: string) => {
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    return `${n}:${base}`;
  };
}

export type ParsedHref = { kind: 'internal' | 'external'; href: string };

const UTF8_ENCODER = new TextEncoder();
const UNSAFE_HREF_CHARS = /[\p{Cc}\s\\]/u;

export function parseSafeHref(raw?: string | null): ParsedHref | null {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s || UTF8_ENCODER.encode(s).length > 512 || UNSAFE_HREF_CHARS.test(s)) return null;
  if (isSafeInternalPath(s)) return { kind: 'internal', href: s };
  if (isSafeHttpUrl(s)) return { kind: 'external', href: s };
  return null;
}

export type SafeBackgroundMedia =
  { kind: 'video'; url: string } | { kind: 'image'; url: string; cssUrl: string };

const UNSAFE_MEDIA_CHARS = /["'()\\\r\n]/;

export function parseSafeBackgroundMedia(raw?: string | null): SafeBackgroundMedia | null {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s || !isSafeUrl(s) || UNSAFE_MEDIA_CHARS.test(s)) return null;
  const path = s.split(/[?#]/, 1)[0] ?? '';
  if (/\.(mp4|webm)$/i.test(path)) {
    return { kind: 'video', url: encodeURI(s) };
  }
  const cssUrl = safeCssUrl(s);
  if (!cssUrl) return null;
  return { kind: 'image', url: encodeURI(s), cssUrl };
}

export function SafeActionLink(p: {
  href: ParsedHref;
  state?: unknown;
  className?: string;
  children: React.ReactNode;
}) {
  if (p.href.kind === 'internal') {
    const target = p.href.href;
    return (
      <Link
        to={target}
        state={p.state}
        onPointerEnter={() => prefetchRoute(target)}
        onFocus={() => prefetchRoute(target)}
        className={p.className}
      >
        {p.children}
      </Link>
    );
  }
  return (
    <a href={p.href.href} target="_blank" rel="noopener noreferrer" className={p.className}>
      {p.children}
    </a>
  );
}

const INLINE_RE = /(\[([^\]]+)\]\(([^)\s]+)\)|`([^`]+)`|\*\*([^*]+)\*\*|\*([^*]+)\*)/g;

function renderInline(text: string, keyPrefix: string): React.ReactNode[] {
  const nodes: React.ReactNode[] = [];
  let last = 0;
  let idx = 0;
  INLINE_RE.lastIndex = 0;
  let match = INLINE_RE.exec(text);
  while (match !== null) {
    if (match.index > last) {
      nodes.push(text.slice(last, match.index));
    }
    const key = `${keyPrefix}-${idx++}`;
    const linkLabel = match[2];
    const linkHref = match[3];
    const codeText = match[4];
    const boldText = match[5];
    const italicText = match[6];
    if (linkLabel !== undefined && linkHref !== undefined) {
      const safe = parseSafeHref(linkHref);
      if (safe) {
        nodes.push(
          <SafeActionLink
            key={key}
            href={safe}
            className="font-medium text-foreground underline decoration-border underline-offset-4 transition-colors hover:decoration-foreground"
          >
            {linkLabel}
          </SafeActionLink>,
        );
      } else {
        nodes.push(<React.Fragment key={key}>{linkLabel}</React.Fragment>);
      }
    } else if (codeText !== undefined) {
      nodes.push(
        <code
          key={key}
          className="rounded-xs border border-border bg-muted px-1 font-mono text-xs text-foreground"
        >
          {codeText}
        </code>,
      );
    } else if (boldText !== undefined) {
      nodes.push(
        <strong key={key} className="font-semibold text-foreground">
          {boldText}
        </strong>,
      );
    } else if (italicText !== undefined) {
      nodes.push(
        <em key={key} className="italic">
          {italicText}
        </em>,
      );
    }
    last = match.index + match[0].length;
    match = INLINE_RE.exec(text);
  }
  if (last < text.length) {
    nodes.push(text.slice(last));
  }
  return nodes;
}

type MdBlock =
  | { kind: 'h'; level: 2 | 3 | 4; text: string }
  | { kind: 'p'; lines: string[] }
  | { kind: 'ul'; items: string[] }
  | { kind: 'ol'; items: string[] }
  | { kind: 'quote'; lines: string[] }
  | { kind: 'code'; lines: string[] }
  | { kind: 'hr' };

function parseMarkdownBlocks(raw: string): MdBlock[] {
  const lines = raw.replace(/\r\n?/g, '\n').split('\n');
  const blocks: MdBlock[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i] ?? '';
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    if (trimmed.startsWith('```')) {
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !(lines[i] ?? '').trim().startsWith('```')) {
        codeLines.push(lines[i] ?? '');
        i += 1;
      }
      if (i < lines.length) i += 1;
      blocks.push({ kind: 'code', lines: codeLines });
      continue;
    }

    if (/^([-*_])\1{2,}$/.test(trimmed)) {
      blocks.push({ kind: 'hr' });
      i += 1;
      continue;
    }

    const heading = trimmed.match(/^(#{1,3})\s+(.+)$/);
    if (heading?.[1] && heading[2]) {
      const level = Math.min(4, heading[1].length + 1) as 2 | 3 | 4;
      blocks.push({ kind: 'h', level, text: heading[2].trim() });
      i += 1;
      continue;
    }

    if (trimmed.startsWith('> ')) {
      const quoteLines: string[] = [];
      while (i < lines.length && (lines[i] ?? '').trim().startsWith('> ')) {
        quoteLines.push((lines[i] ?? '').trim().slice(2));
        i += 1;
      }
      blocks.push({ kind: 'quote', lines: quoteLines });
      continue;
    }

    if (/^[-*+]\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^[-*+]\s+/.test((lines[i] ?? '').trim())) {
        items.push((lines[i] ?? '').trim().replace(/^[-*+]\s+/, ''));
        i += 1;
      }
      blocks.push({ kind: 'ul', items });
      continue;
    }

    if (/^\d+\.\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s+/.test((lines[i] ?? '').trim())) {
        items.push((lines[i] ?? '').trim().replace(/^\d+\.\s+/, ''));
        i += 1;
      }
      blocks.push({ kind: 'ol', items });
      continue;
    }

    const pLines: string[] = [];
    while (i < lines.length) {
      const cur = (lines[i] ?? '').trim();
      if (
        !cur ||
        cur.startsWith('```') ||
        /^([-*_])\1{2,}$/.test(cur) ||
        /^#{1,3}\s+/.test(cur) ||
        cur.startsWith('> ') ||
        /^[-*+]\s+/.test(cur) ||
        /^\d+\.\s+/.test(cur)
      ) {
        break;
      }
      pLines.push(cur);
      i += 1;
    }
    if (pLines.length) {
      blocks.push({ kind: 'p', lines: pLines });
    } else {
      i += 1;
    }
  }

  return blocks;
}

export function SafeMarkdown(p: { content: string; compact?: boolean; className?: string }) {
  const blocks = React.useMemo(() => parseMarkdownBlocks(p.content), [p.content]);
  if (!blocks.length) return null;
  const textCls = p.compact ? 'text-xs leading-relaxed' : 'text-sm leading-7';

  const nextBlockKey = createKeyPool();

  return (
    <div
      className={cn(
        p.compact ? 'space-y-2' : 'space-y-4',
        'text-secondary-foreground',
        p.className,
      )}
    >
      {blocks.map((b) => {
        const sig =
          b.kind === 'hr'
            ? 'hr'
            : b.kind === 'h'
              ? `h${b.level}:${b.text}`
              : b.kind === 'ul' || b.kind === 'ol'
                ? `${b.kind}:${b.items.join('\n')}`
                : `${b.kind}:${b.lines.join('\n')}`;
        const k = `md-${nextBlockKey(sig)}`;
        if (b.kind === 'hr') return <hr key={k} className="border-border" />;
        if (b.kind === 'h') {
          if (b.level === 2) {
            return (
              <h2
                key={k}
                className={cn(
                  'type-heading',
                  p.compact ? 'text-sm font-semibold' : 'text-subheading',
                  'text-foreground',
                )}
              >
                {renderInline(b.text, k)}
              </h2>
            );
          }
          if (b.level === 3) {
            return (
              <h3
                key={k}
                className={cn(
                  'type-heading',
                  p.compact ? 'text-xs font-semibold' : 'text-body font-semibold',
                  'text-foreground',
                )}
              >
                {renderInline(b.text, k)}
              </h3>
            );
          }
          return (
            <h4
              key={k}
              className={cn('font-semibold text-foreground', p.compact ? 'text-xs' : 'text-sm')}
            >
              {renderInline(b.text, k)}
            </h4>
          );
        }
        if (b.kind === 'code') {
          return (
            <pre
              key={k}
              className={cn(
                'overflow-x-auto rounded-md border border-border bg-muted font-mono text-xs text-foreground',
                p.compact ? 'p-2' : 'p-4',
              )}
            >
              <code>{b.lines.join('\n')}</code>
            </pre>
          );
        }
        if (b.kind === 'quote') {
          const nextLine = createKeyPool();
          return (
            <blockquote key={k} className={cn('border-l border-border pl-4', textCls)}>
              {b.lines.map((ln) => {
                const lk = `${k}-q-${nextLine(ln)}`;
                return <p key={lk}>{renderInline(ln, lk)}</p>;
              })}
            </blockquote>
          );
        }
        if (b.kind === 'ul') {
          const nextItem = createKeyPool();
          return (
            <ul key={k} className={cn('list-disc space-y-1 pl-5', textCls)}>
              {b.items.map((it) => {
                const lk = `${k}-u-${nextItem(it)}`;
                return <li key={lk}>{renderInline(it, lk)}</li>;
              })}
            </ul>
          );
        }
        if (b.kind === 'ol') {
          const nextItem = createKeyPool();
          return (
            <ol key={k} className={cn('list-decimal space-y-1 pl-5', textCls)}>
              {b.items.map((it) => {
                const lk = `${k}-o-${nextItem(it)}`;
                return <li key={lk}>{renderInline(it, lk)}</li>;
              })}
            </ol>
          );
        }
        const nextLine = createKeyPool();
        return (
          <p key={k} className={cn('text-pretty', textCls)}>
            {b.lines.map((ln, li) => {
              const lk = `${k}-p-${nextLine(ln)}`;
              return (
                <React.Fragment key={lk}>
                  {li > 0 && <br />}
                  {renderInline(ln, lk)}
                </React.Fragment>
              );
            })}
          </p>
        );
      })}
    </div>
  );
}
