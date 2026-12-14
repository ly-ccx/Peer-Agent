import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  findMarkdownAutolink,
  findMarkdownLink,
  parseLocalFileHref,
  safeExternalHref,
} from './inlineMarkdownLinks.ts';
import { documentReferenceLocation } from './documentReference.ts';

describe('findMarkdownLink', () => {
  it('完整识别标签含行内代码、目标为工作区相对路径的链接', () => {
    const source = '完整产品文档已落在：[`design/product/task-worktree-delivery-product-design.md`](design/product/task-worktree-delivery-product-design.md)';
    const token = findMarkdownLink(source);

    assert.deepEqual(token, {
      start: source.indexOf('['),
      end: source.length,
      label: '`design/product/task-worktree-delivery-product-design.md`',
      destination: 'design/product/task-worktree-delivery-product-design.md',
    });
  });

  it('允许 destination 包含配对括号', () => {
    const source = '[文档](docs/feature_(draft).md)';
    assert.deepEqual(findMarkdownLink(source), {
      start: 0,
      end: source.length,
      label: '文档',
      destination: 'docs/feature_(draft).md',
    });
  });

  it('保留中文仓库相对路径和单独的行号', () => {
    const file = './Peer-Knowledge/design/产品 说明.md';
    for (const [suffix, line] of [[':12:4', 12], ['#L8-L11', 8]] as const) {
      const token = findMarkdownLink(`[打开](<${file}${suffix}>)`);
      assert.deepEqual(documentReferenceLocation(token!.destination), { path: file, line });
    }
  });

  it('跳过图片和不完整链接', () => {
    assert.equal(findMarkdownLink('![截图](assets/demo.png)'), null);
    assert.equal(findMarkdownLink('[未完成](docs/demo.md'), null);
  });
});

describe('safeExternalHref', () => {
  it('只允许受支持的外部链接协议', () => {
    assert.equal(safeExternalHref('https://example.com/docs'), 'https://example.com/docs');
    assert.equal(safeExternalHref('http://127.0.0.1:18472/subtask-header-redesign-demo.html'), 'http://127.0.0.1:18472/subtask-header-redesign-demo.html');
    assert.equal(safeExternalHref('http://localhost:3000/path?a=1#top'), 'http://localhost:3000/path?a=1#top');
    assert.equal(safeExternalHref('http://[::1]:8080/health'), 'http://[::1]:8080/health');
    assert.equal(safeExternalHref('mailto:peer@example.com'), 'mailto:peer@example.com');
    assert.equal(safeExternalHref('javascript:alert(1)'), null);
    assert.equal(safeExternalHref('vbscript:msgbox(1)'), null);
    assert.equal(safeExternalHref('data:text/html,<script>alert(1)</script>'), null);
    assert.equal(safeExternalHref('file:///Users/dev/demo.html'), null);
    assert.equal(safeExternalHref('http://'), null);
    assert.equal(safeExternalHref('https://...'), null);
    assert.equal(safeExternalHref('mailto:'), null);
    assert.equal(safeExternalHref('https://example.com/\nfoo'), null);
    assert.equal(safeExternalHref('design/product/doc.md'), null);
  });
});

describe('parseLocalFileHref', () => {
  it('正确解码 POSIX、Windows、localhost 与中文/空格 percent-encoding 路径', () => {
    assert.equal(parseLocalFileHref('file:///Users/dev/demo.html'), '/Users/dev/demo.html');
    assert.equal(parseLocalFileHref('FILE:///Users/dev/demo.html'), '/Users/dev/demo.html');
    assert.equal(
      parseLocalFileHref('file:///Users/alice/a%20b/%E4%B8%AD%E6%96%87.html'),
      '/Users/alice/a b/中文.html',
    );
    assert.equal(parseLocalFileHref('file:///C:/repo/demo.html'), 'C:/repo/demo.html');
    assert.equal(parseLocalFileHref('file:///C%3A/repo/demo.html'), 'C:/repo/demo.html');
    assert.equal(parseLocalFileHref('file://localhost/Users/dev/demo.html'), '/Users/dev/demo.html');
    assert.equal(parseLocalFileHref('file://LOCALHOST/C:/repo/a.ts#L5'), 'C:/repo/a.ts#L5');
  });

  it('保留 #L 行号锚点并安全剥离普通 fragment 与 query', () => {
    assert.equal(parseLocalFileHref('file:///Users/dev/a%20b.md#L10-L20'), '/Users/dev/a b.md#L10-L20');
    assert.equal(parseLocalFileHref('file:///C:/repo/a.ts#L5'), 'C:/repo/a.ts#L5');
    assert.equal(parseLocalFileHref('file:///Users/dev/demo.html?v=1&raw=true#L12'), '/Users/dev/demo.html#L12');
    assert.equal(parseLocalFileHref('file:///Users/dev/demo.html?v=1#section-2'), '/Users/dev/demo.html');
    assert.equal(parseLocalFileHref('file:///Users/dev/demo.html#top'), '/Users/dev/demo.html');
    assert.equal(parseLocalFileHref('file:///Users/dev/a%23b.html'), '/Users/dev/a#b.html');
  });

  it('严格拒绝远程主机、UNC 路径、控制字符、NUL 与非法百分号编码', () => {
    for (const invalid of [
      'file://evil.example/share/a.txt',
      'file://127.0.0.1/etc/passwd',
      'file:////evil.example/share/a.txt',
      'file:///%2Fevil.example/share/a.txt',
      'file:///%5Cevil.example/share/a.txt',
      'file://evil.example\\share\\a.txt',
      'file:///bad%ZZ',
      'file:///bad%2',
      'file:///tmp/a%00.txt',
      'file:///tmp/a\u0000.txt',
      'file:///tmp/a%0a.txt',
      'file:///tmp/a\n.txt',
      'file:///',
      'file:///C:/',
      'file://localhost',
      'javascript:alert(1)',
      'https://example.com/a.html',
      '/Users/dev/demo.html',
    ]) {
      assert.equal(parseLocalFileHref(invalid), null, invalid);
    }
  });
});

