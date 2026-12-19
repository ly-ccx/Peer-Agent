import assert from 'node:assert/strict';
import test from 'node:test';
import fc from 'fast-check';
import { propertyOptions } from '../../../../scripts/test-support/property-options.ts';
import { parseMarkdownBlocks } from '../components/markdown/markdownParser.ts';
import {
  buildInlineCanvasSrcdoc,
  INLINE_CANVAS_CSP,
  InlineCanvasPool,
  sanitizeMermaidSvg,
} from '../components/markdown/richMediaPolicy.ts';
import { createCodeHighlightClient, type HighlightTransport } from '../components/markdown/codeHighlightWorkerClient.ts';
import { createLeadingFrameBatch } from './frameCoalescer.ts';
import { advanceMarkdownOpenSlot, type MarkdownOpenSlot } from './streamingMarkdownSlot.ts';
import { stabilizeStreamingTail } from './streamingTailStabilizer.ts';

function splitAtPositions(text: string, cuts: readonly number[]): string[] {
  if (!text) return [''];
  const points = [...new Set(cuts.map(c => Math.max(1, Math.min(text.length, c))))].sort((a, b) => a - b);
  const out: string[] = [];
  let cursor = 0;
  for (const p of points) {
    if (p > cursor) {
      out.push(text.slice(cursor, p));
      cursor = p;
    }
  }
  if (cursor < text.length) out.push(text.slice(cursor));
  return out;
}

const markdownSegment = fc.oneof(
  fc.constant('Hello **world** and `code`.\n\n'),
  fc.constant('## Section Title\n\n'),
  fc.constant('```ts\nconst x = 1;\n```\n\n'),
  fc.constant('~~~js\nreturn x + 1;\n~~~\n\n'),
  fc.constant('```html canvas\n<div>hi</div>\n```\n\n'),
  fc.constant('- alpha\n- beta\n\n- gamma\n- delta\n\n'),
  fc.constant('1. first\n2. second\n\n3. third\n\n'),
  fc.constant('> quote line\n\n'),
  fc.constant('---\n\n'),
  fc.stringMatching(/^[a-zA-Z0-9 .,;:!?()_-]{1,32}$/).map(s => `${s}\n\n`),
);

test('property_streaming_slot_chunk_boundary_equivalence', () => {
  fc.assert(fc.property(
    fc.array(markdownSegment, { minLength: 1, maxLength: 8 }).map(parts => parts.join('')),
    fc.array(fc.nat(400), { minLength: 1, maxLength: 40 }),
    (source, cuts) => {
      const chunks = splitAtPositions(source, cuts);
      let acc = '';
      let slot: MarkdownOpenSlot | undefined;
      for (const chunk of chunks) {
        acc += chunk;
        slot = advanceMarkdownOpenSlot(slot, acc);
        // Every intermediate state preserves exact source length invariant
        assert.equal(slot.sourceLength, acc.length);
        assert.equal(slot.closedSourceLength + slot.openText.length, acc.length);
        assert.equal(acc.slice(slot.closedSourceLength), slot.openText);
      }
      assert.ok(slot);
      const streamedBlocks = [
        ...slot.closed,
        ...(slot.openText.trim() ? parseMarkdownBlocks(slot.openText) : []),
      ];
      const fullBlocks = parseMarkdownBlocks(source);
      assert.deepEqual(streamedBlocks, fullBlocks);
    },
  ), propertyOptions);
});

