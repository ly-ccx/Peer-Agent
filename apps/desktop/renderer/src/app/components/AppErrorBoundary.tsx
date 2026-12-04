import { Component, type CSSProperties, type ErrorInfo, type ReactNode } from 'react';

type Props = {
  readonly children: ReactNode;
  readonly isZh?: boolean;
};

type State = {
  readonly error: Error | null;
  readonly componentStack: string | null;
  readonly copyState: 'idle' | 'copied' | 'failed';
};

const actionStyle: CSSProperties = {
  padding: '8px 14px',
  borderRadius: 'var(--ui-radius-control)',
  border: '1px solid var(--chrome-hairline-strong, GrayText)',
  font: 'inherit',
  cursor: 'pointer',
};

/** Keep recovery available even when appearance or application bootstrap fails. */
export class AppErrorBoundary extends Component<Props, State> {
  state: State = { error: null, componentStack: null, copyState: 'idle' };

  static getDerivedStateFromError(error: Error): State {
    return { error, componentStack: null, copyState: 'idle' };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error('[AppErrorBoundary]', error, info.componentStack);
    this.setState({ componentStack: info.componentStack ?? null });
  }

  render() {
    const { error, componentStack, copyState } = this.state;
    if (!error) return this.props.children;
    const isZh = this.props.isZh ?? document.documentElement.lang.startsWith('zh');
    const diagnostic = [error.stack || error.message, componentStack].filter(Boolean).join('\n\n');
    const copy = async () => {
      try {
        await navigator.clipboard.writeText(diagnostic);
        this.setState({ copyState: 'copied' });
      } catch {
        this.setState({ copyState: 'failed' });
      }
    };
    return (
      <main style={{
        minHeight: '100vh', display: 'grid', placeItems: 'center', padding: 24, boxSizing: 'border-box',
        background: 'var(--chrome-canvas, Canvas)', color: 'var(--graphite-base, CanvasText)',
        font: '14px/1.55 system-ui, -apple-system, sans-serif',
      }}>
        <section aria-labelledby="peer-recovery-heading" style={{
          maxWidth: 520, minWidth: 0, display: 'grid', gap: 14, padding: 28,
          border: '1px solid var(--chrome-hairline, GrayText)', borderRadius: 'var(--ui-radius-panel)',
          background: 'var(--paper-raised, Canvas)', boxShadow: 'var(--shadow-popover, none)',
        }}>
          <h1 id="peer-recovery-heading" style={{ margin: 0, fontSize: 22 }}>{isZh ? 'Peer 遇到了一点问题' : 'Peer ran into a problem'}</h1>
          <p style={{ margin: 0, color: 'var(--graphite-soft, CanvasText)' }}>
            {isZh ? '界面暂时无法显示。请尝试重新加载 Peer。'
              : 'Something interrupted the interface. Try reloading Peer to continue.'}
          </p>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            <button type="button" onClick={() => window.location.reload()} style={{
              ...actionStyle, background: 'var(--graphite-base, CanvasText)', color: 'var(--za-accent-ink, Canvas)',
            }}>{isZh ? '重新加载 Peer' : 'Reload Peer'}</button>
            <button type="button" onClick={() => void copy()} style={{
              ...actionStyle, background: 'var(--control-fill, ButtonFace)', color: 'var(--graphite-base, ButtonText)',
            }}>{isZh ? '复制诊断信息' : 'Copy diagnostics'}</button>
          </div>
          {copyState !== 'idle' ? <p role="status" style={{ margin: 0 }}>
            {copyState === 'copied' ? (isZh ? '已复制诊断信息' : 'Diagnostics copied')
              : (isZh ? '复制失败。可以展开诊断详情并手动复制。' : 'Copy failed. Open the diagnostic details to copy them manually.')}
          </p> : null}
          <style>{`.peer-recovery-details summary::-webkit-details-marker { display: none; }
            .peer-recovery-details[open] summary svg { transform: rotate(90deg); }`}</style>
          <details className="peer-recovery-details">
            <summary style={{ cursor: 'pointer', display: 'flex', alignItems: 'center', gap: 6 }}>
              <svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor">
                <path d="m6 4 4 4-4 4" />
              </svg>
              {isZh ? '诊断详情' : 'Diagnostic details'}
            </summary>
            <pre style={{
              padding: 12, borderRadius: 'var(--ui-radius-control)', background: 'var(--control-fill, ButtonFace)',
              color: 'var(--graphite-base, CanvasText)', whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', fontSize: 12,
            }}>{diagnostic}</pre>
          </details>
        </section>
      </main>
    );
  }
}
