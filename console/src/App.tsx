import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { Navigate, Route, Routes, useLocation, useSearchParams } from 'react-router-dom';

import { useAuth, useMe } from './auth/AuthProvider';
import { loginPath } from './auth/session';
import { Notice } from './pages/kit/Failure';
import { LanguageSwitch } from './shell/LanguageSwitch';
import { Layout, PageGate } from './shell/Layout';
import { Login } from './shell/Login';
import { offeredSections, pageElement } from './pages/registry';
import { landingPath, pages, publicPageIds } from './routes';
import { legacyPageRedirect } from './routes/legacy';

function Landing() {
  const { can, me } = useMe();
  const [params] = useSearchParams();
  return <Navigate to={legacyPageRedirect(params) ?? landingPath(can, me?.navigation)} replace />;
}

function Protected() {
  const { t } = useTranslation();
  const { status } = useAuth();
  const location = useLocation();
  if (status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (status === 'error') {
    return (
      <Notice level="error" role="alert">
        {t('shell.failed')}
      </Notice>
    );
  }
  if (status === 'anonymous') {
    return <Navigate to={loginPath(`${location.pathname}${location.search}`)} replace />;
  }
  return <Layout sectionsFor={offeredSections} />;
}

function PublicFrame({ children }: { children: ReactNode }) {
  return (
    <>
      <div className="public-bar">
        <LanguageSwitch />
      </div>
      {children}
    </>
  );
}

export function App() {
  const { t } = useTranslation();
  return (
    <Routes>
      <Route
        path="/login"
        element={
          <PublicFrame>
            <Login />
          </PublicFrame>
        }
      />
      {pages
        .filter((page) => publicPageIds.has(page.id))
        .map((page) => (
          <Route
            key={page.id}
            path={page.path}
            element={
              <PublicFrame>
                <main id="main" className="public" tabIndex={-1}>
                  {pageElement(page)}
                </main>
              </PublicFrame>
            }
          />
        ))}
      <Route element={<Protected />}>
        <Route index element={<Landing />} />
        {pages
          .filter((page) => page.id !== 'login' && !publicPageIds.has(page.id))
          .map((page) => (
            <Route
              key={page.id}
              path={page.path}
              element={<PageGate id={page.id}>{pageElement(page)}</PageGate>}
            />
          ))}
        <Route
          path="*"
          element={
            <Notice level="error" role="alert">
              {t('shell.notFound')}
            </Notice>
          }
        />
      </Route>
    </Routes>
  );
}
