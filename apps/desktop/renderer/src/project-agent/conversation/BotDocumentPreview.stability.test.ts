import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { DocumentPreviewContext } from '../../chat/components/markdown/DocumentPreviewContext.ts';

interface Slot { deps?: readonly unknown[]; value: unknown }
interface Instance {
  slots: Slot[];
  props: Record<string, unknown> | null;
  reads: object[];
  readValues: Map<object, unknown>;
  rendered: boolean;
}

const instances = new Map<Function, Instance>();
let slots: Slot[] = [];
let cursor = 0;
let reads: object[] = [];
const contexts = new Map<object, unknown>();
let inlineRenders = 0;

function useRef(value: unknown) {
  const index = cursor++;
  slots[index] ??= { value: { current: value } };
  return slots[index]!.value as { current: unknown };
}
function useMemo<T>(factory: () => T, deps: readonly unknown[]): T {
  const index = cursor++;
  const previous = slots[index];
  if (!previous?.deps || deps.some((dep, position) => !Object.is(dep, previous.deps?.[position]))) {
    slots[index] = { deps, value: factory() };
  }
  return slots[index]!.value as T;
}
function useState<T>(initial: T | (() => T)): [T, (next: T | ((value: T) => T)) => void] {
  const index = cursor++;
  if (!slots[index]) slots[index] = { value: typeof initial === 'function' ? (initial as () => T)() : initial };
  return [slots[index]!.value as T, (next) => {
    const value = slots[index]!.value as T;
    slots[index] = { value: typeof next === 'function' ? (next as (value: T) => T)(value) : next };
  }];
}
function useContext(context: object) {
  reads.push(context);
  return contexts.get(context) ?? null;
}
function memo<T extends Function>(component: T): T {
  const wrapped = ((props: Record<string, unknown>) => component(props)) as unknown as T & { memoOf: T };
  wrapped.memoOf = component;
  return wrapped;
}
function sameProps(previous: Record<string, unknown> | null, next: Record<string, unknown>) {
  if (!previous) return false;
  const keys = Object.keys(next);
  return keys.length === Object.keys(previous).length && keys.every((key) => Object.is(previous[key], next[key]));
}
let providerValue: unknown;
function renderNode(node: any): void {
  if (node == null || typeof node !== 'object') return;
  if (Array.isArray(node)) { node.forEach(renderNode); return; }
  if (node.type === DocumentPreviewContext.Provider) {
    providerValue = node.props.value;
    const previous = contexts.get(DocumentPreviewContext);
    contexts.set(DocumentPreviewContext, node.props.value);
    renderNode(node.props.children);
    contexts.set(DocumentPreviewContext, previous);
    return;
  }
  if (typeof node.type !== 'function') { renderNode(node.props?.children); return; }
  const target = node.type.memoOf ?? node.type;
  let instance = instances.get(target);
  if (!instance) {
    instance = { slots: [], props: null, reads: [], readValues: new Map(), rendered: false };
    instances.set(target, instance);
  }
  if (node.type.memoOf && instance.rendered && sameProps(instance.props, node.props ?? {})
    && instance.reads.every((context) => Object.is(instance!.readValues.get(context), contexts.get(context)))) return;
  const savedSlots = slots;
  const savedCursor = cursor;
  const savedReads = reads;
  slots = instance.slots;
  cursor = 0;
  reads = [];
  const result = target(node.props);
  instance.reads = reads;
  instance.readValues = new Map(reads.map((context) => [context, contexts.get(context)]));
  instance.props = node.props ?? {};
  instance.rendered = true;
  instance.slots = slots;
  slots = savedSlots;
  cursor = savedCursor;
  reads = savedReads;
  renderNode(result);
}

function loadPreview() {
  const exports: { BotDocumentPreview?: Function } = {};
  const jsx = {
    jsx: (type: unknown, props: unknown) => ({ type, props }),
    jsxs: (type: unknown, props: unknown) => ({ type, props }),
  };
  runInNewContext(ts.transpileModule(readFileSync(new URL('./BotDocumentPreview.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText, {
    exports,
    require(id: string) {
      if (id === 'react') return { useMemo, useRef };
      if (id === 'react/jsx-runtime') return jsx;
      if (id === '../../chat/components/markdown/DocumentPreviewContext') return { DocumentPreviewContext };
      if (id === '../state/botResourceReference') return { resolveBotResourceDisplay: (path: string) => path };
      if (id === '../../workbench/ResourceWorkspaceContext') return {
        useResourceWorkspaceActions: () => stableActions,
        useResourcePreviewAccess: () => true,
      };
      throw new Error(id);
    },
  });
  return exports.BotDocumentPreview!;
}

const stableActions = {
  openReference() {},
  locate() {},
  openUrl() {},
};
function createProbe() {
  return memo(function InlineProbe() {
    useContext(DocumentPreviewContext);
    inlineRenders += 1;
    return null;
  });
}
const probes = [createProbe(), createProbe(), createProbe()];

test('document preview identity survives open and tab changes and inline nodes do not rerender', () => {
  const BotDocumentPreview = loadPreview();
  const i18n = { locale: 'zh-CN' };
  let open = false;
  let tab = 'launcher';
  function Host() {
    const [, setOpen] = useState(open);
    const [, setTab] = useState(tab);
    setOpen(open);
    setTab(tab);
    return {
      type: BotDocumentPreview,
      props: {
        workspaceId: 'ws',
        i18n,
        children: probes.map((probe) => ({ type: probe, props: {} })),
      },
    };
  }
  const host: Instance = { slots: [], props: null, reads: [], readValues: new Map(), rendered: false };
  instances.set(Host, host);
  const paint = () => {
    slots = host.slots;
    cursor = 0;
    const tree = Host();
    host.slots = slots;
    renderNode(tree);
  };
  paint();
  const first = providerValue;
  const mounted = inlineRenders;
  assert.equal(mounted, 3);
  open = true;
  tab = 'browser';
  paint();
  open = false;
  tab = 'documents';
  paint();
  assert.equal(Object.is(first, providerValue), true);
  assert.equal(inlineRenders - mounted, 0);
  i18n.locale = 'en';
  paint();
  assert.equal(Object.is(first, providerValue), false);
  assert.equal(inlineRenders - mounted, 3);
});