describe('findMarkdownAutolink', () => {
  it('识别尖括号外部链接与本地 file:// 链接，并跳过危险或非法目标', () => {
    assert.deepEqual(findMarkdownAutolink('访问 <https://example.com/docs> 即可'), {
      start: 3,
      end: 3 + '<https://example.com/docs>'.length,
      kind: 'external',
      href: 'https://example.com/docs',
      text: 'https://example.com/docs',
    });
    assert.deepEqual(findMarkdownAutolink('<mailto:peer@example.com>'), {
      start: 0,
      end: '<mailto:peer@example.com>'.length,
      kind: 'external',
      href: 'mailto:peer@example.com',
      text: 'mailto:peer@example.com',
    });
    assert.deepEqual(findMarkdownAutolink('文件：<file:///Users/dev/a%20b.md#L10-L20>'), {
      start: 3,
      end: 3 + '<file:///Users/dev/a%20b.md#L10-L20>'.length,
      kind: 'file',
      destination: 'file:///Users/dev/a%20b.md#L10-L20',
      path: '/Users/dev/a b.md#L10-L20',
      text: 'file:///Users/dev/a%20b.md#L10-L20',
    });

    const mixed = '<file://evil.example/a.txt> <file:///bad%ZZ> <javascript:alert(1)> \\<https://skip.example> <https://ok.example>';
    assert.deepEqual(findMarkdownAutolink(mixed), {
      start: mixed.lastIndexOf('<https://ok.example>'),
      end: mixed.length,
      kind: 'external',
      href: 'https://ok.example',
      text: 'https://ok.example',
    });
  });

  it('识别正文裸 http(s):// URL 并正确处理前导边界、句末标点与配对括号', () => {
    const localUrl = 'http://127.0.0.1:18472/subtask-header-redesign-demo.html';
    assert.deepEqual(findMarkdownAutolink(localUrl), {
      start: 0,
      end: localUrl.length,
      kind: 'external',
      href: localUrl,
      text: localUrl,
    });

    const zhSentence = `预览地址：${localUrl}。请查看`;
    assert.deepEqual(findMarkdownAutolink(zhSentence), {
      start: zhSentence.indexOf(localUrl),
      end: zhSentence.indexOf(localUrl) + localUrl.length,
      kind: 'external',
      href: localUrl,
      text: localUrl,
    });

    const zhParens = `见（${localUrl}）即可`;
    assert.deepEqual(findMarkdownAutolink(zhParens), {
      start: zhParens.indexOf(localUrl),
      end: zhParens.indexOf(localUrl) + localUrl.length,
      kind: 'external',
      href: localUrl,
      text: localUrl,
    });

    const wiki = '参见 https://en.wikipedia.org/wiki/Foo_(bar).';
    assert.deepEqual(findMarkdownAutolink(wiki), {
      start: 3,
      end: 3 + 'https://en.wikipedia.org/wiki/Foo_(bar)'.length,
      kind: 'external',
      href: 'https://en.wikipedia.org/wiki/Foo_(bar)',
      text: 'https://en.wikipedia.org/wiki/Foo_(bar)',
    });

    const wrapped = '见 (https://example.com) 和 (https://en.wikipedia.org/wiki/Foo_(bar))';
    const first = findMarkdownAutolink(wrapped);
    assert.deepEqual(first, {
      start: 3,
      end: 3 + 'https://example.com'.length,
      kind: 'external',
      href: 'https://example.com',
      text: 'https://example.com',
    });
    const second = findMarkdownAutolink(wrapped, first!.end);
    assert.deepEqual(second, {
      start: wrapped.indexOf('https://en.wikipedia.org'),
      end: wrapped.indexOf('https://en.wikipedia.org') + 'https://en.wikipedia.org/wiki/Foo_(bar)'.length,
      kind: 'external',
      href: 'https://en.wikipedia.org/wiki/Foo_(bar)',
      text: 'https://en.wikipedia.org/wiki/Foo_(bar)',
    });

    const boundary = 'foohttps://bad.example javascript:https://bad.example 前缀 http:// 或 https://good.example:8080/a?x=1#y!';
    assert.deepEqual(findMarkdownAutolink(boundary), {
      start: boundary.indexOf('https://good.example'),
      end: boundary.length - 1,
      kind: 'external',
      href: 'https://good.example:8080/a?x=1#y',
      text: 'https://good.example:8080/a?x=1#y',
    });

    assert.equal(findMarkdownAutolink('javascript:alert(1) vbscript:msgbox(1) data:text/html,hi'), null);
  });
});
