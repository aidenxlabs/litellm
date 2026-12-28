import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { RouterProvider, createBrowserRouter } from 'react-router-dom';

import { App } from './App';
import { AuthProvider } from './auth/AuthProvider';
import { initI18n } from './i18n';
import { applyBrand, getFullUiConfig } from './pages/custom/uiConfig';
import { LicenseProvider } from './shell/LicenseBanner';
import './styles.css';

async function start() {
  const config = await getFullUiConfig()
    .then((reply) => reply.data)
    .catch(() => undefined);
  if (config !== undefined) applyBrand(config.brand);
  await initI18n(config?.default_language ?? 'en');
  const root = document.getElementById('root');
  if (root === null) throw new Error('index.html has no #root');
  // One route: `App` has the pages. A router of this kind can hold up a step back (`useBlocker`).
  const element = (
    <LicenseProvider>
      <AuthProvider>
        <App />
      </AuthProvider>
    </LicenseProvider>
  );
  const router = createBrowserRouter([{ path: '*', element: element }], { basename: '/ui' });
  createRoot(root).render(
    <StrictMode>
      <RouterProvider router={router} />
    </StrictMode>,
  );
}

void start();
