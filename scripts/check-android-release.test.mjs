import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');

test('release.yml publishes an Android APK beside the desktop artifacts', () => {
  const yml = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8');
  const android = yml.split('\n  build-android:')[1].split('\n  build-cli:')[0];
  assert.match(android, /needs: meta\n/);
  assert.doesNotMatch(android, /needs: \[meta, build(?:-desktop)?\]/);
  assert.match(android, /actions\/checkout@v7/);
  assert.match(android, /node-version: 22/);
  assert.match(android, /stamp-version\.mjs/);
  assert.match(android, /aarch64-linux-android,x86_64-linux-android/);
  assert.match(android, /java-version: '17'/);
  assert.match(android, /gradle\/actions\/setup-gradle@v4/);
  assert.match(android, /cargo-ndk/);
  assert.match(android, /peer-mobile-bindgen/);
  assert.match(android, /--platform 28/);
  assert.match(android, /:ffi:assembleRelease/);
  assert.match(android, /ANDROID_KEYSTORE_BASE64/);
  assert.match(android, /tr -d ' \\t\\r\\n' \| base64 --decode/);
  assert.match(android, /ANDROID_KEYSTORE_PASSWORD/);
  assert.match(android, /ANDROID_KEY_ALIAS/);
  assert.match(android, /ANDROID_KEY_PASSWORD/);
  assert.match(android, /PEER_ANDROID_KEYSTORE_PATH/);
  assert.match(android, /:app:assembleRelease/);
  assert.match(android, /:app:assembleDebug/);
  assert.match(android, /app-release\.apk/);
  assert.match(android, /app-debug\.apk/);
  assert.match(android, /lib\/arm64-v8a\/libpeer_mobile_ffi\.so/);
  assert.match(android, /lib\/arm64-v8a\/libjnidispatch\.so/);
  assert.match(android, /lib\/x86_64\/libpeer_mobile_ffi\.so/);
  assert.match(android, /lib\/x86_64\/libjnidispatch\.so/);
  assert.match(android, /apksigner" verify --verbose/);
  assert.match(android, /name: dist-android/);
  assert.match(android, /Peer-Mobile-\$\{PEER_VERSION\}-android\.apk/);
  assert.match(yml, /release:\n    needs: \[meta, build-desktop, build-cli, build-android\]/);
  assert.match(yml, /test -f "release-assets\/Peer-Mobile-\$\{\{ needs\.meta\.outputs\.version \}\}-android\.apk"/);
});

test('Android release signing stays optional so debug builds do not change', () => {
  const gradle = readFileSync(join(root, 'apps/mobile-android/app/build.gradle.kts'), 'utf8');
  for (const name of [
    'PEER_ANDROID_KEYSTORE_PATH',
    'PEER_ANDROID_KEYSTORE_PASSWORD',
    'PEER_ANDROID_KEY_ALIAS',
    'PEER_ANDROID_KEY_PASSWORD',
  ]) {
    assert.match(gradle, new RegExp(name));
  }
  assert.match(gradle, /signingConfigs\.create\("release"\)/);
  assert.match(gradle, /buildTypes\.getByName\("release"\)\.signingConfig = signingConfigs\.getByName\("release"\)/);
  assert.match(gradle, /isFile/);
  assert.doesNotMatch(gradle, /buildTypes\.getByName\("debug"\)/);
});
