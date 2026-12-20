import { createHash } from 'node:crypto';

const plain = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const id = (value) => typeof value === 'string' && value.length > 0 && value.length <= 512;
const positive = (value) => Number.isSafeInteger(value) && value > 0;
const coordinate = (value) => Number.isFinite(value) && Math.abs(value) <= 1_000_000;
const text = (value) => typeof value === 'string' && value.length <= 8192;
const bool = (value) => typeof value === 'boolean';
const oneOf =
  (...values) =>
  (value) =>
    values.includes(value);
const only =
  (required = {}, optional = {}) =>
  (p) =>
    plain(p) &&
    Object.entries(required).every(([key, valid]) => Object.hasOwn(p, key) && valid(p[key])) &&
    Object.keys(p).every(
      (key) => Object.hasOwn(required, key) || (Object.hasOwn(optional, key) && optional[key](p[key])),
    );
function destination(value) {
  if (!text(value)) return false;
  try {
    const url = new URL(value);
    return ['http:', 'https:'].includes(url.protocol) && !url.username && !url.password;
  } catch {
    return false;
  }
}

// Only the reviewed programs used by peer-browser may enter an isolated world.
// Each entry fixes the argument types and whether it executes on a resolved node.
const programs = new Map([
  // geometry
  ['33f469920282a3e292541f5f2f3348c7fbbf46b35486055172d408a8acbf2886', ['objectId', [bool, bool]]],
  // frame_hit
  [
    '7aa46b652e50cba92162107cb3c187f5fac921f44e88b69137b726df3d62804a',
    ['objectId', [coordinate, coordinate, coordinate, coordinate]],
  ],
  // canvas_hit
  ['0fc9e6a146d0fdf2de6411b5f5ff03617d4a1e2487ac2f700ff556af838f440f', ['objectId', [coordinate, coordinate]]],
  // focus editable
  ['caba1618c47e7465798b7c30e88c9b211654e597c05dd8cafc800ed914e7430f', ['objectId', []]],
  // focused node
  ['1801beea5df3eaa04bd64eaf27de35ab9341890db23833849b5f0e8a0ebd16d8', ['objectId', []]],
  // select option
  ['268ffdbcf7871911b9f93c72a9dd60ec56fdaafa648c8c9e275f8a98b6227d5c', ['objectId', [text]]],
  // scroll element
  ['ee98916fbbcad1853cec6b493d2ce3f5362f1aa8f30839744d5368cf63055b38', ['objectId', [coordinate, coordinate]]],
  // scroll viewport
  [
    '98fe0168c34cae1584a171639f985c45d393679c68f477dbd4390b721a4eca6b',
    ['executionContextId', [coordinate, coordinate]],
  ],
  // resolve selector
  ['b4b70e3490608826cedf80f4593bd18e8b817a79f131709779b239daf38ae4a0', ['executionContextId', [text]]],
  // wait for selector
  ['a43ba96956cdfeb12b29f22c211a208b27f984b5571d83f86078338c1c6075ba', ['executionContextId', [text]]],
]);
const metrics = new Set([
  '({width:innerWidth,height:innerHeight,dpr:devicePixelRatio,zoom:visualViewport.scale * (parseFloat(getComputedStyle(document.documentElement).zoom) || 1)})',
  '({width:innerWidth,height:innerHeight,dpr:devicePixelRatio,zoom:visualViewport.scale * (parseFloat(getComputedStyle(document.documentElement).zoom) || 1),contentWidth:document.documentElement.scrollWidth,x:scrollX,y:scrollY})',
]);
function governedFunction(p) {
  if (!plain(p) || typeof p.functionDeclaration !== 'string' || p.functionDeclaration.length > 16384) return false;
  const spec = programs.get(createHash('sha256').update(p.functionDeclaration).digest('hex'));
  if (!spec) return false;
  const [binding, args] = spec;
  return only(
    {
      [binding]: binding === 'objectId' ? id : positive,
      arguments: (a) =>
        Array.isArray(a) && a.length === args.length && a.every((entry, i) => only({ value: args[i] })(entry)),
      functionDeclaration: () => true,
    },
    { returnByValue: oneOf(true), awaitPromise: oneOf(true) },
  )(p);
}
const styles = new Set([
  'overflow-x',
  'overflow-y',
  'filter',
  '-webkit-box-reflect',
  'animation-name',
  'transition-duration',
  'text-shadow',
  'box-shadow',
]);
const commands = new Map([
  ...[
    'Page.enable',
    'Page.getFrameTree',
    'DOM.enable',
    'Network.enable',
    'Log.enable',
    'Page.getLayoutMetrics',
  ].map((method) => [method, only()]),
  [
    'Target.setAutoAttach',
    only({ autoAttach: oneOf(true), flatten: oneOf(true), waitForDebuggerOnStart: oneOf(false) }),
  ],
  ['Page.navigate', only({ url: destination })],
  ['Fetch.enable', only({ handleAuthRequests: oneOf(true) })],
  ['Fetch.continueRequest', only({ requestId: id })],
  ['Fetch.failRequest', only({ requestId: id, errorReason: oneOf('BlockedByClient') })],
  [
    'Fetch.continueWithAuth',
    only({ requestId: id, authChallengeResponse: only({ response: oneOf('CancelAuth') }) }),
  ],
  [
    'DOMSnapshot.captureSnapshot',
    only({ computedStyles: (v) => Array.isArray(v) && v.length <= styles.size && v.every((s) => styles.has(s)) }),
  ],
  [
    'Page.captureScreenshot',
    only({ format: oneOf('png'), fromSurface: oneOf(true), captureBeyondViewport: oneOf(false) }),
  ],
  ['Emulation.setScriptExecutionDisabled', only({ value: bool })],
  ['Accessibility.getFullAXTree', only({ frameId: id })],
  ['DOM.getFrameOwner', only({ frameId: id })],
  ['DOM.resolveNode', only({ backendNodeId: positive, executionContextId: positive })],
  ['DOM.describeNode', only({ objectId: id, depth: oneOf(0) })],
  ['Runtime.releaseObject', only({ objectId: id })],
  ['Page.createIsolatedWorld', only({ frameId: id, worldName: oneOf('peer-browser-observe') })],
  [
    'Runtime.evaluate',
    only({ contextId: positive, returnByValue: oneOf(true), expression: (v) => metrics.has(v) }),
  ],
  ['Runtime.callFunctionOn', governedFunction],
  [
    'Input.dispatchMouseEvent',
    only(
      { type: oneOf('mouseMoved', 'mousePressed', 'mouseReleased'), x: coordinate, y: coordinate },
      { button: oneOf('left'), buttons: oneOf(1), clickCount: oneOf(1, 2) },
    ),
  ],
  [
    'Input.dispatchKeyEvent',
    only(
      {
        type: oneOf('keyDown', 'keyUp'),
        key: (v) => typeof v === 'string' && v.length <= 32,
        modifiers: (v) => Number.isInteger(v) && v >= 0 && v < 16,
      },
      { commands: (v) => Array.isArray(v) && v.length === 1 && v[0] === 'selectAll' },
    ),
  ],
  ['Input.insertText', only({ text })],
  ['Page.handleJavaScriptDialog', only({ accept: bool }, { promptText: text })],
]);

export function allowedGuestCommand(method, params) {
  return commands.get(method)?.(params) === true;
}
