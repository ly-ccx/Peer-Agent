import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

const root = join(dirname(fileURLToPath(import.meta.url)), 'main.mjs');
const indexHtml = join(dirname(fileURLToPath(import.meta.url)), '../../index.html');

test('main window starts hidden and reveals on ready-to-show', () => {
  const src = readFileSync(root, 'utf8');
  assert.match(src, /function createWindow\s*\(/);
  assert.match(src, /show:\s*false/);
  assert.match(src, /ready-to-show/);
  assert.match(src, /revealMainWindow/);
  // 避免再次回到「创建即 show」导致冷启动透明底闪黑。
  assert.doesNotMatch(
    src,
    /function createWindow\([\s\S]*?new BrowserWindow\([\s\S]*?show:\s*true/,
  );
});

test('main window pins macOS traffic light position for hiddenInset titlebar', () => {
  const src = readFileSync(root, 'utf8');
  assert.match(src, /titleBarStyle:\s*['"]hiddenInset['"]/);
  // 锁住 40px 标题栏几何居中：12pt 簇顶边 y=14，避免回到默认偏高或 y=18 偏低。
  assert.match(
    src,
    /trafficLightPosition:\s*\{\s*x:\s*16\s*,\s*y:\s*14\s*\}/,
  );
});

test('index.html provides first-paint background fallback before CSS bundle', () => {
  const html = readFileSync(indexHtml, 'utf8');
  assert.match(html, /--boot-background:\s*#FAFAFB/i);
  assert.match(html, /prefers-color-scheme:\s*dark/);
  assert.match(html, /--boot-background:\s*#151518/i);
  assert.match(html, /html, body, #root/);
  assert.match(html, /data-boot-shell|Starting Peer Agent/);
});

test('initial paint uses persisted appearance before loading the renderer', () => {
  const script = readFileSync(indexHtml, 'utf8').match(/<script>([\s\S]*?)<\/script>/)?.[1];
  assert.ok(script);
  for (const [mode, systemDark, expected] of [
    ['dark', false, 'dark'],
    ['light', true, 'light'],
    ['system', true, 'dark'],
    [undefined, false, 'light'],
  ]) {
    const root = { dataset: {} };
    const meta = { content: '' };
    runInNewContext(script, {
      document: { documentElement: root, querySelector: () => meta },
      window: { peerAgent: { initialSettings: { appearance: mode ? { mode } : undefined, locale: 'en-US' } } },
      localStorage: { getItem: () => '{invalid' },
      matchMedia: () => ({ matches: systemDark }),
    });
    assert.equal(root.dataset.theme, expected);
    assert.equal(root.lang, 'en-US');
    assert.equal(meta.content, expected === 'dark' ? '#151518' : '#FAFAFB');
  }
});
