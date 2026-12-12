import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { parseMarkdownBlocks } from '../components/markdown/markdownParser.ts';
import { STREAMING_LINK_PREFIX, stabilizeStreamingTail } from './streamingTailStabilizer.ts';

describe('stabilizeStreamingTail', () => {
  it('keeps an empty tail empty', () => {
    assert.equal(stabilizeStreamingTail(''), '');
  });

  it('closes odd emphasis once there is real content, in Chinese and English', () => {
    assert.equal(stabilizeStreamingTail('**粗体'), '**粗体**');
    assert.equal(stabilizeStreamingTail('**hello'), '**hello**');
    assert.equal(stabilizeStreamingTail('*斜体'), '*斜体*');
    assert.equal(stabilizeStreamingTail('~~删除线'), '~~删除线~~');
    assert.equal(stabilizeStreamingTail('__强调'), '__强调__');
  });

  it('does not invent a closer for a bare marker', () => {
    assert.equal(stabilizeStreamingTail('**'), '**');
    assert.equal(stabilizeStreamingTail('*'), '*');
    assert.equal(stabilizeStreamingTail('~~'), '~~');
  });

  it('leaves balanced markers and word-internal underscores alone', () => {
    assert.equal(stabilizeStreamingTail('**粗体**'), '**粗体**');
    assert.equal(stabilizeStreamingTail('foo_bar_baz'), 'foo_bar_baz');
    assert.equal(stabilizeStreamingTail('__init__'), '__init__');
    assert.equal(stabilizeStreamingTail('2*3*4'), '2*3*4');
    assert.equal(stabilizeStreamingTail('a * b'), 'a * b');
  });

  it('closes the inner marker before the outer one', () => {
    assert.equal(stabilizeStreamingTail('**粗 *斜'), '**粗 *斜***');
  });

  it('closes an unclosed inline code span without touching fenced code', () => {
    assert.equal(stabilizeStreamingTail('使用 `row_height'), '使用 `row_height`');
    const fence = '```ts\nconst value = foo_bar_baz;\nconst star = *pointer*;\n';
    assert.equal(stabilizeStreamingTail(fence), fence);
    assert.equal(stabilizeStreamingTail('```\n**not bold\n'), '```\n**not bold\n');
  });

  it('does not restyle stars that already sit inside inline code', () => {
    assert.equal(stabilizeStreamingTail('`const *pointer* = 1` 结束'), '`const *pointer* = 1` 结束');
  });

  it('keeps a list marker and renders an unfinished link as a pending label', () => {
    assert.equal(stabilizeStreamingTail('* 列表项'), '* 列表项');
    const stabilized = stabilizeStreamingTail('见 [文档](https://ex');
    assert.equal(stabilized.includes('https://ex'), false);
    assert.equal(stabilized, `见 [文档](${STREAMING_LINK_PREFIX}1)`);
    assert.equal(stabilizeStreamingTail('[文档](https://example.com)'), '[文档](https://example.com)');
    assert.equal(stabilizeStreamingTail('已完成 [文档](https://example.com) 和 [另一篇](https://ex'),
      `已完成 [文档](https://example.com) 和 [另一篇](${STREAMING_LINK_PREFIX}1)`);
  });

  it('does not promote a still-growing table delimiter', () => {
    const growing = '| 名称 | 数值 |\n| - | - |';
    assert.equal(parseMarkdownBlocks(growing).some((block) => block.type === 'table'), true);
    const held = stabilizeStreamingTail(growing);
    assert.equal(parseMarkdownBlocks(held).some((block) => block.type === 'table'), false);
    const settled = `${growing}\n| 甲 | 1 |\n`;
    assert.equal(parseMarkdownBlocks(stabilizeStreamingTail(settled)).some((block) => block.type === 'table'), true);
  });
});
