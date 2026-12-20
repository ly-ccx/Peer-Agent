import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const workspaceCss = readFileSync(new URL('../project-agent/styles/bot-task-workspace.css', import.meta.url), 'utf8');
const chatCss = readFileSync(new URL('../chat/styles/chat-surface.css', import.meta.url), 'utf8');
const touchBarCss = readFileSync(new URL('../project-agent/styles/bot-touchbar.css', import.meta.url), 'utf8');
const embeddedChat = '.bot-task-workspace .bot-inline-scene--seamless .chat-surface';

function ruleBody(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`^${escaped}(?:,\\n[^{}]+)?\\s*\\{([^}]*)\\}`, 'm'));
  assert.ok(match, `Missing CSS rule for ${selector}`);
  return match[1];
}

test('the seamless worker chat shares the task workspace paper', () => {
  const paper = /background:\s*var\(--paper-base\);/;
  for (const selector of [
    '.bot-task-workspace',
    embeddedChat,
    `${embeddedChat} > .chat-composer-wrap`,
  ]) {
    assert.match(ruleBody(workspaceCss, selector), paper, selector);
  }
  // The scroller and task composer shell let the paper underneath show through.
  const background = /(?:^|[;\n])\s*background(?:-color|-image)?\s*:/;
  assert.doesNotMatch(ruleBody(chatCss, '.chat-thread'), background);
  assert.doesNotMatch(ruleBody(touchBarCss, '.bot-composer-shell'), background);
});

test('standalone chat and its composer backing keep the shared chrome canvas', () => {
  const canvas = /background:\s*var\(--chrome-canvas\);/;
  for (const selector of ['.chat-surface', '.chat-composer-wrap', '.chat-composer-wrap--empty-home']) {
    assert.match(ruleBody(chatCss, selector), canvas, selector);
  }
  assert.doesNotMatch(workspaceCss, /^\.chat-(?:surface|composer-wrap)\b/m);
});

test('the floating plan leaves composer layout fixed and bounds its scrollable details', () => {
  const planCss = readFileSync(new URL('../project-agent/styles/task-working-plan-strip.css', import.meta.url), 'utf8');
  assert.doesNotMatch(workspaceCss, /\.bot-task-strip/);
  const pill = ruleBody(planCss, '.bot-working-plan-strip');
  assert.match(pill, /width: fit-content;/);
  assert.match(pill, /max-width: min\(520px,/);
  assert.match(pill, /border-radius: var\(--ui-radius-pill\)/);
  assert.match(pill, /transition: opacity[^,;]+;/);
  assert.match(ruleBody(planCss, '.bot-working-plan-strip[aria-expanded="true"]'),
    /opacity: 0;[^}]+pointer-events: none;[^}]+visibility: hidden;/);
  assert.match(ruleBody(planCss, '.bot-working-plan-details'), /position: absolute;[^}]+inset-block-end: 0;/);
  assert.match(ruleBody(planCss, '.bot-working-plan-scroll'), /max-height: min\(240px, 34vh\)[^}]+overflow: auto/);
  assert.match(ruleBody(planCss, '.bot-working-plan-note'), /text-overflow: ellipsis;[^}]+white-space: nowrap/);
  assert.match(ruleBody(planCss, '.bot-working-plan-steps > li[data-status="in_progress"] .bot-working-plan-note'), /-webkit-line-clamp: 2/);
});

