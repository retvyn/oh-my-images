import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import postcssCascadeLayers from '@csstools/postcss-cascade-layers';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import postcss, { type Plugin as PostcssPlugin, type Rule } from 'postcss';
import { defineConfig, type Plugin } from 'vite';

function publicIconHashPlugin(): Plugin {
  const hashOf = (file: string) => {
    const p = path.resolve(import.meta.dirname, './public', file);
    if (!fs.existsSync(p)) return '';
    return crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex').slice(0, 8);
  };
  return {
    name: 'omi-public-icon-hash',
    transformIndexHtml(html) {
      const favSvgV = hashOf('favicon.svg');
      const favV = hashOf('favicon.png');
      const logoV = hashOf('logo.png');
      let out = html;
      if (favSvgV) out = out.replace('href="/favicon.svg"', `href="/favicon.svg?v=${favSvgV}"`);
      if (favV) out = out.replace('href="/favicon.png"', `href="/favicon.png?v=${favV}"`);
      if (logoV) out = out.replace('href="/logo.png"', `href="/logo.png?v=${logoV}"`);
      return out;
    },
  };
}

function extractColorMixBase(inner: string): string | null {
  const args: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < inner.length; i++) {
    const ch = inner[i];
    if (ch === '(') depth += 1;
    else if (ch === ')') depth = Math.max(0, depth - 1);
    else if (ch === ',' && depth === 0) {
      args.push(inner.slice(start, i).trim());
      start = i + 1;
    }
  }
  args.push(inner.slice(start).trim());
  const second = args[1];
  if (!second) return null;
  const base = second.replace(/\s+\d+(?:\.\d+)?%\s*$/, '').trim();
  if (!base) return null;
  return /^currentcolor$/i.test(base) ? 'currentColor' : base;
}

function extractColorMixFallback(value: string): string {
  const lower = value.toLowerCase();
  let out = '';
  let cursor = 0;
  while (cursor < value.length) {
    const idx = lower.indexOf('color-mix(', cursor);
    if (idx === -1) {
      out += value.slice(cursor);
      break;
    }
    out += value.slice(cursor, idx);
    let depth = 0;
    let end = -1;
    for (let i = idx + 'color-mix'.length; i < value.length; i++) {
      if (value[i] === '(') depth += 1;
      else if (value[i] === ')') {
        depth -= 1;
        if (depth === 0) {
          end = i;
          break;
        }
      }
    }
    if (end === -1) {
      out += value.slice(idx);
      break;
    }
    const inner = value.slice(idx + 'color-mix('.length, end);
    const base = extractColorMixBase(inner);
    out += base ?? value.slice(idx, end + 1);
    cursor = end + 1;
  }
  return out;
}

function pctToUnitless(val: string): string {
  const m = val.trim().match(/^(-?\d+(?:\.\d+)?)%$/);
  if (!m) return val.trim();
  return String(Number(m[1]) / 100);
}

