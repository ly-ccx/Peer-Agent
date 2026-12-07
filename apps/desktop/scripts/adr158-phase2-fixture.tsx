import { useMemo } from 'react';
import { createRoot } from 'react-dom/client';
import '../renderer/src/styles.css';
import { MarkdownMessage } from '../renderer/src/chat/components/markdown/MarkdownMessage';
import { CanvasWorkspaceContext, closeInlineCanvasRelay, useInlineCanvasRelay } from '../renderer/src/chat/components/markdown/inlineCanvasRelay';
import { InlineCanvasPopout } from '../renderer/src/chat/components/markdown/RichMediaBlocks';
import { advanceMarkdownOpenSlot } from '../renderer/src/chat/state/streamingMarkdownSlot';
import { CANVAS_BYTE_LIMIT } from '../renderer/src/chat/components/markdown/richMediaPolicy';

const rich = [
  '::peer-canvas{title="性能对照" file="notes/perf.html"}',
  '',
  '行内复杂度 $O(N^2)$，价格 $19.9 元仍是正文。',
  '',
  '$$',
  '\\int_0^1 x^2 \\, dx = \\frac{1}{3}',
  '$$',
  '',
  '```mermaid',
  'flowchart LR',
  '  A[会话] --> B[预览]',
  '  B --> C[全宽]',
  '```',
  '',
  '```html',
  '<!doctype html>',
  '<html><body style="margin:0;background:var(--paper);color:var(--ink);font-family:var(--font-sans);padding:16px">闭合 HTML 默认展开预览。</body></html>',
  '```',
  '',
  '```svg',
  '<svg xmlns="http://www.w3.org/2000/svg" width="280" height="88" viewBox="0 0 280 88"><rect width="280" height="88" rx="12" fill="var(--paper-raised)" stroke="var(--border)"/><text x="18" y="50" fill="var(--ink)" font-size="16">闭合 SVG</text></svg>',
  '```',
  '',
].join('\n');

const sourceSample = [
  '```html',
  '<!doctype html>',
  '<html><body style="margin:0;padding:16px;background:var(--paper);color:var(--ink)">可以切回源码。</body></html>',
  '```',
  '',
].join('\n');

const streamingSource = '```html\n<!doctype html>\n<html><body>还在写</body>\n';

const popoutSource = [
  '::peer-canvas{title="性能对照" height="auto" file="notes/perf.html"}',
  '',
].join('\n');

function Edges() {
  const streaming = useMemo(() => advanceMarkdownOpenSlot(undefined, streamingSource), []);
  const oversize = useMemo(() => {
    const body = 'x'.repeat(CANVAS_BYTE_LIMIT + 8);
    return ['```html', '<!doctype html>', `<html><body>${body}</body></html>`, '```', ''].join('\n');
  }, []);
  return (
    <div id="scene-edges" className="adr-scene">
      <div className="adr-thread">
        <MarkdownMessage content={sourceSample} />
        <MarkdownMessage content={streamingSource} openSlot={streaming} />
        <div className="adr-oversize-clip">
          <MarkdownMessage content={oversize} />
        </div>
      </div>
    </div>
  );
}

function PopoutBoard() {
  const relay = useInlineCanvasRelay();
  return (
    <div id="scene-popout" className="adr-board">
      <div className="adr-thread">
        <MarkdownMessage content={popoutSource} />
      </div>
      <aside className="adr-panel" data-peer-work-panel>
        {relay?.html ? (
          <InlineCanvasPopout
            title={relay.title}
            file={relay.file}
            html={relay.html}
            bytes={relay.bytes}
            zh
            onClose={closeInlineCanvasRelay}
          />
        ) : <p className="adr-panel-empty">工作现场</p>}
      </aside>
    </div>
  );
}

function Fixture() {
  return (
    <CanvasWorkspaceContext.Provider value="bot-fixture">
      <div id="scene-rich" className="adr-scene">
        <div className="adr-thread">
          <MarkdownMessage content={rich} />
        </div>
      </div>
      <Edges />
      <PopoutBoard />
    </CanvasWorkspaceContext.Provider>
  );
}

const root = document.getElementById('root');
if (root) createRoot(root).render(<Fixture />);
