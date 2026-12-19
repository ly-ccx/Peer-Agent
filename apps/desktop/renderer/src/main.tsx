import React from 'react';
import { createRoot } from 'react-dom/client';
import { observeRendererFrames, observeRendererLongTasks } from './diagnostics/longTaskProbe';
import { AppearanceProvider } from './appearance/AppearanceProvider';
import { AppErrorBoundary } from './app/components/AppErrorBoundary';
import { ConfirmProvider } from './app/components/ConfirmProvider';
import { detectRendererOs } from './app/osPlatform';
import { App } from './App';
import './styles.css';

// macOS 真毛玻璃标记：仅在渲染层 bootstrap 正常执行到这里时打上，
// 供 base.css 放开 html/body/#root 的实色兜底，让窗口 vibrancy 从侧栏/Chrome 透出。
// bootstrap 抛错则标记不存在 → 实色兜底防"整窗白屏/露黑"。非 macOS 不打标，保持实色回退。
if (/Macintosh|Mac OS X/.test(navigator.userAgent)) {
  document.documentElement.dataset.vibrancy = 'true';
}

// 平台标记：CSS 用它门控 macOS 交通灯专属的窗口留白（侧栏顶部、折叠页头左缘）。
// 非 darwin 平台上 hiddenInset 窗口没有系统交通灯，保留这些预留只会得到一段死空白。
const nativePlatform = window.peerResource?.platform ?? window.peerBrowserWindow?.platform;
document.documentElement.dataset.os = nativePlatform
  ? (nativePlatform === 'darwin' ? 'darwin' : 'other')
  : detectRendererOs(navigator.userAgent);

const frames = observeRendererFrames(window.requestAnimationFrame.bind(window));
if (typeof PerformanceObserver === 'function') observeRendererLongTasks(PerformanceObserver, undefined, frames.sample);
for (const eventType of ['pointerdown', 'keydown', 'wheel']) {
  window.addEventListener(eventType, frames.sample, { capture: true, passive: true });
}

createRoot(document.getElementById('root') as HTMLElement).render(
  <React.StrictMode>
    <AppErrorBoundary>
      <AppearanceProvider>
        <ConfirmProvider>
          <App />
        </ConfirmProvider>
      </AppearanceProvider>
    </AppErrorBoundary>
  </React.StrictMode>,
);