function chrome95DownlevelPostcss(): PostcssPlugin {
  return {
    postcssPlugin: 'omi-chrome95-downlevel',
    Once(root) {
      root.walkRules((rule: Rule) => {
        let hasTransformProp = false;
        let hasTransform = false;
        let standaloneScaleVal: string | null = null;
        let standaloneTranslateVal: string | null = null;
        let standaloneRotateVal: string | null = null;

        const decls = (rule.nodes ?? []).filter((n) => n.type === 'decl');
        for (const node of decls) {
          if (node.prop === 'transform') hasTransform = true;
          if (node.prop === 'translate') {
            hasTransformProp = true;
            standaloneTranslateVal = node.value.trim();
          }
          if (node.prop === 'scale') {
            hasTransformProp = true;
            standaloneScaleVal = node.value.trim();
          }
          if (node.prop === 'rotate') {
            hasTransformProp = true;
            standaloneRotateVal = node.value.trim();
          }
          if (node.prop === '--tw-scale-x' || node.prop === '--tw-scale-y') {
            node.value = pctToUnitless(node.value);
          }

          if (/(\d+(?:\.\d+)?)dvh\b/.test(node.value)) {
            const fallbackVal = node.value.replace(/(\d+(?:\.\d+)?)dvh\b/g, '$1vh');
            const prev = node.prev();
            const already =
              prev && prev.type === 'decl' && prev.prop === node.prop && prev.value === fallbackVal;
            if (!already) {
              node.cloneBefore({ value: fallbackVal });
            }
          }

          if (node.value.toLowerCase().includes('color-mix(')) {
            const fallbackVal = extractColorMixFallback(node.value);
            if (fallbackVal && fallbackVal !== node.value) {
              const prev = node.prev();
              const already =
                prev &&
                prev.type === 'decl' &&
                prev.prop === node.prop &&
                !prev.value.toLowerCase().includes('color-mix(');
              if (!already) {
                node.cloneBefore({ value: fallbackVal });
              }
            }
          }
        }

        if (hasTransformProp && !hasTransform) {
          if (standaloneScaleVal && !standaloneScaleVal.includes('var(--tw-scale-')) {
            const parts = standaloneScaleVal.split(/\s+/).map(pctToUnitless);
            const sx = parts[0] ?? '1';
            const sy = parts[1] ?? sx;
            rule.append({ prop: '--tw-scale-x', value: sx });
            rule.append({ prop: '--tw-scale-y', value: sy });
          }
          if (standaloneTranslateVal && !standaloneTranslateVal.includes('var(--tw-translate-')) {
            const parts = standaloneTranslateVal.split(/\s+/);
            const tx = parts[0] ?? '0';
            const ty = parts[1] ?? '0';
            rule.append({ prop: '--tw-translate-x', value: tx });
            rule.append({ prop: '--tw-translate-y', value: ty });
          }
          if (standaloneRotateVal && !standaloneRotateVal.includes('var(--tw-rotate')) {
            const rot = standaloneRotateVal === 'none' ? '0deg' : standaloneRotateVal;
            rule.append({ prop: '--tw-rotate', value: rot });
          }
          rule.walkDecls(/^(translate|scale|rotate)$/, (d) => {
            d.remove();
          });
          rule.append({
            prop: 'transform',
            value:
              'translate(var(--tw-translate-x, 0), var(--tw-translate-y, 0)) rotate(var(--tw-rotate, 0deg)) scale(var(--tw-scale-x, 1), var(--tw-scale-y, 1))',
          });
        }
      });
    },
  };
}

function chrome95CssCompatPlugin(): Plugin {
  const processor = postcss([postcssCascadeLayers(), chrome95DownlevelPostcss()]);
  return {
    name: 'omi-chrome95-css-compat',
    enforce: 'post',
    async generateBundle(_options, bundle) {
      for (const asset of Object.values(bundle)) {
        if (asset.type !== 'asset' || !asset.fileName.endsWith('.css')) continue;
        const source =
          typeof asset.source === 'string'
            ? asset.source
            : Buffer.from(asset.source).toString('utf8');
        const result = await processor.process(source, { from: asset.fileName });
        asset.source = result.css;
      }
    },
  };
}

export default defineConfig({
  plugins: [react(), tailwindcss(), publicIconHashPlugin(), chrome95CssCompatPlugin()],
  resolve: {
    tsconfigPaths: true,
  },
  server: {
    port: 5173,
    strictPort: false,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:8080',
        changeOrigin: true,
      },
      '/install': {
        target: 'http://127.0.0.1:8080',
        changeOrigin: true,
      },
      '/i/': {
        target: 'http://127.0.0.1:8080',
        changeOrigin: true,
      },
    },
  },
  build: {
    target: ['chrome95', 'es2020'],
    cssTarget: 'chrome95',
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: 'react-vendor',
              test: /node_modules[/\\](react|react-dom|react-router|scheduler)[/\\]/,
              priority: 30,
            },
            {
              name: 'icons',
              test: /node_modules[/\\]lucide-react[/\\]/,
              minShareCount: 2,
              priority: 20,
            },
          ],
        },
      },
    },
  },
});
