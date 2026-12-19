// Rasterize the Peer menu-bar silhouettes at native 1x/2x sizes.
// Build tool only: Electron paints each SVG directly into its target bitmap.
import { createRequire } from 'node:module';
import { writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { TRAY_ICON_PIXELS, trayIconDocuments } from './tray-icon-artwork.mjs';

const require = createRequire(import.meta.url);
const electron = require('electron');
const documents = trayIconDocuments();

if (typeof electron === 'string') {
  const env = { ...process.env };
  delete env.ELECTRON_RUN_AS_NODE;
  execFileSync(electron, [fileURLToPath(import.meta.url)], { env, stdio: 'inherit' });
} else {
  const { app, BrowserWindow } = electron;
  app.whenReady().then(async () => {
    app.dock?.hide?.();
    const window = new BrowserWindow({
      show: false,
      paintWhenInitiallyHidden: true,
      webPreferences: { nodeIntegration: false, contextIsolation: true },
    });
    try {
      await window.loadURL('data:text/html,<html><body></body></html>');
      for (const document of documents) {
        writeFileSync(new URL(`../build/${document.name}.svg`, import.meta.url), document.svg);
        for (const scale of [1, 2]) {
          const pixels = TRAY_ICON_PIXELS[scale];
          const sized = document.svg
            .replace(/width="[^"]+"/, `width="${pixels.width}"`)
            .replace(/height="[^"]+"/, `height="${pixels.height}"`);
          const dataUrl = await window.webContents.executeJavaScript(`(async () => {
            const image = new Image();
            image.src = 'data:image/svg+xml;base64,' + ${JSON.stringify(Buffer.from(sized).toString('base64'))};
            await image.decode();
            const canvas = document.createElement('canvas');
            canvas.width = ${pixels.width};
            canvas.height = ${pixels.height};
            const context = canvas.getContext('2d');
            context.imageSmoothingEnabled = true;
            context.drawImage(image, 0, 0, canvas.width, canvas.height);
            return canvas.toDataURL('image/png');
          })()`);
          const suffix = scale === 2 ? '@2x' : '';
          writeFileSync(
            new URL(`../build/${document.name}${suffix}.png`, import.meta.url),
            Buffer.from(dataUrl.split(',')[1], 'base64'),
          );
        }
      }
    } finally {
      window.destroy();
      app.quit();
    }
  }).catch((error) => {
    console.error(error);
    app.exit(1);
  });
}
