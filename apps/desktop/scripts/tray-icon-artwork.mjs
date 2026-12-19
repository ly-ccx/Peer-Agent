/** Original Peer menu-bar silhouette. The Lucide line cat is no longer used. */

export const TRAY_ICON_VIEWBOX = Object.freeze({ width: 24, height: 22 });
export const TRAY_ICON_PIXELS = Object.freeze({
  1: Object.freeze({ width: 20, height: 18 }),
  2: Object.freeze({ width: 40, height: 36 }),
});

const IDLE_HEAD = 'M5.2 9.4C4.2 5.4 5.8 3.2 8.4 5.0L10.3 7.2C11.4 6.9 12.6 6.9 13.7 7.2L15.6 5.0C18.2 3.2 19.8 5.4 18.8 9.4C20.2 11.0 20.6 13.5 19.7 15.9C18.6 18.7 15.6 20.2 12 20.2C8.4 20.2 5.4 18.7 4.3 15.9C3.4 13.5 3.8 11.0 5.2 9.4ZM9.1 12.5A1.35 1.35 0 1 0 9.1 15.2A1.35 1.35 0 1 0 9.1 12.5ZM14.9 12.5A1.35 1.35 0 1 0 14.9 15.2A1.35 1.35 0 1 0 14.9 12.5ZM11.1 15.6L12.9 15.6L12 16.7Z';
const WORKING_HEAD = 'M5.2 9.4C4.2 5.4 5.8 3.2 8.4 5.0L10.3 7.2C11.4 6.9 12.6 6.9 13.7 7.2L15.6 5.0C18.2 3.2 19.8 5.4 18.8 9.4C20.2 11.0 20.6 13.5 19.7 15.9C18.6 18.7 15.6 20.2 12 20.2C8.4 20.2 5.4 18.7 4.3 15.9C3.4 13.5 3.8 11.0 5.2 9.4ZM9.6 11.9A1.38 1.38 0 1 0 9.6 14.66A1.38 1.38 0 1 0 9.6 11.9ZM15.4 11.9A1.38 1.38 0 1 0 15.4 14.66A1.38 1.38 0 1 0 15.4 11.9ZM11.1 15.6L12.9 15.6L12 16.7Z';
const NEEDS_YOU_HEAD = 'M5.2 9.4C4.2 5.4 5.8 3.2 8.4 5.0L10.3 7.2C11.4 6.9 12.6 6.9 13.7 7.2L15.6 5.0C18.2 3.2 19.8 5.4 18.8 9.4C20.2 11.0 20.6 13.5 19.7 15.9C18.6 18.7 15.6 20.2 12 20.2C8.4 20.2 5.4 18.7 4.3 15.9C3.4 13.5 3.8 11.0 5.2 9.4ZM9.1 12.3A1.55 1.55 0 1 0 9.1 15.4A1.55 1.55 0 1 0 9.1 12.3ZM14.9 12.3A1.55 1.55 0 1 0 14.9 15.4A1.55 1.55 0 1 0 14.9 12.3ZM11.1 15.6L12.9 15.6L12 16.7Z';
const STAR = 'M20.7 1.6L21.45 3.45L23.3 4.2L21.45 4.95L20.7 6.8L19.95 4.95L18.1 4.2L19.95 3.45Z';

export const TRAY_WORKING_FRAMES = Object.freeze([
  Object.freeze({ angle: 11, starScale: 0.78, starOpacity: 0.78 }),
  Object.freeze({ angle: 14, starScale: 1.04, starOpacity: 1 }),
  Object.freeze({ angle: 17, starScale: 0.68, starOpacity: 0.68 }),
  Object.freeze({ angle: 14, starScale: 0.92, starOpacity: 0.92 }),
]);

function svgDocument(body, pixels = TRAY_ICON_VIEWBOX) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${pixels.width}" height="${pixels.height}" viewBox="0 0 ${TRAY_ICON_VIEWBOX.width} ${TRAY_ICON_VIEWBOX.height}" fill="none">${body}</svg>`;
}

function head(path, transform) {
  return `<g transform="${transform}"><path fill-rule="evenodd" clip-rule="evenodd" fill="#000000" d="${path}"/></g>`;
}

export function idleTraySvg(pixels) {
  return svgDocument(head(IDLE_HEAD, 'translate(0, -0.5) rotate(14 12 13)'), pixels);
}

export function workingTraySvg(frame, pixels) {
  const opacity = frame.starOpacity.toFixed(2);
  return svgDocument(
    `${head(WORKING_HEAD, `translate(-1.4, 2.0) scale(0.86) rotate(${frame.angle} 12 13)`)}<g transform="translate(20.7 4.2) scale(${frame.starScale}) translate(-20.7 -4.2)" opacity="${opacity}"><path fill="#000000" d="${STAR}"/></g>`,
    pixels,
  );
}

export function needsYouTraySvg(pixels) {
  return svgDocument(
    `${head(NEEDS_YOU_HEAD, 'translate(-1.4, 2.0) scale(0.86) rotate(14 12 13)')}<circle cx="20.8" cy="4.1" r="2.35" fill="#000000"/>`,
    pixels,
  );
}

export function trayIconDocuments() {
  return [
    { name: 'trayTemplate', svg: idleTraySvg() },
    ...TRAY_WORKING_FRAMES.map((frame, index) => ({
      name: `trayWorking${index}Template`,
      svg: workingTraySvg(frame),
    })),
    { name: 'trayNeedsYouTemplate', svg: needsYouTraySvg() },
  ];
}
