import '@/styles/index.css';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from '@/App';
import { i18nReady } from '@/lib/i18n';

const rootElement = document.getElementById('root');
if (!rootElement) throw new Error('Root element #root not found in document');

// App module evaluation already kicked off /configs + the route chunk; only the locale gates paint.
void i18nReady.finally(() =>
  createRoot(rootElement).render(
    <StrictMode>
      <App />
    </StrictMode>,
  ),
);
