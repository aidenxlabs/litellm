import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { RouterProvider, createBrowserRouter } from 'react-router-dom';

import { App } from './App';
import { AuthProvider } from './auth/AuthProvider';
import {
  bindLanguageStorageSync,
  browserLanguages,
  initI18n,
  readStoredLanguage,
  resolveLanguage,
} from './i18n';
import { applyBrand, getFullUiConfig } from './pages/custom/uiConfig';
import './styles.css';

async function start() {
  const config = await getFullUiConfig()
    .then((reply) => reply.data)
    .catch(() => undefined);
  if (config !== undefined) applyBrand(config.brand);
  const initialLanguage = resolveLanguage({
    stored: readStoredLanguage(),
    siteDefault: config?.default_language,
    browserLanguages: browserLanguages(),
  });
  await initI18n(initialLanguage);
  bindLanguageStorageSync();
  const root = document.getElementById('root');
  if (root === null) throw new Error('index.html has no #root');
  // One route: `App` has the pages. A router of this kind can hold up a step back (`useBlocker`).
  const element = (
    <AuthProvider>
      <App />
    </AuthProvider>
  );
  const router = createBrowserRouter([{ path: '*', element: element }], { basename: '/ui' });
  createRoot(root).render(
    <StrictMode>
      <RouterProvider router={router} />
    </StrictMode>,
  );
}

void start();