test('property_streaming_slot_split_closing_fence_never_trapped', () => {
  const fenceChar = fc.constantFrom('`', '~');
  const lang = fc.constantFrom('ts', 'html canvas', 'c++', 'py', '');
  const body = fc.array(fc.stringMatching(/^[a-zA-Z0-9 _=();.+-]{0,24}$/), { maxLength: 4 }).map(lines => lines.join('\n'));
  fc.assert(fc.property(fenceChar, lang, body, fc.constantFrom('a', 'b', 'end'), (ch, info, code, trailer) => {
    const marker = ch.repeat(3);
    const full = `${marker}${info}\n${code}\n${marker}\n\n${trailer}`;
    // Stream 1 character at a time so the closing fence is ALWAYS split across deltas
    let slot: MarkdownOpenSlot | undefined;
    for (let i = 1; i <= full.length; i += 1) {
      slot = advanceMarkdownOpenSlot(slot, full.slice(0, i));
    }
    assert.ok(slot);
    const streamedBlocks = [
      ...slot.closed,
      ...(slot.openText.trim() ? parseMarkdownBlocks(slot.openText) : []),
    ];
    assert.deepEqual(streamedBlocks, parseMarkdownBlocks(full));
  }), propertyOptions);
});

test('property_streaming_slot_prefix_replacement_never_reuses_stale_closed', () => {
  const p = fc.stringMatching(/^[a-z]{3,16}$/);
  fc.assert(fc.property(p, p, p, (a, b, tail) => {
    fc.pre(a !== b);
    const first = `${a}\n\n`;
    const slot1 = advanceMarkdownOpenSlot(undefined, first);
    assert.equal(slot1.openText, '');
    const second = `${b}\n\n${tail}`;
    const slot2 = advanceMarkdownOpenSlot(slot1, second);
    const blocks = [...slot2.closed, ...(slot2.openText.trim() ? parseMarkdownBlocks(slot2.openText) : [])];
    assert.deepEqual(blocks, parseMarkdownBlocks(second));
  }), propertyOptions);
});

