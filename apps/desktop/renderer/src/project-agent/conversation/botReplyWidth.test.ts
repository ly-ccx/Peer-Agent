import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const conversationCss = readFileSync(new URL('../styles/bot-conversation.css', import.meta.url), 'utf8');
const interactiveCss = readFileSync(new URL('./InlineInteractiveReplies.css', import.meta.url), 'utf8');

function ruleBody(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`^${escaped}\\s*\\{([^}]*)\\}`, 'm'))
    ?? css.match(new RegExp(`^${escaped},\\n[^{}]+\\{([^}]*)\\}`, 'm'));
  assert.ok(match, `Missing CSS rule for ${selector}`);
  return match[1];
}

test('bot text bubbles fit their content and can grow to the conversation width', () => {
  for (const selector of [
    '.bot-reply > .bot-reply-body',
    '.bot-stopped-reply > .bot-reply-body',
    '.bot-unavailable-reply > .bot-reply-body',
    '.bot-continuous-paragraphs > .bot-reply-body',
    '.bot-narration:not(.bot-continuous-paragraphs) .markdown-content > *',
  ]) {
    const body = ruleBody(conversationCss, selector);
    assert.match(body, /^\s*width: fit-content;/m, selector);
    assert.match(body, /^\s*max-width: 100%;/m, selector);
    assert.match(body, /^\s*min-width: 0;/m, selector);
    assert.match(body, /^\s*align-self: flex-start;/m, selector);
  }
});

test('reply action and card host and inline interactive cards retain the full column', () => {
  assert.match(ruleBody(conversationCss, '.bot-reply'), /^\s*width: 100%;/m);
  const cards = ruleBody(interactiveCss, '.bot-inline-interactive-list');
  assert.match(cards, /^\s*width: 100%;/m);
  assert.match(cards, /^\s*max-width: 100%;/m);
  assert.doesNotMatch(cards, /680px/);
});

test('inline task references use the full reply width inside its padding', () => {
  const refs = ruleBody(conversationCss, '.bot-reply-task-references.bot-inline-worker-feed');
  assert.match(refs, /^\s*width: calc\(100% - 2 \* var\(--bot-reply-inline-padding\)\);/m);
  assert.match(refs, /^\s*max-width: 100%;/m);
  assert.doesNotMatch(refs, /680px/);
});
