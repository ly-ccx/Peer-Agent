import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import ts from 'typescript';

const renderer = new URL('../', import.meta.url);
const dictionaries = new URL('../../../../../packages/i18n/src/', import.meta.url);
const sharedUi = new URL('../../../../../packages/ui/src/', import.meta.url);
const forbidden = /Runtime Projection|group_handoff|能力未投影|briefRevision|originKind|DevToolsActivePort/i;
const hexOrRgb = /#(?:[a-f0-9]{8}|[a-f0-9]{6}|[a-f0-9]{4}|[a-f0-9]{3})\b|\brgba?\s*\(/gi;
const important = /!\s*important\b/gi;

function sources(root: URL) {
  return readdirSync(root, { recursive: true, encoding: 'utf8' }).sort()
    .filter(name => /\.(?:tsx?|css)$/.test(name) && !/\.(?:test|spec|d)\.ts/.test(name))
    .map(name => new URL(name, root));
}

function visitLiterals(file: ts.SourceFile, visit: (node: ts.Node, text: string) => void) {
  function walk(node: ts.Node) {
    if (ts.isStringLiteralLike(node) || ts.isJsxText(node) || ts.isTemplateHead(node)
      || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) visit(node, node.text);
    ts.forEachChild(node, walk);
  }
  walk(file);
}

function internalDiscriminant(node: ts.Node) {
  const parent = node.parent;
  return ts.isLiteralTypeNode(parent) || ts.isCaseClause(parent) && node === parent.expression
    || ts.isPropertyAssignment(parent) && parent.name === node
    || ts.isBinaryExpression(parent) && [ts.SyntaxKind.EqualsEqualsEqualsToken,
      ts.SyntaxKind.ExclamationEqualsEqualsToken].includes(parent.operatorToken.kind);
}

function advancedBrowserLabel(node: ts.Node, file: ts.SourceFile) {
  if (!file.fileName.endsWith('/workspace/BrowserControls.tsx') || !ts.isJsxText(node)
    || node.text.trim() !== 'DevToolsActivePort') return false;
  for (let parent: ts.Node | undefined = node.parent; parent; parent = parent.parent) {
    if (ts.isJsxElement(parent) && parent.openingElement.tagName.getText(file) === 'details') {
      return parent.openingElement.attributes.properties.some(prop =>
        ts.isJsxAttribute(prop) && prop.name.getText(file) === 'data-browser-connection-diagnostics');
    }
  }
  return false;
}

test('renderer and shared UI stay within each file’s color and important budgets', () => {
  const budget: Record<string, [number, number]> = JSON.parse(
    readFileSync(new URL('./visual-style-budget.json', import.meta.url), 'utf8'));
  const issues: string[] = [];
  for (const url of [...sources(renderer), ...sources(sharedUi)]) {
    const name = relative(fileURLToPath(renderer), fileURLToPath(url));
    const css = name.endsWith('.css');
    if (name === 'appearance/paletteRegistry.ts') continue;
    const src = readFileSync(url, 'utf8');
    const values: string[] = [];
    if (css) values.push(src.replace(/\/\*[\s\S]*?\*\//g, ''));
    else visitLiterals(ts.createSourceFile(name, src, ts.ScriptTarget.Latest, true), (_, text) => values.push(text));
    const text = values.join('\n');
    const colors = name === 'styles/tokens.css' ? 0 : [...text.matchAll(hexOrRgb)].length;
    const overrides = [...text.matchAll(important)].length;
    const [allowedColors, allowedOverrides] = budget[name] ?? [0, 0];
    if (colors > allowedColors || overrides > allowedOverrides) {
      issues.push(`${name}: colors ${colors}/${allowedColors}, !important ${overrides}/${allowedOverrides}`);
    }
  }
  assert.deepEqual(issues, []);
});

test('internal protocol names stay outside everyday copy', () => {
  const issues: string[] = [];
  for (const url of [...sources(renderer), ...sources(sharedUi), ...sources(dictionaries)]) {
    if (url.pathname.endsWith('.css')) continue;
    const name = fileURLToPath(url);
    const file = ts.createSourceFile(name, readFileSync(url, 'utf8'), ts.ScriptTarget.Latest, true);
    visitLiterals(file, (node, text) => {
      if (forbidden.test(text) && !internalDiscriminant(node) && !advancedBrowserLabel(node, file)) {
        const line = file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1;
        issues.push(`${name}:${line}: ${text.trim()}`);
      }
    });
  }
  assert.deepEqual(issues, []);
});