test('property_tail_stabilizer_unclosed_fences_and_inline_backslash', () => {
  const infoString = fc.constantFrom('ts', 'html canvas', 'c++', 'rust,no_run', 'objective-c', 'text/plain');
  const body = fc.stringMatching(/^[a-zA-Z0-9 *_\[\]()\n]{0,40}$/);
  fc.assert(fc.property(fc.constantFrom('```', '~~~'), infoString, body, (fence, info, content) => {
    const unclosed = `${fence}${info}\n${content}`;
    assert.equal(stabilizeStreamingTail(unclosed), unclosed);
  }), propertyOptions);

  // Backslash inside inline code span must remain closed (never append extra backtick)
  fc.assert(fc.property(
    fc.stringMatching(/^[a-zA-Z0-9 ]{0,16}$/),
    fc.stringMatching(/^[a-zA-Z0-9 ]{0,16}$/),
    (left, right) => {
      const sample = `${left}\`\\\`${right}`;
      const stabilized = stabilizeStreamingTail(sample);
      assert.equal((stabilized.match(/`/g) ?? []).length, 2);
    },
  ), propertyOptions);
});

test('property_inline_canvas_csp_unbypassable_under_hostile_comments', () => {
  const commentLead = fc.array(
    fc.constantFrom(
      '<!-- <head> -->',
      '<!-- <html><head> -->',
      '  \n  ',
      '<!-- -->',
      '<!-- <meta http-equiv="Content-Security-Policy" content="*"> -->',
    ),
    { maxLength: 4 },
  ).map(parts => parts.join(''));
  const shell = fc.constantFrom(
    '<!doctype html><html><head><title>x</title></head><body>ok</body></html>',
    '<!doctype html><!-- <head> --><html><!-- <head> --><head></head><body>ok</body></html>',
    '<html><body>ok</body></html>',
    '<HEAD><base href="https://evil.example"></HEAD><body>ok</body>',
    '<div>fragment</div>',
  );
  const token = fc.stringMatching(/^[a-z0-9-]{4,16}$/);
  fc.assert(fc.property(commentLead, shell, token, (lead, doc, tok) => {
    const srcdoc = buildInlineCanvasSrcdoc(`${lead}${doc}`, tok, ':root{}');
    // Strip all HTML comments from output; CSP meta tag and boot script MUST survive outside comments!
    const activeHtml = srcdoc.replace(/<!--[\s\S]*?-->/g, '');
    assert.ok(activeHtml.includes(`<meta http-equiv="Content-Security-Policy" content="${INLINE_CANVAS_CSP}">`));
    assert.ok(activeHtml.includes(JSON.stringify(tok)));
    assert.ok(!/<base\b/i.test(activeHtml));
  }), propertyOptions);
});

test('property_mermaid_svg_sanitizer_strips_active_vectors', () => {
  const attack = fc.constantFrom(
    '<script>alert(1)</script>',
    '<iframe src="https://evil.example"></iframe>',
    '<object data="x"></object>',
    '<embed src="x">',
    '<svg/onload="alert(1)"><g/></svg>',
    '<g onclick="alert(1)" onmouseover=x()></g>',
    '<a href="javascript:alert(1)">x</a>',
    '<a xlink:href="data:text/html,<script>1</script>">x</a>',
    '<image href="https://evil.example/p.png"/>',
    '<a href="//evil.example/x">x</a>',
    '<a href="vbscript:msgbox(1)">x</a>',
    '<g style="background:url(https://evil.example/a.png)"></g>',
    '<g style="background:url(javascript:alert(1))"></g>',
  );
  const benign = fc.constantFrom(
    '<g><foreignObject><div>会话标签</div></foreignObject></g>',
    '<rect width="10" height="10" fill="currentColor"/>',
    '<path d="M0 0 L10 10"/>',
  );
  fc.assert(fc.property(
    fc.array(fc.oneof(attack, benign), { minLength: 1, maxLength: 6 }),
    (fragments) => {
      const input = `<svg xmlns="http://www.w3.org/2000/svg">${fragments.join('')}</svg>`;
      const clean = sanitizeMermaidSvg(input);
      assert.ok(clean.includes('<svg'));
      assert.ok(!/<script\b/i.test(clean));
      assert.ok(!/<iframe\b/i.test(clean));
      assert.ok(!/<object\b/i.test(clean));
      assert.ok(!/<embed\b/i.test(clean));
      assert.ok(!/[\s/]on[a-z]+\s*=/i.test(clean));
      assert.ok(!/[\s/](?:href|xlink:href|src)\s*=\s*["']?\s*(?:javascript:|vbscript:|data:|https?:|\/\/)/i.test(clean));
      assert.ok(!/url\(\s*["']?\s*(?:https?:|\/\/|javascript:|data:)/i.test(clean));
    },
  ), propertyOptions);
});

test('property_inline_canvas_pool_bounded_and_leak_free', () => {
  const idArb = fc.constantFrom('c1', 'c2', 'c3', 'c4', 'c5', 'c6', 'c7', 'c8', 'c9');
  const opArb = fc.oneof(
    fc.record({ kind: fc.constant('observe' as const), id: idArb, inView: fc.boolean(), priority: fc.boolean() }),
    fc.record({ kind: fc.constant('height' as const), id: idArb, height: fc.integer({ min: 80, max: 1200 }) }),
    fc.record({ kind: fc.constant('release' as const), id: idArb }),
  );
  fc.assert(fc.property(fc.integer({ min: 1, max: 6 }), fc.array(opArb, { maxLength: 60 }), (limit, ops) => {
    const pool = new InlineCanvasPool(limit);
    let now = 0;
    for (const op of ops) {
      now += 10;
      if (op.kind === 'observe') {
        pool.observe(op.id, op.inView, now, op.priority);
        // Repeating the identical observation must NOT emit a spurious version bump
        const vBefore = pool.version;
        pool.observe(op.id, op.inView, now + 1, op.priority);
        assert.equal(pool.version, vBefore);
      } else if (op.kind === 'height') {
        pool.rememberHeight(op.id, op.height);
      } else {
        pool.release(op.id);
        assert.equal(pool.isMounted(op.id), false);
        assert.equal(pool.heightOf(op.id), null);
      }
      assert.ok(pool.mountedIds().length <= limit);
    }
  }), propertyOptions);
});

test('property_leading_frame_batch_coalesces_and_respects_cancel', () => {
  const eventArb = fc.oneof(
    fc.record({ kind: fc.constant('push' as const), value: fc.integer({ min: 1, max: 1000 }), dt: fc.integer({ min: 0, max: 40 }), immediate: fc.boolean() }),
    fc.record({ kind: fc.constant('frame' as const), dt: fc.integer({ min: 0, max: 20 }) }),
    fc.record({ kind: fc.constant('cancel' as const) }),
  );
  fc.assert(fc.property(fc.array(eventArb, { minLength: 1, maxLength: 50 }), (events) => {
    let clock = 100;
    let nextId = 1;
    const queue = new Map<number, () => void>();
    const commits: number[] = [];
    let cancelled = false;
    let lastPushedAfterCancel = false;
    const batch = createLeadingFrameBatch<{ v: number; immediate: boolean }>({
      scheduler: {
        request(cb) { const id = nextId++; queue.set(id, cb); return id; },
        cancel(id) { queue.delete(id); },
      },
      now: () => clock,
      frameMs: 16,
      isImmediate: item => item.immediate,
      commit: item => {
        assert.equal(cancelled, false, 'must never commit after cancel');
        commits.push(item.v);
      },
    });
    let lastValue: number | null = null;
    for (const ev of events) {
      if (ev.kind === 'push') {
        clock += ev.dt;
        if (cancelled) lastPushedAfterCancel = true;
        else lastValue = ev.value;
        batch.push({ v: ev.value, immediate: ev.immediate });
        assert.ok(queue.size <= 1, 'at most one animation frame scheduled at once');
      } else if (ev.kind === 'frame') {
        clock += ev.dt;
        const pending = [...queue.entries()];
        queue.clear();
        for (const [, cb] of pending) cb();
      } else {
        cancelled = true;
        batch.cancel();
        assert.equal(queue.size, 0);
      }
    }
    if (!cancelled) {
      for (const [, cb] of [...queue.entries()]) cb();
      queue.clear();
      if (lastValue !== null) assert.equal(commits.at(-1), lastValue);
    } else if (lastPushedAfterCancel) {
      assert.equal(queue.size, 0);
    }
  }), propertyOptions);

  // Default clock (omitted `now`) must commit leading push immediately (regression for `now = () => 0`)
  const defaultCommits: number[] = [];
  const defaultBatch = createLeadingFrameBatch<number>({
    scheduler: { request: () => 1, cancel: () => {} },
    commit: v => defaultCommits.push(v),
  });
  defaultBatch.push(42);
  assert.deepEqual(defaultCommits, [42]);
});

test('property_code_highlight_worker_crash_falls_back_cleanly', () => {
  fc.assert(fc.property(
    fc.stringMatching(/^[a-z0-9 =+;()]{4,40}$/),
    fc.constantFrom('ts', 'js', 'py', 'rust'),
    fc.boolean(),
    (code, language, throwOnPost) => {
      let errorCb: (() => void) | null = null;
      const transport: HighlightTransport = {
        post() {
          if (throwOnPost) throw new Error('worker crashed');
        },
        subscribe: () => () => {},
        onError(cb) {
          errorCb = cb;
          return () => { errorCb = null; };
        },
      };
      const scheduled: Array<() => void> = [];
      const client = createCodeHighlightClient({
        transport,
        highlight: (src, lang) => ({ html: `<span>${src}</span>`, language: lang }),
        schedule: run => { scheduled.push(run); },
      });
      const results: Array<{ html: string | null; language: string | null }> = [];
      client.request(code, language, value => results.push(value));
      if (!throwOnPost && errorCb) (errorCb as () => void)();
      for (const run of scheduled) run();
      assert.equal(results.length, 1);
      assert.equal(results[0]?.html, `<span>${code}</span>`);
    },
  ), propertyOptions);
});
