import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { t } from './copy.mjs';
import { ANDROID_RELEASES_FALLBACK, IOS_SOURCE_FALLBACK, androidApkUrl, iosSourceUrl } from './mobile-download.mjs';

test('Android APK 直链优先跟随 0.1+ 正式版，未发正式版时回退最新预览版，读不到清单时回到 Releases', () => {
  assert.equal(
    androidApkUrl({ latest: { stable: 'v0.1.0', beta: 'v0.1.0-rc.55' } }),
    'https://github.com/ly-ccx/Peer-Agent/releases/download/v0.1.0/Peer-Mobile-0.1.0-android.apk',
  );
  assert.equal(
    androidApkUrl({ latest: { stable: 'v0.0.18', beta: 'v0.1.0-rc.55' } }),
    'https://github.com/ly-ccx/Peer-Agent/releases/download/v0.1.0-rc.55/Peer-Mobile-0.1.0-rc.55-android.apk',
  );
  assert.equal(
    androidApkUrl({ latest: { beta: 'v0.1.0-rc.55' } }),
    'https://github.com/ly-ccx/Peer-Agent/releases/download/v0.1.0-rc.55/Peer-Mobile-0.1.0-rc.55-android.apk',
  );
  assert.equal(androidApkUrl(undefined), ANDROID_RELEASES_FALLBACK);
  assert.equal(androidApkUrl({ latest: {} }), ANDROID_RELEASES_FALLBACK);
  assert.equal(androidApkUrl({ latest: { beta: 'not-a-tag' } }), ANDROID_RELEASES_FALLBACK);
  assert.equal(androidApkUrl({ latest: { stable: 'v0.1.0/../evil' } }), ANDROID_RELEASES_FALLBACK);
});

test('iOS 源码优先跟随 0.1+ 正式 tag，读不到清单时回到 main 分支', () => {
  assert.equal(IOS_SOURCE_FALLBACK, 'https://github.com/ly-ccx/Peer-Agent/tree/main/apps/mobile-ios');
  assert.equal(
    iosSourceUrl({ latest: { stable: 'v0.1.0', beta: 'v0.1.0-rc.55' } }),
    'https://github.com/ly-ccx/Peer-Agent/tree/v0.1.0/apps/mobile-ios',
  );
  assert.equal(
    iosSourceUrl({ latest: { beta: 'v0.1.0-rc.55' } }),
    'https://github.com/ly-ccx/Peer-Agent/tree/v0.1.0-rc.55/apps/mobile-ios',
  );
  assert.equal(iosSourceUrl(undefined), IOS_SOURCE_FALLBACK);
  assert.equal(iosSourceUrl({ latest: {} }), IOS_SOURCE_FALLBACK);
  assert.equal(iosSourceUrl({ latest: { beta: 'not-a-tag' } }), IOS_SOURCE_FALLBACK);
  assert.equal(iosSourceUrl({ latest: { stable: 'v0.1.0/../evil' } }), IOS_SOURCE_FALLBACK);
});

test('官网下载区诚实列出 Android APK 和尚未可下载的 iOS', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  const block = html.slice(html.indexOf('id="download-mobile"'), html.indexOf('id="download-cli"'));
  assert.match(block, /id="download-android"/);
  assert.match(block, /href="https:\/\/github\.com\/ly-ccx\/Peer-Agent\/releases"/);
  assert.match(block, /id="download-ios-source"/);
  assert.match(block, /\/tree\/main\/apps\/mobile-ios/);
  assert.doesNotMatch(block, /PeerAgent\/dev\/0\.1\.0/);
  assert.doesNotMatch(block, /\.ipa/);
  assert.equal(t('mobile.android.action', 'en'), 'Download Android APK');
  assert.equal(t('mobile.android.action', 'zh'), '下载 Android APK');
  assert.equal(t('mobile.ios.status', 'en'), 'TestFlight in preparation · Build from source with Xcode');
  assert.equal(t('mobile.ios.status', 'zh'), 'TestFlight 筹备中 · 当前支持开发者本机 Xcode 编译');
  assert.match(t('mobile.android.note', 'zh'), /Android 9\+（含 arm64-v8a \/ x86_64）/);
  assert.match(t('mobile.android.note', 'en'), /Android 9\+/);
});
