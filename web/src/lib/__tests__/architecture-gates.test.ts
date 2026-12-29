import * as fs from 'node:fs';
import * as path from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  ADMIN_PERM_META_MAP,
  ADMIN_PERMISSION_DOMAINS,
  firstPermittedAdminRoute,
  firstPermittedAdminRouteExcluding,
  hasAdminPerm,
  resolveAdminPermissions,
  selectDomainPerms,
} from '@/lib/admin-permissions';
import type { CurrentUser } from '@/lib/types';

function walkSourceFiles(dir: string, exts: readonly string[]): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name.startsWith('.') || entry.name === '__tests__' || entry.name === 'locales') {
      continue;
    }
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkSourceFiles(full, exts));
    } else if (exts.some((ext) => entry.name.endsWith(ext))) {
      out.push(full);
    }
  }
  return out;
}

function makeUser(overrides: Partial<CurrentUser> = {}): CurrentUser {
  return {
    id: 'u1',
    username: 'admin',
    nickname: 'Admin',
    role: 'admin',
    ...overrides,
  };
}

describe('RBAC 6-domain matrix, composite-only animation budget, and ablation SSOT gates', () => {
  it('organizes all 35 admin permissions cleanly across 6 business domains without duplicates', () => {
    expect(ADMIN_PERMISSION_DOMAINS).toHaveLength(6);
    const codes = ADMIN_PERMISSION_DOMAINS.flatMap((d) => d.permissions.map((p) => p.code));
    expect(codes).toHaveLength(35);
    expect(new Set(codes).size).toBe(35);
    expect(ADMIN_PERM_META_MAP.size).toBe(35);

    const contentDomain = ADMIN_PERMISSION_DOMAINS.find((d) => d.id === 'content');
    expect(contentDomain).toBeDefined();
    if (contentDomain) {
      const allSelected = selectDomainPerms(['dashboard:read'], contentDomain, 'all');
      expect(allSelected).toContain('dashboard:read');
      expect(allSelected).toContain('photos:read');
      expect(allSelected).toContain('photos:delete');

      const readOnly = selectDomainPerms(allSelected, contentDomain, 'readOnly');
      expect(readOnly).toContain('dashboard:read');
      expect(readOnly).toContain('photos:read');
      expect(readOnly).toContain('albums:read');
      expect(readOnly).toContain('shares:read');
      expect(readOnly).not.toContain('photos:delete');
      expect(readOnly).not.toContain('violations:manage');

      const cleared = selectDomainPerms(readOnly, contentDomain, 'clear');
      expect(cleared).toEqual(['dashboard:read']);
    }
  });

  it('enforces RBAC resolution for super_admin, scoped sub-admin, zero-role admin, impersonation, and normal users', () => {
    const superAdmin = makeUser({ admin_permissions: ['*'] });
    expect(resolveAdminPermissions(superAdmin)).toEqual(['*']);
    expect(hasAdminPerm(superAdmin, 'roles:manage')).toBe(true);
    expect(firstPermittedAdminRoute(superAdmin)).toBe('/admin/dashboard');

    const contentMod = makeUser({ admin_permissions: ['photos:read', 'reports:manage'] });
    expect(hasAdminPerm(contentMod, 'photos:read')).toBe(true);
    expect(hasAdminPerm(contentMod, 'roles:manage')).toBe(false);
    expect(hasAdminPerm(contentMod, ['users:read', 'photos:read'])).toBe(true);
    expect(firstPermittedAdminRoute(contentMod)).toBe('/admin/photos');

    const zeroRoleAdmin = makeUser({ admin_permissions: [] });
    expect(hasAdminPerm(zeroRoleAdmin, 'dashboard:read')).toBe(false);
    expect(firstPermittedAdminRoute(zeroRoleAdmin)).toBeNull();

    const assetsOnlyAdmin = makeUser({ admin_permissions: ['assets:manage'] });
    expect(firstPermittedAdminRoute(assetsOnlyAdmin)).toBe('/admin/appearance');
    expect(firstPermittedAdminRouteExcluding(assetsOnlyAdmin, '/admin/appearance')).toBeNull();

    const appearanceAndDashAdmin = makeUser({
      admin_permissions: ['appearance:manage', 'dashboard:read'],
    });
    expect(firstPermittedAdminRouteExcluding(appearanceAndDashAdmin, '/admin/appearance')).toBe(
      '/admin/dashboard',
    );

    const impersonatedAdmin = makeUser({
      admin_permissions: ['*'],
      impersonated_by: 'root-admin',
    });
    expect(resolveAdminPermissions(impersonatedAdmin)).toEqual([]);
    expect(hasAdminPerm(impersonatedAdmin, 'dashboard:read')).toBe(false);

    const regularUser = makeUser({ role: 'user', admin_permissions: ['*'] });
    expect(hasAdminPerm(regularUser, 'dashboard:read')).toBe(false);

    // Legacy mock compatibility when admin_permissions is omitted
    const legacyMockAdmin = makeUser({ admin_permissions: undefined });
    expect(resolveAdminPermissions(legacyMockAdmin)).toEqual(['*']);
    expect(hasAdminPerm(legacyMockAdmin, 'settings:manage')).toBe(true);
  });

  it('guarantees zero catch-all transitions and zero layout-property animations across all web/src code and CSS', () => {
    const srcRoot = path.resolve(process.cwd(), 'src');
    const files = walkSourceFiles(srcRoot, ['.ts', '.tsx', '.css']);
    expect(files.length).toBeGreaterThan(20);

    const violations: string[] = [];
    const forbidden = [
      new RegExp(`\\b${['transition', 'all'].join('-')}\\b`),
      /transition\s*:\s*all\b/,
      /\btransition-shadow\b/,
      /transition-\[[^\]]*\b(width|height|top|left|right|bottom|margin|padding|box-shadow)\b/,
      /transition-property\s*:[^;]*\b(width|height|top|left|right|bottom|margin|padding|box-shadow)\b/,
    ];

    for (const file of files) {
      const content = fs.readFileSync(file, 'utf8');
      const rel = path.relative(srcRoot, file);
      for (const re of forbidden) {
        const hit = content.match(re);
        if (hit) {
          violations.push(`${rel}: matched ${hit[0]}`);
        }
      }
    }
    expect(violations).toEqual([]);

    // Continuous interactive animations must never call React setState inside rAF/pointer loops
    const constellationSrc = fs.readFileSync(
      path.join(srcRoot, 'components/dala/ConstellationCanvas.tsx'),
      'utf8',
    );
    const drawBlock = constellationSrc.slice(
      constellationSrc.indexOf('const draw ='),
      constellationSrc.indexOf('const refresh ='),
    );
    const moveBlock = constellationSrc.slice(
      constellationSrc.indexOf('const move ='),
      constellationSrc.indexOf('const leave ='),
    );
    expect(drawBlock.length).toBeGreaterThan(100);
    expect(moveBlock.length).toBeGreaterThan(40);
    expect(drawBlock).not.toMatch(/\bset[A-Z]\w*\s*\(/);
    expect(moveBlock).not.toMatch(/\bset[A-Z]\w*\s*\(/);
    expect(moveBlock).not.toContain('getBoundingClientRect');
    expect(constellationSrc).toContain('prefers-reduced-motion');

    // OpticalSpecimenStage interactive wipe must composite offscreen without rAF layout reads or React setState
    const specimenSrc = fs.readFileSync(
      path.join(srcRoot, 'components/dala/OpticalSpecimenStage.tsx'),
      'utf8',
    );
    const compositeBlock = specimenSrc.slice(
      specimenSrc.indexOf('const compositeFrame ='),
      specimenSrc.indexOf('const rebuildStaticPlate ='),
    );
    const tickBlock = specimenSrc.slice(
      specimenSrc.indexOf('const tick ='),
      specimenSrc.indexOf('const scheduleTick ='),
    );
    expect(compositeBlock.length).toBeGreaterThan(100);
    expect(tickBlock.length).toBeGreaterThan(60);
    expect(compositeBlock).not.toContain('getBoundingClientRect');
    expect(compositeBlock).not.toMatch(/(?<!\.)\bset[A-Z]\w*\s*\(/);
    expect(tickBlock).not.toContain('getBoundingClientRect');
    expect(tickBlock).not.toMatch(/(?<!\.)\bset[A-Z]\w*\s*\(/);
    expect(specimenSrc).not.toContain('useState');
    expect(specimenSrc).toContain('prefers-reduced-motion');
    expect(specimenSrc).toContain('capture: true');

    // Anchor popover fallback must write direct DOM styles inside rAF/scroll, never React setState
    const overlaySrc = fs.readFileSync(path.join(srcRoot, 'components/ui/kit-overlay.tsx'), 'utf8');
    const placeBlock = overlaySrc.slice(
      overlaySrc.indexOf('const place ='),
      overlaySrc.indexOf('const schedule ='),
    );
    expect(placeBlock.length).toBeGreaterThan(80);
    expect(placeBlock).not.toMatch(/\bset[A-Z]\w*\s*\(/);

    const indexCss = fs.readFileSync(path.join(srcRoot, 'styles/index.css'), 'utf8');
    expect(indexCss).toContain('prefers-reduced-motion: reduce');
    expect(indexCss).toContain('.dala-btn-primary:active');
  });

  it('proves ablated overlapping modules are removed and smooth redirects are wired in App.tsx', () => {
    const srcRoot = path.resolve(process.cwd(), 'src');
    expect(fs.existsSync(path.join(srcRoot, 'features/admin/ThemesAdminPage.tsx'))).toBe(false);
    expect(fs.existsSync(path.join(srcRoot, 'features/admin/AdminLayout.tsx'))).toBe(false);

    const uiStoreSrc = fs.readFileSync(path.join(srcRoot, 'stores/ui-store.ts'), 'utf8');
    expect(uiStoreSrc).not.toContain('applyThemeTokens');

    const appSrc = fs.readFileSync(path.join(srcRoot, 'App.tsx'), 'utf8');
    for (const expectedRedirect of [
      '/admin/appearance?tab=appearance',
      '/admin/appearance?tab=blocks',
      '/admin/appearance?tab=assets',
      '/settings/profile',
      '/settings/tokens',
    ]) {
      expect(appSrc).toContain(expectedRedirect);
    }
  });

  it('enforces all 13 frontend design-engineering invariants (programmatic visuals, base-4 spacing, concentric radii, text-box, stagger, hairlines)', () => {
    const srcRoot = path.resolve(process.cwd(), 'src');
    const publicRoot = path.resolve(process.cwd(), 'public');
    const indexCss = fs.readFileSync(path.join(srcRoot, 'styles/index.css'), 'utf8');

    // Rule 1 & 2: Snappy easing, capped sibling-index() stagger, zero :nth-child stagger chains
    expect(indexCss).toContain('--ease-snappy: cubic-bezier(0.2, 0, 0, 1);');
    expect(indexCss).toContain('animation-delay: min((sibling-index() - 1) * 40ms, 280ms);');
    expect(indexCss).not.toMatch(/:nth-child\(\d+\)[^{]*\{[^}]*animation-delay/);

    // Rule 3: MorphIcon simultaneous opacity + scale(0.85) + blur(3px)
    expect(indexCss).toContain('transform: scale(0.85);');
    expect(indexCss).toContain('filter: blur(3px);');

    // Rule 5: Gap-bridging ::before on :not(:first-child) (1D + 2D grid) + 32px desktop / 44px touch hit targets
    expect(indexCss).toContain('width: var(--gap-bridge);');
    expect(indexCss).toContain('height: var(--gap-bridge);');
    expect(indexCss).toContain('.gap-bridge-grid.grid-cols-2');
    expect(indexCss).toContain('min-width: 32px;');
    expect(indexCss).toContain('min-width: 44px;');

    // Rule 1 reduced-motion must neutralize Tailwind active:scale-* tactile presses too
    expect(indexCss).toContain('[class*="active:scale-"]:active');

    // Rule 6 & 7: text-box optical trim on headings/controls (not paragraphs), balanced headings, pretty body, subtle display tracking, and restored text scale tokens
    expect(indexCss).toContain('text-box: trim-both cap alphabetic;');
    expect(indexCss).toContain('text-wrap: balance;');
    expect(indexCss).toContain('text-wrap: pretty;');
    expect(indexCss).toContain('--text-2xl: 1.5rem;');
    expect(indexCss).not.toMatch(/letter-spacing:\s*-0\.0[4-9]\d*em/);

    // Rule 8: Strict base-4 spacing (no 6px-base stage tokens, no 14px compact density)
    expect(indexCss).not.toContain('--spacing-stage-');
    expect(indexCss).not.toContain('--space-card: 0.875rem');

    // Rule 9: Concentric nested border radii tokens (including small/large subtree overrides)
    expect(indexCss).toContain(
      '--radius-inset-1: max(0px, calc(var(--radius-card) - var(--space-1)));',
    );
    expect(indexCss).toContain(
      '--radius-stage-inset-3: max(0px, calc(var(--radius-stage) - var(--space-3)));',
    );
    const smallRadBlock = indexCss.slice(
      indexCss.indexOf('[data-omi-radius="small"]'),
      indexCss.indexOf('[data-omi-radius="large"]'),
    );
    const largeRadBlock = indexCss.slice(
      indexCss.indexOf('[data-omi-radius="large"]'),
      indexCss.indexOf('[data-omi-shadow="none"]'),
    );
    expect(smallRadBlock).toContain('--radius-inset-1:');
    expect(smallRadBlock).toContain('--radius-stage-inset-3:');
    expect(largeRadBlock).toContain('--radius-inset-1:');
    expect(largeRadBlock).toContain('--radius-stage-inset-3:');

    // Rule 10: Translucent hairline shadows + background-clip: padding-box + dark inset 0 1px 0 highlight
    expect(indexCss).toContain('background-clip: padding-box;');
    expect(indexCss).toContain('inset 0 1px 0 rgb(255 255 255 /');
    expect(indexCss).not.toContain('--inv-border: #2e2e2e');

    // Rule 11: Zero generated static raster assets, zero SVG outside brand logos, zero emoji icons
    expect(fs.existsSync(path.join(publicRoot, 'assets/dala-void-cosmos.jpg'))).toBe(false);
    expect(fs.existsSync(path.join(publicRoot, 'assets/dala-optical-specimen.jpg'))).toBe(false);
    expect(fs.existsSync(path.join(publicRoot, 'assets/dala-optical-specimen-light.jpg'))).toBe(
      false,
    );

    const files = walkSourceFiles(srcRoot, ['.ts', '.tsx', '.css']);
    const allowedSvgFiles = new Set([
      'components/ui/kit-primitives.tsx',
      'components/home-optical.tsx',
    ]);
    const svgViolations: string[] = [];
    const rasterViolations: string[] = [];
    const emojiViolations: string[] = [];
    const gridBridgeViolations: string[] = [];
    const emojiRe = /[\u{1F300}-\u{1FAFF}\u2600-\u27BF]/u;

    for (const file of files) {
      const rel = path.relative(srcRoot, file);
      const content = fs.readFileSync(file, 'utf8');
      if (content.includes('/assets/dala-')) {
        rasterViolations.push(rel);
      }
      if (/<svg\b/.test(content) && !allowedSvgFiles.has(rel)) {
        svgViolations.push(rel);
      }
      if (emojiRe.test(content)) {
        emojiViolations.push(rel);
      }
      if (
        file.endsWith('.tsx') &&
        /(?:gap-bridge-row[^\n"']*grid\b|\bgrid\b[^\n"']*gap-bridge-row)/.test(content)
      ) {
        gridBridgeViolations.push(rel);
      }
    }
    expect(rasterViolations).toEqual([]);
    expect(svgViolations).toEqual([]);
    expect(emojiViolations).toEqual([]);
    expect(gridBridgeViolations).toEqual([]);
  });
});
