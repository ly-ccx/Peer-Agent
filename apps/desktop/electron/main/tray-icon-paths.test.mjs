import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import { pickExistingTrayIconPath, pickTrayIconSlot, resolveTrayIconPaths } from './tray-icon-paths.mjs';
import { TRAY_WORKING_FRAMES, needsYouTraySvg, workingTraySvg } from '../../scripts/tray-icon-artwork.mjs';

const BUILD_ROOT = fileURLToPath(new URL('../../build/', import.meta.url));

function pair(root, name) {
  return {
    x1: path.join(root, `${name}.png`),
    x2: path.join(root, `${name}@2x.png`),
  };
}

function expectedPaths(root, fallback) {
  return {
    template: path.join(root, 'trayTemplate.png'),
    template2x: path.join(root, 'trayTemplate@2x.png'),
    fallback,
    idle: pair(root, 'trayTemplate'),
    working: [0, 1, 2, 3].map((frame) => pair(root, `trayWorking${frame}Template`)),
    needsYou: pair(root, 'trayNeedsYouTemplate'),
  };
}

function pngSize(file) {
  const buffer = readFileSync(file);
  assert.equal(buffer.toString('ascii', 12, 16), 'IHDR');
  return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20) };
}

describe('resolveTrayIconPaths', () => {
  it('resolves development tray templates from the desktop build directory', () => {
    const paths = resolveTrayIconPaths({
      isPackaged: false,
      workspaceRoot: '/repo',
      resourcesRoot: '/repo',
    });

    assert.deepEqual(paths, expectedPaths(
      path.join('/repo', 'apps/desktop/build'),
      path.join('/repo', 'apps/desktop/public/favicon.png'),
    ));
  });

  it('resolves packaged tray templates from app-icons resources', () => {
    const paths = resolveTrayIconPaths({
      isPackaged: true,
      workspaceRoot: '/repo',
      resourcesRoot: '/Applications/Peer Agent.app/Contents/Resources',
    });

    assert.deepEqual(paths, expectedPaths(
      path.join('/Applications/Peer Agent.app/Contents/Resources', 'app-icons'),
      null,
    ));
  });

  it('loads every template at the menu-bar pixel size', () => {
    const names = [
      'trayTemplate',
      'trayWorking0Template',
      'trayWorking1Template',
      'trayWorking2Template',
      'trayWorking3Template',
      'trayNeedsYouTemplate',
    ];
    for (const name of names) {
      assert.deepEqual(pngSize(path.join(BUILD_ROOT, `${name}.png`)), { width: 20, height: 18 });
      assert.deepEqual(pngSize(path.join(BUILD_ROOT, `${name}@2x.png`)), { width: 40, height: 36 });
    }
  });
});

describe('pickExistingTrayIconPath', () => {
  it('prefers @2x when available, then 1x, then fallback', () => {
    const paths = {
      template: '/t.png',
      template2x: '/t2.png',
      fallback: '/f.png',
    };
    assert.equal(
      pickExistingTrayIconPath(paths, { existsSync: (p) => p === '/t.png' || p === '/t2.png' }),
      '/t2.png',
    );
    assert.equal(
      pickExistingTrayIconPath(paths, { existsSync: (p) => p === '/t.png' }),
      '/t.png',
    );
    assert.equal(
      pickExistingTrayIconPath(paths, { existsSync: (p) => p === '/t2.png' }),
      '/t2.png',
    );
    assert.equal(
      pickExistingTrayIconPath(paths, { existsSync: (p) => p === '/f.png' }),
      '/f.png',
    );
    assert.equal(
      pickExistingTrayIconPath(paths, { existsSync: () => false }),
      '/t.png',
    );
  });

  it('prefers the retina bitmap of one silhouette slot', () => {
    const slot = pair('/icons', 'trayWorking1Template');
    assert.equal(pickTrayIconSlot(slot, { existsSync: () => true }), slot.x2);
    assert.equal(pickTrayIconSlot(slot, { existsSync: (file) => file === slot.x1 }), slot.x1);
  });
});

describe('tray silhouette artwork', () => {
  it('keeps the working star and the needs-you dot outside the tilted head', () => {
    assert.deepEqual(TRAY_WORKING_FRAMES.map((frame) => [frame.angle, frame.starScale, frame.starOpacity]), [
      [11, 0.78, 0.78],
      [14, 1.04, 1],
      [17, 0.68, 0.68],
      [14, 0.92, 0.92],
    ]);
    for (const frame of TRAY_WORKING_FRAMES) {
      const svg = workingTraySvg(frame);
      const headClose = svg.indexOf('</g>');
      const star = svg.indexOf('M20.7 1.6');
      assert.ok(headClose > 0 && star > headClose);
      assert.match(svg, new RegExp(`rotate\\(${frame.angle} 12 13\\)`));
    }
    const needsYou = needsYouTraySvg();
    assert.ok(needsYou.indexOf('<circle') > needsYou.indexOf('</g>'));
  });
});
