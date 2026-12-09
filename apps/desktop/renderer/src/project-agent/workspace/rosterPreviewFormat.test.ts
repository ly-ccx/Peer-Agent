import assert from 'node:assert/strict';
import test from 'node:test';
import { formatRosterRelativeTime, stripPreviewMarkdown } from './rosterPreviewFormat.ts';

test('stripPreviewMarkdown removes emphasis, code, headings, links, quotes, and leftover markers', () => {
  assert.equal(stripPreviewMarkdown('而且**该清的都清干净了'), '而且该清的都清干净了');
  assert.equal(stripPreviewMarkdown('**bold** and __also__'), 'bold and also');
  assert.equal(stripPreviewMarkdown('keep *italic* words'), 'keep italic words');
  assert.equal(stripPreviewMarkdown('run `pnpm test` now'), 'run pnpm test now');
  assert.equal(stripPreviewMarkdown('### 标题\n下一行'), '标题 下一行');
  assert.equal(stripPreviewMarkdown('打开 [设计稿](https://example.com/a) 查看'), '打开 设计稿 查看');
  assert.equal(stripPreviewMarkdown('> 引用的话'), '引用的话');
  assert.equal(stripPreviewMarkdown('太多   空白\n\n了'), '太多 空白 了');
  assert.equal(stripPreviewMarkdown('use peer_dev now'), 'use peer_dev now');
});

test('formatRosterRelativeTime speaks in relative time instead of a raw timestamp', () => {
  const now = new Date(2026, 11, 9, 8, 56, 0).getTime();
  assert.equal(formatRosterRelativeTime(new Date(2026, 11, 9, 8, 55, 40).toISOString(), now, true), '刚刚');
  assert.equal(formatRosterRelativeTime(new Date(2026, 11, 9, 8, 51, 0).toISOString(), now, true), '5 分钟前');
  assert.equal(formatRosterRelativeTime(new Date(2026, 11, 9, 7, 10, 0).toISOString(), now, true), '今天 07:10');
  assert.equal(formatRosterRelativeTime(new Date(2026, 11, 8, 22, 0, 0).toISOString(), now, true), '昨天');
  assert.equal(formatRosterRelativeTime(new Date(2026, 10, 12, 8, 0, 0).toISOString(), now, true), '11/12');
  assert.equal(formatRosterRelativeTime(new Date(2025, 10, 12, 8, 0, 0).toISOString(), now, true), '2025/11/12');
  assert.equal(formatRosterRelativeTime('not-a-time', now, true), '');
  assert.equal(formatRosterRelativeTime(new Date(2026, 11, 8, 22, 0, 0).toISOString(), now, false), 'Yesterday');
  assert.equal(formatRosterRelativeTime(new Date(2026, 11, 9, 8, 55, 40).toISOString(), now, false), 'Just now');
});
