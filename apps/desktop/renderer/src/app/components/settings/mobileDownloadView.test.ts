import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createElement, type ReactNode } from 'react';
import * as react from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import * as mobileDownload from './mobileDownload.ts';
import * as pairingQr from './pairingQr.ts';

const compilerOptions = {
  module: ts.ModuleKind.CommonJS,
  jsx: ts.JsxEmit.ReactJSX,
  target: ts.ScriptTarget.ES2022,
};

function compile(name: string) {
  return ts.transpileModule(readFileSync(new URL(name, import.meta.url), 'utf8'), { compilerOptions }).outputText;
}

function PeerIcon(props: { name: string; size?: number }) {
  return createElement('svg', { 'data-icon': props.name, width: props.size, height: props.size });
}

function load(source: string, registry: Record<string, unknown>) {
  const exports = {};
  const require = (id: string) => {
    if (id === 'react') return react;
    if (id === 'react/jsx-runtime') return jsxRuntime;
    if (id.endsWith('.css')) return {};
    if (id.endsWith('/icons')) return { PeerIcon };
    if (registry[id]) return registry[id];
    throw new Error(`unexpected import ${id}`);
  };
  // The compiled modules are CommonJS and share this test's real React.
  // eslint-disable-next-line no-new-func
  new Function('exports', 'require', source)(exports, require);
  registry['./self'] = exports;
  return exports as {
    MobileDownloadView?: (props: {
      i18n: ReturnType<typeof createI18n>;
      backToPairing: boolean;
      titleId: string;
      onBack: () => void;
      onOpen: () => void;
    }) => ReactNode;
    MobileAppDownloadRow?: (props: {
      i18n: ReturnType<typeof createI18n>;
      open: boolean;
      onToggle: () => void;
      onOpen: () => void;
    }) => ReactNode;
    SecurityRow?: (props: { title: string; description?: ReactNode; action?: ReactNode; children?: ReactNode }) => ReactNode;
  };
}

const rows = load(compile('./SecurityRows.tsx'), {});
const view = load(compile('./mobileDownloadView.tsx'), {
  './SecurityRows': rows,
  './pairingQr': pairingQr,
  './mobileDownload': mobileDownload,
});

function renderDownload(locale: 'zh-CN' | 'en-US', backToPairing: boolean) {
  return renderToStaticMarkup(createElement(view.MobileDownloadView!, {
    i18n: createI18n(locale),
    backToPairing,
    titleId: 'download-title',
    onBack() {},
    onOpen() {},
  }));
}

test('下载子视图渲染 108px 本地二维码和诚实的双平台状态', () => {
  const html = renderDownload('zh-CN', false);
  assert.match(html, /id="download-title"/);
  assert.match(html, /返回连接/);
  assert.doesNotMatch(html, /返回配对/);
  assert.match(html, /获取 Peer 手机端/);
  assert.match(html, /用手机相机扫码下载/);
  assert.match(html, /Android/);
  assert.match(html, /APK 直装 \(9\+\)/);
  assert.match(html, /data-tone="ok"/);
  assert.match(html, /iOS/);
  assert.match(html, /TestFlight 筹备中/);
  assert.match(html, /data-tone="mute"/);
  assert.match(html, /复制链接/);
  assert.match(html, /在浏览器打开下载页/);
  assert.match(html, /aria-label="Peer 手机端下载二维码"/);
  assert.match(html, /width="108"/);
  assert.match(html, /height="108"/);
  assert.match(html, /<path fill="black" d="M/);
  assert.match(html, /data-icon="chevronLeft"/);
  assert.match(html, /data-icon="copy"/);
  assert.match(html, /data-icon="externalLink"/);
  assert.equal(html.split('下载手机端').length - 1, 0);
  assert.match(renderDownload('zh-CN', true), /返回配对/);
  const english = renderDownload('en-US', false);
  assert.match(english, /Back to connection/);
  assert.match(english, /TestFlight coming soon/);
  assert.match(english, /Open in browser/);
  assert.match(english, /width="108"/);
});

test('设置页手机端行可以展开同一条下载二维码', () => {
  const closed = renderToStaticMarkup(createElement(view.MobileAppDownloadRow!, {
    i18n: createI18n('zh-CN'),
    open: false,
    onToggle() {},
    onOpen() {},
  }));
  assert.match(closed, /Peer 手机端客户端/);
  assert.match(closed, /TestFlight 筹备中（当前支持开发者本机 Xcode 编译）/);
  assert.match(closed, /aria-expanded="false"/);
  assert.match(closed, /扫码下载/);
  assert.doesNotMatch(closed, /收起扫码/);
  assert.match(closed, /前往下载页/);
  assert.doesNotMatch(closed, /ly-ccx\.github\.io/);
  const open = renderToStaticMarkup(createElement(view.MobileAppDownloadRow!, {
    i18n: createI18n('zh-CN'),
    open: true,
    onToggle() {},
    onOpen() {},
  }));
  assert.match(open, /aria-expanded="true"/);
  assert.match(open, /收起扫码/);
  assert.match(open, /https:\/\/ly-ccx\.github\.io\/Peer-Agent\/#download-mobile/);
  assert.match(open, /复制链接/);
  assert.match(open, /width="108"/);
  assert.match(open, /height="108"/);
  assert.match(open, /aria-label="Peer 手机端下载二维码"/);
  const english = renderToStaticMarkup(createElement(view.MobileAppDownloadRow!, {
    i18n: createI18n('en-US'),
    open: true,
    onToggle() {},
    onOpen() {},
  }));
  assert.match(english, /Peer Mobile App/);
  assert.match(english, /Hide QR code/);
  assert.match(english, /Open download page/);
  assert.match(english, /Copy link/);
});

test('远程访问页把手机端客户端行接在连接方式之后', () => {
  const access = compile('./MobileRemoteAccess.tsx');
  const loaded = load(access, {
    '../../../clientApi': { clientApi: { openBrowserExternal: () => Promise.resolve({ ok: true }) } },
    '../../../ui/forms/UnsavedChanges': { useUnsavedChanges() {} },
    '../../../ui/boolean-controls/Switch': { Switch: () => createElement('button', { role: 'switch' }) },
    './SecurityRows': rows,
    './pairingQr': pairingQr,
    './mobileDownload': mobileDownload,
    './mobileDownloadView': view,
  });
  const MobileRemoteAccess = (loaded as { MobileRemoteAccess?: (props: { i18n: ReturnType<typeof createI18n> }) => ReactNode }).MobileRemoteAccess;
  assert.equal(typeof MobileRemoteAccess, 'function');
  const html = renderToStaticMarkup(createElement(MobileRemoteAccess!, { i18n: createI18n('zh-CN') }));
  const channels = html.indexOf('连接通道');
  const app = html.indexOf('Peer 手机端客户端');
  assert.ok(channels >= 0 && app > channels);
  assert.match(html, /aria-expanded="false"/);
  assert.match(html, /扫码下载/);
  assert.match(html, /前往下载页/);
  assert.doesNotMatch(html, /ly-ccx\.github\.io/);
});