test('a narrow task composer gives the frozen model room to wrap beside access controls', () => {
  assert.match(workspaceCss, /@container task-stage \(max-width: 440px\) \{\s*\.bot-task-stage > \.bot-composer-shell/);
  assert.match(workspaceCss, /@container task-followup \(max-width: 500px\) \{\s*\.bot-task-followup-leading \{ flex-wrap: wrap/);
});

test('TaskWorkspaceView and ReadOnlyConversationView preserve an unbroken flex height chain for scrolling', () => {
  const resourceCss = readFileSync(new URL('../workbench/resource-workspace.css', import.meta.url), 'utf8');
  for (const [css, selector] of [
    [chatCss, '.chat-surface-shell'],
    [workspaceCss, '.bot-task-conversation-stage'],
    [workspaceCss, '.bot-inline-scene--seamless'],
    [workspaceCss, '.bot-inline-scene--seamless > .conversation-chat-drawer-shell'],
    [workspaceCss, '.bot-inline-scene--seamless .conversation-chat-drawer__body'],
    [resourceCss, '.conversation-chat-drawer__body'],
  ] as const) {
    const body = ruleBody(css, selector);
    assert.match(body, /display:\s*flex;/, selector);
    assert.match(body, /flex-direction:\s*column;/, selector);
    assert.match(body, /min-height:\s*0;/, selector);
    assert.match(body, /overflow:\s*hidden;/, selector);
  }
  assert.match(ruleBody(chatCss, '.chat-thread'), /overflow-y:\s*auto;/);
  assert.match(ruleBody(chatCss, '.chat-thread'), /min-height:\s*0;/);
  assert.match(ruleBody(workspaceCss, '.bot-task-workspace .bot-inline-scene--seamless .chat-thread'), /padding-bottom:\s*var\(--space-5\);/);
  assert.match(ruleBody(chatCss, '.chat-surface--readonly .chat-scroll-bottom-btn'), /bottom:\s*var\(--space-4\);/);
});

test('task failure notices render as inset Frost diagnostic cards with muted mono code pills', () => {
  const notice = ruleBody(workspaceCss, '.bot-task-notice');
  assert.match(notice, /margin:\s*var\(--space-2\)\s+var\(--space-4\)\s+var\(--space-1\);/);
  assert.match(notice, /padding:\s*10px\s+14px;/);
  assert.match(notice, /border:\s*1px solid var\(--chrome-hairline\);/);
  assert.match(notice, /border-radius:\s*var\(--ui-radius-(?:panel|control)\);/);

  const danger = ruleBody(workspaceCss, '.bot-task-notice[data-tone="danger"]');
  assert.match(danger, /background:\s*color-mix\(in srgb,\s*var\(--state-danger\)\s+5%,\s*var\(--paper-raised\)\);/);
  assert.match(danger, /border-color:\s*color-mix\(in srgb,\s*var\(--state-danger\)\s+22%,\s*var\(--chrome-hairline\)\);/);

  const code = ruleBody(workspaceCss, '.bot-task-notice-code');
  assert.match(code, /font-family:\s*var\(--font-mono\);/);
  assert.match(code, /font-size:\s*11px;/);
  assert.match(code, /color:\s*var\(--graphite-soft\);/);
});

test('task stage worker progress and finalization align to the centered composer column width', () => {
  assert.match(
    workspaceCss,
    /\.bot-task-stage > \.worker-progress,\s*\.bot-task-stage > \.matter-finalization\s*\{[^}]*width:\s*var\(--bot-column-width,\s*min\(800px,\s*calc\(100% - 48px\)\)\);[^}]*margin-inline:\s*auto;/,
  );
  const progressMatch = workspaceCss.match(/^\.bot-task-stage > \.worker-progress\s*\{([^}]*)\}/m);
  assert.ok(progressMatch, 'Missing dedicated .bot-task-stage > .worker-progress rule');
  const progress = progressMatch[1];
  assert.match(progress, /padding:\s*2px 14px 8px;/);
  assert.match(progress, /font-size:\s*12px;/);
  assert.match(progress, /color:\s*var\(--graphite-soft\);/);
  assert.match(progress, /line-height:\s*1\.45;/);
  assert.match(
    workspaceCss,
    /@container task-stage \(max-width: 440px\)\s*\{\s*\.bot-task-stage > \.bot-composer-shell,\s*\.bot-task-stage > \.worker-progress,\s*\.bot-task-stage > \.matter-finalization\s*\{[^}]*width:\s*calc\(100% - 2 \* var\(--space-2\)\);/,
  );
});
