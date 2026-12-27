import { Component } from 'react';
import type { ReactNode } from 'react';
import { withTranslation } from 'react-i18next';
import type { WithTranslation } from 'react-i18next';

import { Notice } from '../pages/kit/Failure';

interface State {
  failed: boolean;
}

class Boundary extends Component<WithTranslation & { children: ReactNode }, State> {
  override state: State = { failed: false };

  static getDerivedStateFromError(): State {
    return { failed: true };
  }

  override render() {
    const { t, children } = this.props;
    if (!this.state.failed) return children;
    return (
      <Notice level="error" role="alert">
        <p>{t('shell.crashed')}</p>
        <button type="button" onClick={() => window.location.reload()}>
          {t('shell.reload')}
        </button>
      </Notice>
    );
  }
}

export const ErrorBoundary = withTranslation()(Boundary);
