import * as React from 'react';
import * as I from '@/components/ui/icons';
import { AlertBox, Box, Button } from '@/components/ui/kit';
import { i18n } from '@/lib/i18n';

type ErrorBoundaryState = { status: 'ok' } | { status: 'error'; error: Error };

export class ErrorBoundary extends React.Component<
  { children: React.ReactNode; resetKey?: string },
  ErrorBoundaryState
> {
  public override state: ErrorBoundaryState = { status: 'ok' };
  public static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { status: 'error', error };
  }
  public override componentDidUpdate(prevProps: { resetKey?: string }) {
    if (this.state.status === 'error' && prevProps.resetKey !== this.props.resetKey) {
      this.setState({ status: 'ok' });
    }
  }
  public override componentDidCatch(error: Error, info: React.ErrorInfo) {
    console.error('Uncaught UI error:', error, info.componentStack);
  }
  public override render() {
    if (this.state.status === 'ok') return this.props.children;
    const title = i18n.t('common.errorBoundaryTitle');
    return (
      <div className="flex min-h-[60vh] items-center justify-center bg-background p-6">
        <Box
          className="w-full max-w-md"
          icon={<I.AlertTriangle className="h-5 w-5 text-destructive" />}
          title={title}
          footer={
            <div className="ml-auto flex gap-2">
              <Button
                variant="outline"
                icon={I.Home}
                onClick={() => {
                  this.setState({ status: 'ok' });
                  window.location.assign('/');
                }}
              >
                {i18n.t('common.goHome')}
              </Button>
              <Button icon={I.RefreshCw} onClick={() => window.location.reload()}>
                {i18n.t('common.reloadPage')}
              </Button>
            </div>
          }
        >
          <AlertBox variant="destructive" title={title}>
            {this.state.error.message || i18n.t('common.errorBoundaryDesc')}
          </AlertBox>
        </Box>
      </div>
    );
  }
}
