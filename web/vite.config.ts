import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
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
      const favV = hashOf('favicon.png');
      const logoV = hashOf('logo.png');
      let out = html;
      if (favV) out = out.replace('href="/favicon.png"', `href="/favicon.png?v=${favV}"`);
      if (logoV) out = out.replace('href="/logo.png"', `href="/logo.png?v=${logoV}"`);
      return out;
    },
  };
}

export default defineConfig({
  plugins: [react(), tailwindcss(), publicIconHashPlugin()],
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
