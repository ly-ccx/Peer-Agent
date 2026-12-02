import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { Children, isValidElement, type ReactElement, type ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import * as protocol from '@peer-agent/protocol';
import ts from 'typescript';
import * as catParts from '../botCatParts.ts';

type Node = ReactElement<{
  children?: ReactNode;
  className?: string;
  'aria-label'?: string;
  'aria-pressed'?: boolean;
  onClick?: (event: { currentTarget: { focus(): void } }) => void;
}>;
function descendants(tree: ReactNode): Node[] {
  return Children.toArray(tree).filter(isValidElement).flatMap(element => {
    const node = element as Node;
    return [node, ...descendants(node.props.children)];
  });
}

test('avatar workshop controls submit one patch per selection, shuffle and clear', async () => {
  const workspaceId = 'legacy';
  const profile = {
    displayName: 'Cat',
    avatar: { kind: 'generated', color: '#0891b2', shape: 'pill', head: null, neck: 'scarf', backdrop: false },
  };
  const writes: protocol.BotAvatarPartsPatch[] = [];
  const reads: unknown[] = [];
  const draws = [0, 0.53, 0.85];
  let saved: Promise<unknown> | undefined;
  const action = {
    busy: false,
    run(write: () => Promise<unknown>) { saved = write(); },
  };
  const dependencies: Record<string, unknown> = {
    '@peer-agent/protocol': protocol,
    react: { useEffect() {}, useRef: (current: unknown) => ({ current }), useState: () => [false], useId: () => 'name' },
    'react/jsx-runtime': jsxRuntime,
    '../../ui/forms/useEditableResource': { useEditableResource: () => ({ draft: 'Cat' }) },
    '../../ui/forms/useSettingsAction': { useSettingsAction: () => action },
    '../../clientApi': { clientApi: { projectAgentUpdateProfile: async request => {
      assert.equal(request.workspaceId, workspaceId);
      writes.push({ ...request.avatarParts });
      return { ok: true, profile };
    } } } satisfies { clientApi: { projectAgentUpdateProfile(request: {
      workspaceId: string; avatarParts: protocol.BotAvatarPartsPatch;
    }): Promise<unknown> } },
    '../botCatParts': { ...catParts, shuffleCatParts: (shape: catParts.BotAvatarShape) =>
      catParts.shuffleCatParts(shape, () => draws.shift()!) },
  };
  const exports: Record<string, CallableFunction> = {};
  const source = readFileSync(new URL('./BotSettingsTab.tsx', import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, { compilerOptions: {
    module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX,
  } }).outputText, {
    exports,
    require: (id: string) => dependencies[id] ?? new Proxy({}, { get: () => () => null }),
  });
  const settings = exports.BotSettingsTab!({
    profile, workspaceId, i18n: { t: (key: string) => key },
    modelControls: {}, onProfile: (receipt: unknown) => reads.push(receipt),
  });
  const workshop = descendants(settings).find(node => typeof node.type === 'function' && node.type.name === 'CatAvatarWorkshop');
  assert.ok(workshop && typeof workshop.type === 'function');
  const nodes = descendants((workshop.type as (props: unknown) => ReactNode)(workshop.props));
  const group = (key: string) => nodes.find(node => node.props['aria-label'] === 'projectAgent.drawer.settings.' + key);
  const click = async (button: Node | undefined) => {
    assert.ok(button?.props.onClick);
    button.props.onClick({ currentTarget: { focus() {} } });
    await saved;
  };
  const swatches = nodes.filter(node => node.props.className === 'bot-avatar-color');
  assert.equal(swatches.length, 8);
  assert.equal(swatches[6]?.props['aria-pressed'], true);
  const coats = nodes.filter(node => node.props.className === 'bot-cat-part-tile');
  assert.equal(coats.length, 8);
  const head = descendants(group('avatarTab.head')).filter(node => node.type === 'button');
  const neck = descendants(group('avatarTab.neck')).filter(node => node.type === 'button');
  assert.equal(head.length, 8);
  assert.equal(neck.length, 7);
  assert.equal(head[0]?.props['aria-pressed'], true);
  assert.equal(neck[2]?.props['aria-pressed'], true);
  const [shuffle, clear] = nodes.filter(node => node.props.className === 'ui-button bot-cat-studio-action');
  await click(swatches[0]);
  await click(coats[0]);
  await click(head[2]);
  await click(neck[0]);
  await click(shuffle);
  await click(clear);
  assert.deepEqual(writes, [
    { color: '#6474e5', shape: 'star' },
    { shape: 'square' },
    { head: 'glasses' },
    { neck: 'none' },
    { shape: 'square', head: 'vermeer', neck: 'sailor' },
    { head: 'none', neck: 'none' },
  ]);
  assert.deepEqual(reads, Array(writes.length).fill(profile));
});
