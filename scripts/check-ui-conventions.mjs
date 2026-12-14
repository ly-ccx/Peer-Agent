import { readdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const root = fileURLToPath(new URL('..', import.meta.url));
const requireDesktop = createRequire(new URL('../apps/desktop/package.json', import.meta.url));
// Use the same CSS parser as the renderer's Vite build.
const { parse, list } = createRequire(requireDesktop.resolve('vite/package.json'))('postcss');
const radiusName = /^--ui-radius-(sm|detail|chip|control(?:-compact)?|row|sheet|panel|modal|inset|message|composer|pill|circle|avatar)$/;
const iconGlyph = /^[\s→←↑↓↗↘↙↖▶▼►▾▸◀▲✕×✓✔✖⚠⚙☰★☆◆◇●○+−\-\p{Extended_Pictographic}\p{Emoji_Modifier}\uFE0F\u200D]+$/u;
const privateGlyph = /[\uE000-\uF8FF]/u;

const focusSelector = /:focus(?:-visible|-within)?(?![\w-])/i;
const focusEdge = /^(?:outline(?:-color)?|box-shadow|border(?:-(?:top|right|bottom|left|block|inline|start|end))*(?:-color)?)$/i;
const focusColorToken = /^--(?:ui-focus-(?:color|glow|ring)|za-focus)$/;
const accentToken = /var\(\s*--(?:azure-[\w-]+|state-info|state-confirm|ui-accent)(?![\w-])/i;
const borderProperty = /^border(?:-(?:color|style|width|(?:top|right|bottom|left|block|inline|start|end)(?:-[\w-]+)?))?$/i;

const borderlessClasses = new Set([
  'pa-dropdown-item', 'pa-dropdown-tab', 'llm-catalog-item', 'model-selection-provider-option',
  'bot-new', 'mcp-row__remove', 'code-copy-btn',
  'mcp-status', 'personalization-preset-chip', 'model-routing-tier-badge', 'model-routing-chip',
  'model-routing-resolved-pill', 'skill-capsule-pill', 'message-queue-badge', 'chat-header-automation-badge',
  'chat-header-cap-pill', 'bot-coordination-recommended', 'bot-coordination-badge', 'bot-coordination-disposition',
  'approval-card-action-pill', 'bot-bus-lease-pill', 'bot-cap-tag', 'bot-cap-builtin-pill',
  'matter-badge', 'matter-lineage', 'matter-chip', 'matter-run-chip', 'matter-pr-chip', 'matter-run-more',
  'bot-tb-status', 'bot-tb-chip', 'bot-task-ref-chip', 'bot-work-panel-count', 'account-usage-status',
  'llm-provider-chip', 'llm-badge-default', 'llm-metadata-state', 'llm-model-connection-badge', 'llm-catalog-status',
  'za-status-badge', 'sidebar-version-dev-tag', 'workbench-diff-badge', 'resource-source-label', 'resource-native-window-error',
]);

function isBlueRgb([r, g, b]) {
  const max = Math.max(r, g, b);
  const spread = max - Math.min(r, g, b);
  if (spread <= 7 || max === r) return false;
  const hue = max === g ? 120 + (b - r) * 60 / spread : 240 + (r - g) * 60 / spread;
  return hue >= 165 && hue <= 260;
}

function hasBlueLiteral(value) {
  for (const [hex] of value.matchAll(/#(?:[\da-f]{8}|[\da-f]{6}|[\da-f]{4}|[\da-f]{3})\b/gi)) {
    const channels = hex.slice(1).match(hex.length <= 5 ? /./g : /../g).slice(0, 3);
    if (isBlueRgb(channels.map(channel => parseInt(channel.length === 1 ? channel.repeat(2) : channel, 16)))) return true;
  }
  for (const [, channels] of value.matchAll(/\brgba?\(([^()]*)\)/gi)) {
    const rgb = channels.trim().split(/[\s,/]+/).slice(0, 3).map(channel =>
      channel.endsWith('%') ? parseFloat(channel) * 2.55 : Number(channel));
    if (isBlueRgb(rgb)) return true;
  }
  for (const [, angle, unit] of value.matchAll(/\bhsla?\(\s*(-?\d*\.?\d+)(deg|rad|grad|turn)?(?=[\s,])/gi)) {
    const degrees = Number(angle) * ({ turn: 360, rad: 180 / Math.PI, grad: 0.9 }[unit] ?? 1);
    const hue = (degrees % 360 + 360) % 360;
    if (hue >= 165 && hue <= 260) return true;
  }
  return /(?<![#\w-])(?:blue|aqua|cyan|deepskyblue|dodgerblue|royalblue|steelblue|lightskyblue)(?![\w-])/i.test(value);
}

function targetsBorderlessSurface(selector) {
  return list.comma(selector).some(branch => {
    const subject = list.space(branch.replace(/\s*([+>~])\s*/g, ' $1 ')).at(-1) ?? '';
    if (subject.includes('::')) return false;
    const positive = subject.replace(/:not\([^()]*\)/g, '');
    return [...positive.matchAll(/\.([\w-]+)/g)].some(([, name]) => borderlessClasses.has(name))
      || /\[role\s*=\s*['"]?menuitem(?:checkbox|radio)?['"]?\]/i.test(positive)
      || /\.pa-overflow-menu\b/.test(branch) && /^button\b/.test(subject)
      || /\.permission-gate-strip[\w-]*\b/.test(branch) && /\.badge\b/.test(subject)
      || /^(?:span|code)(?![\w-])/.test(subject)
        && /\.(?:empty-actions|context-row|row-meta|za-card-meta|timeline-summary|timeline-iteration|timeline-tool|message-meta)(?![\w-])/.test(branch);
  });
}

function isInvisibleBorder(value) {
  // Transparent borders may reserve layout space. Color overrides are checked separately.
  return /^(?:(?:0(?:px)?|none|hidden|transparent)\s*)+$|^\d+(?:\.\d+)?px\s+(?:solid|dashed)\s+transparent$/i.test(value.trim());
}

const segmentedStrokeSelector = /(?:appearance-segmented|shortcut-send-choice|security-segments|mcp-segment|usage-segment-quiet|usage-segment|workbench-diff-segmented|workbench-diff-segment|bot-tray-segments|bot-tray-seg|bot-segment-thumb|capability-tabs|skill-view-tabs|skill-sub-tabs|skill-marketplace-install-scope|pa-dropdown-tabs|pa-dropdown-tab|resource-document-modes|resource-document-mode|resource-source-segments|resource-source-segment|reasoning-request-channel-options|peer-canvas-segments|peer-canvas-segment)(?=__|--|[^\w-]|$)/;

function isSegmentStroke(prop, value) {
  const trimmed = value.trim();
  if (/^border(?:-(?:top|right|bottom|left|block|inline|start|end))?$/.test(prop)) return !/^(?:0|0px|none|hidden)$/.test(trimmed);
  if (/^border-(?:width|(?:top|right|bottom|left|block|inline|start|end)-width)$/.test(prop)) return !/^(?:0|0px)$/.test(trimmed);
  if (/^border-(?:style|(?:top|right|bottom|left|block|inline|start|end)-style)$/.test(prop)) return !/^(?:none|hidden)$/.test(trimmed);
  return false;
}

function checkCssEdges(file, css, fail) {
  const relative = file.replaceAll('\\', '/').replace(/^.*\/renderer\/src\//, '');
  const isTokenSheet = relative === 'styles/tokens.css';
  css.walkDecls(focusColorToken, declaration => {
    if (accentToken.test(declaration.value) || hasBlueLiteral(declaration.value)) {
      fail(declaration.source.start.offset, 'Focus color tokens must stay neutral');
    } else if (!isTokenSheet) {
      fail(declaration.source.start.offset, 'Define focus color tokens in styles/tokens.css');
    }
  });
  if (isTokenSheet) return;
  css.walkRules(rule => {
    const selector = rule.selector.replace(/\s+/g, ' ').trim();
    const focused = focusSelector.test(selector);
    const borderless = targetsBorderlessSurface(selector);
    const segmented = segmentedStrokeSelector.test(selector);
    if (!focused && !borderless && !segmented) return;
    let forcedColors = false;
    for (let parent = rule.parent; parent; parent = parent.parent) {
      if (parent.name === 'media' && /^\(forced-colors:\s*active\)$/.test(parent.params)) forcedColors = true;
    }
    rule.walkDecls(declaration => {
      const { prop, value } = declaration;
      if (declaration.parent !== rule) return;
      if (focused && focusEdge.test(prop) && (accentToken.test(value) || hasBlueLiteral(value))) {
        fail(declaration.source.start.offset, 'Use neutral --ui-focus-* tokens for focus indicators');
      }
      if (borderless && !forcedColors && borderProperty.test(prop) && !isInvisibleBorder(value)
          && !(focused && /^(?:border-color|border)$/.test(prop) && /var\(--ui-focus-color\)/.test(value))) {
        fail(declaration.source.start.offset, 'Keep the menu option, light icon button or badge borderless');
      }
      if (segmented && !forcedColors && isSegmentStroke(prop, value)) {
        fail(declaration.source.start.offset, 'Segmented controls use a solid fill without a stroke');
      }
    });
  });
}

export function checkUiSource(file, source) {
  const errors = [];
  const fail = (position, message) => errors.push(`${file}:${source.slice(0, position).split('\n').length}: ${message}`);
  if (file.endsWith('.css')) {
    const css = source.replace(/\/\*[\s\S]*?\*\//g, match => match.replace(/[^\n]/g, ' '));
    // Token definitions are the sole numeric scale; 0/inherit join surfaces.
    if (!file.endsWith('/styles/tokens.css')) {
      for (const match of css.matchAll(/border(?:-[\w-]+)?-radius\s*:\s*([^;{}]+)/g)) {
        const value = match[1];
        const withoutVars = value.replace(/var\((--[\w-]+)\)/g, (_, name) => {
          if (!radiusName.test(name)) fail(match.index, `Use a semantic UI radius, found ${name}`);
          return 'TOKEN';
        });
        if (/\d+(?:\.\d+)?(?:px|rem|em|%)/.test(withoutVars) && !/^calc\(TOKEN - [1-3]px\)$/.test(withoutVars.trim())) {
          // An inset may subtract its actual border/padding; additions create another scale.
          if (!/^calc\(TOKEN - 1px\) calc\(TOKEN - 1px\) 0 0$/.test(withoutVars.trim()))
            fail(match.index, 'Hardcoded radius; choose a semantic UI radius');
        }
      }
      for (const match of css.matchAll(/\brounded(?:-\[[^\]]+\]|-[\w-]+)?/g)) {
        const token = match[0].match(/^rounded-\[var\((--[\w-]+)\)\]$/)?.[1];
        if (match[0] !== 'rounded-none' && (!token || !radiusName.test(token)))
          fail(match.index, 'Tailwind rounding must use a semantic UI radius');
      }
    }
    let parsed;
    try {
      parsed = parse(source, { from: file });
    } catch (error) {
      return [`${file}:${error.line ?? 1}: ${error.reason ?? error.message}`];
    }
    checkCssEdges(file, parsed, fail);
    parsed.walkRules(rule => {
      const { selector } = rule;
      const body = rule.nodes.map(node => node.toString()).join(';');
      // Dots, progress bars, switch geometry, sheen, separators and tooltip tips
      // are surfaces. Directional/stroke control icons must be SVG.
      if (/icon|chevron|spin|arrow|loading-mark/.test(selector) && !/tooltip|sidebar-conv-spinner|tool-progress-spinner/.test(selector)
        && (/spin|loading-mark/.test(selector) || /transform:[^;]*rotate/.test(body))
        && (/border(?:-(?:top|right|bottom|left))?\s*:[^;]*(?:solid|dashed)/.test(body) || /@apply[^;]*\bborder-(?:[trbl]|[1248])\b/.test(body)))
        fail(rule.source.start.offset, 'CSS draws a control icon; use PeerIcon or an existing SVG');
      if (/font-family\s*:[^;]*(?:FontAwesome|Material Icons|iconfont|IcoMoon)/i.test(body)
        || /content\s*:\s*['"][→←↑↓▶▼►▾▸✓✔✕⚠\\]/.test(body))
        fail(rule.source.start.offset, 'Font/generated icon; use SVG');
    });
    return errors;
  }
  if (!/\.[jt]sx?$/.test(file)) return errors;
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const inIconSlot = node => {
    // A sign followed by a dynamic count is data, e.g. +{additions}.
    if (ts.isJsxText(node) && ts.isJsxElement(node.parent)
      && node.parent.children.some(child => ts.isJsxExpression(child) && child.expression)) return false;
    for (let parent = node.parent; parent; parent = parent.parent) {
      // Attribute values (labels, class names, styles) are not rendered content.
      if (ts.isJsxAttribute(parent)) return false;
      if (ts.isCallExpression(parent) || ts.isObjectLiteralExpression(parent)) return false;
      if (!ts.isJsxElement(parent)) continue;
      const opening = parent.openingElement;
      const tag = opening.tagName.getText(tree);
      if (['kbd', 'code', 'pre'].includes(tag)) return false;
      if (tag === 'button' || /(?:icon|chevron)/i.test(opening.attributes.getText(tree))) return true;
    }
    return false;
  };
  const visit = node => {
    const text = ts.isJsxText(node) || ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node) ? node.text : '';
    if (text.trim() && (iconGlyph.test(text) || privateGlyph.test(text)) && inIconSlot(node))
      fail(node.pos, 'Text glyph in a control icon slot; use SVG');
    if (ts.isPropertyAssignment(node) && node.name.getText(tree).replace(/['"]/g, '') === 'borderRadius') {
      const initializer = node.initializer;
      const value = ts.isStringLiteral(initializer) || ts.isNoSubstitutionTemplateLiteral(initializer) ? initializer.text : initializer.getText(tree);
      const token = value.match(/^var\((--[\w-]+)\)$/)?.[1];
      if (!['inherit', '0'].includes(value) && (!token || !radiusName.test(token)))
        fail(node.pos, 'Inline rounding must use a semantic UI radius');
    }
    if (ts.isJsxAttribute(node) && node.name.getText(tree) === 'className' && node.initializer) {
      for (const match of node.initializer.getText(tree).matchAll(/\brounded(?:-\[[^\]]+\]|-[\w-]+)?/g)) {
        const token = match[0].match(/^rounded-\[var\((--[\w-]+)\)\]$/)?.[1];
        if (match[0] !== 'rounded-none' && (!token || !radiusName.test(token)))
          fail(node.pos, 'JSX rounding must use a semantic UI radius');
      }
    }
    if (ts.isJsxElement(node) && node.openingElement.tagName.getText(tree) === 'summary') {
      const children = node.children.map(child => child.getText(tree)).join('');
      if (!/<(?:PeerIcon|svg)\b/.test(children)) fail(node.pos, 'Summary needs an explicit SVG disclosure icon');
    }
    ts.forEachChild(node, visit);
  };
  visit(tree);
  return errors;
}

export function checkUiTree(directory = path.join(root, 'apps/desktop/renderer/src')) {
  const errors = [];
  function walk(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(file);
      else if (/\.(css|tsx?|jsx?)$/.test(file) && !/\.test\./.test(file))
        errors.push(...checkUiSource(path.relative(root, file), readFileSync(file, 'utf8')));
    }
  }
  walk(directory);
  return errors;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const errors = checkUiTree();
  if (errors.length) { console.error(errors.join('\n')); process.exitCode = 1; }
  else console.log('UI radius, SVG, focus and border conventions passed.');
}
