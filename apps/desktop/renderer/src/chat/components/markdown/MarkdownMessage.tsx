import { PeerIcon } from '../../../ui/icons';
import { CopyButton } from '../../../ui/CopyButton';
import { memo, useCallback, useEffect, useMemo, useState } from 'react';
import { planClosedCodeHighlight, type HighlightedCode } from './highlightBudget.ts';
import { requestClosedCodeHighlight } from './codeHighlightWorkerClient.ts';
import { renderInlineLines } from './InlineMarkdown';
import { parseMarkdownBlocks, markdownBlockSources, type MarkdownBlock } from './markdownParser';
import { stripHistoricalLocalRecordForDisplay } from '../../state/historicalLocalRecord';
import { stabilizeStreamingTail } from '../../state/streamingTailStabilizer.ts';
import { openFenceBody, type MarkdownOpenSlot } from '../../state/streamingMarkdownSlot.ts';
import { CanvasFileBlock, MathBlockView, RichCodeFence, StreamingFenceNotice } from './RichMediaBlocks.tsx';
import { presentCodeFence } from './richMediaPolicy.ts';

const HISTORICAL_PREVIEW_MARKER = '[历史长文本已从活跃上下文压缩为预览；原文没有可恢复的本地 artifact ref]';

function HistoricalPreviewBlock({ content }: { readonly content: string }) {
  const lines = content.split('\n');
  const originalChars = lines.find((line) => line.startsWith('originalChars:'))?.replace('originalChars:', '').trim();
  const preview = lines.filter((line) => line && line !== HISTORICAL_PREVIEW_MARKER && !line.startsWith('originalChars:')).join('\n').trim();
  const hasPreview = preview.length > 0;

  const [expanded, setExpanded] = useState(false);
  const toggle = useCallback(() => {
    if (hasPreview) setExpanded((v) => !v);
  }, [hasPreview]);

  const cardClasses = ['historical-preview-card', expanded ? 'expanded' : 'collapsed'].join(' ');

  return (
    <div className={cardClasses}>
      <button
        type="button"
        className="historical-preview-header"
        onClick={toggle}
        disabled={!hasPreview}
        aria-expanded={hasPreview ? expanded : undefined}
      >
        {hasPreview ? (
          <PeerIcon name="chevronRight" size={12} className="historical-preview-chevron" />
        ) : null}
        <span className="historical-preview-label">历史长文本已压缩为预览</span>
        {originalChars ? <span className="historical-preview-meta">{Number(originalChars).toLocaleString()} chars</span> : null}
      </button>
      {hasPreview && expanded ? (
        <div className="historical-preview-body">
          <pre>{preview}</pre>
        </div>
      ) : null}
    </div>
  );
}

function CopyableCodeBlock({ content, language, blockKey, highlightFence = true }: {
  readonly content: string;
  readonly language?: string;
  readonly blockKey: string;
  readonly highlightFence?: boolean;
}) {
  const zh = typeof document !== 'undefined' && document.documentElement.lang.startsWith('zh');
  return (
    <div className="code-block-wrapper" key={blockKey}>
      <CopyButton text={content} zh={zh} className="code-copy-btn" />
      <pre>
        <CodeBlockContent content={content} language={language} highlightFence={highlightFence} />
      </pre>
    </div>
  );
}

/**
 * 闭合代码块：缓存命中同步出高亮，未命中先上纯文本，再由 Worker 回填。
 * 未闭合围栏不派发。纯文本与高亮共用同一套 pre/code 度量，避免高度跳动。
 */
function CodeBlockContent({ content, language, highlightFence = true }: {
  readonly content: string;
  readonly language?: string;
  readonly highlightFence?: boolean;
}) {
  const plan = useMemo(
    () => planClosedCodeHighlight(content, language, highlightFence),
    [content, language, highlightFence],
  );
  const [paint, setPaint] = useState<{ key: string; value: HighlightedCode } | null>(null);
  useEffect(() => {
    if (plan.action !== 'dispatch') return undefined;
    const key = plan.key;
    return requestClosedCodeHighlight(content, language, (value) => {
      setPaint(current => current?.key === key && current.value === value ? current : { key, value });
    });
  }, [plan, content, language]);
  const highlighted = plan.action === 'ready'
    ? plan.value
    : plan.action === 'dispatch' && paint?.key === plan.key
      ? paint.value
      : null;

  // dangerouslySetInnerHTML 的输入来自 highlight.js，已对源码做 HTML 转义，
  // 只包含 <span class="hljs-*"> 结构；未高亮时走纯文本分支，绝不注入原始内容。
  if (highlighted?.html) {
    return (
      <code
        key="highlighted"
        className={`hljs${highlighted.language ? ` language-${highlighted.language}` : ''}`}
        data-language={highlighted.language ?? language}
        dangerouslySetInnerHTML={{ __html: highlighted.html }}
      />
    );
  }

  return <code key="plain" data-language={language}>{content}</code>;
}

const MarkdownBlockView = memo(function MarkdownBlockView({
  block,
  index,
  offsets,
  highlightFence,
}: {
  readonly block: MarkdownBlock;
  readonly index: number;
  readonly offsets?: readonly number[];
  readonly highlightFence: boolean;
}) {
  if (block.type === 'heading') {
    const Heading = `h${Math.min(block.depth + 2, 6)}` as 'h3' | 'h4' | 'h5' | 'h6';
    return <Heading>{renderInlineLines(block.content, `heading-${index}`, offsets)}</Heading>;
  }
  if (block.type === 'list') {
    const Tag = block.ordered ? 'ol' : 'ul';
    return (
      <Tag start={block.ordered ? block.start : undefined}>
        {block.items.map((item, itemIndex) => (
          <li key={`list-${index}-${itemIndex}`}>
            {renderInlineLines(item, `list-${index}-${itemIndex}`)}
          </li>
        ))}
      </Tag>
    );
  }
  if (block.type === 'code') {
    if (presentCodeFence(block).kind !== 'code') {
      return <RichCodeFence language={block.language} info={block.info} content={block.content} closed={block.closed} />;
    }
    return (
      <CopyableCodeBlock
        blockKey={`code-${index}`}
        content={block.content}
        language={block.language}
        highlightFence={highlightFence && block.closed}
      />
    );
  }
  if (block.type === 'canvas_file') return <CanvasFileBlock file={block.file} title={block.title} />;
  if (block.type === 'math_block') return <MathBlockView tex={block.content} />;
  if (block.type === 'quote') {
    return <blockquote>{renderInlineLines(block.content, `quote-${index}`)}</blockquote>;
  }
  if (block.type === 'table') {
    return (
      <div className="markdown-table-scroll">
        <table>
          <thead>
            <tr>
              {block.headers.map((header, headerIndex) => (
                <th key={`table-${index}-head-${headerIndex}`}>
                  {renderInlineLines(header, `table-${index}-head-${headerIndex}`)}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {block.rows.map((row, rowIndex) => (
              <tr key={`table-${index}-row-${rowIndex}`}>
                {row.map((cell, cellIndex) => (
                  <td key={`table-${index}-cell-${rowIndex}-${cellIndex}`}>
                    {renderInlineLines(cell, `table-${index}-cell-${rowIndex}-${cellIndex}`)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    );
  }
  if (block.type === 'rule') return <hr />;
  if (block.content.startsWith(HISTORICAL_PREVIEW_MARKER)) {
    return <HistoricalPreviewBlock content={block.content} />;
  }
  return <p>{renderInlineLines(block.content, `paragraph-${index}`, offsets)}</p>;
});

/** 已闭合块的引用不变时整列跳过。流式期间只有开放尾部会换引用。 */
const ClosedMarkdownBlocks = memo(function ClosedMarkdownBlocks({
  blocks,
}: {
  readonly blocks: readonly MarkdownBlock[];
}) {
  return blocks.map((block, index) => (
    <MarkdownBlockView key={`closed-${index}`} block={block} index={index} highlightFence />
  ));
});

function OpenMarkdownTail({ slot }: { readonly slot: MarkdownOpenSlot }) {
  const blocks = useMemo(
    () => (slot.openKind === 'prose' && slot.openText
      ? parseMarkdownBlocks(stabilizeStreamingTail(slot.openText), { holdTrailingRich: !slot.openText.endsWith('\n') })
      : []),
    [slot.openKind, slot.openText],
  );
  if (slot.openKind === 'fence') {
    const fence = openFenceBody(slot.openText);
    if (!fence) return null;
    const language = fence.language?.toLowerCase();
    if (language === 'html' || language === 'svg' || language === 'mermaid') {
      return <StreamingFenceNotice code={fence.code} />;
    }
    return (
      <div className="code-block-wrapper">
        <pre>
          <code data-language={fence.language}>{fence.code}</code>
        </pre>
      </div>
    );
  }
  if (blocks.length === 0) return null;
  return blocks.map((block, index) => (
    <MarkdownBlockView
      key={`open-${index}`}
      block={block}
      index={index}
      highlightFence={false}
    />
  ));
}

function slotMatchesContent(slot: MarkdownOpenSlot, content: string): boolean {
  return slot.sourceLength === content.length && content.slice(slot.closedSourceLength) === slot.openText;
}

function MarkdownMessageImpl({ content, selectionSource, openSlot }: {
  readonly content: string;
  readonly selectionSource?: { readonly text: string; readonly start: number } | null;
  /** 流式开放块。缺省或与正文不一致时回退整段解析。 */
  readonly openSlot?: MarkdownOpenSlot | null;
}) {
  const source = selectionSource === undefined ? { text: content, start: 0 } : selectionSource;
  const sourceMatches = source !== null && Number.isInteger(source.start) && source.start >= 0
    && source.text.slice(source.start, source.start + content.length) === content;
  const sanitized = stripHistoricalLocalRecordForDisplay(content);
  const streamingSlot = openSlot && sanitized === content && slotMatchesContent(openSlot, content)
    ? openSlot
    : null;
  const blocks = streamingSlot ? null : parseMarkdownBlocks(sanitized);
  if (!streamingSlot && (!blocks || blocks.length === 0)) return null;

  return (
    <div className="markdown-content" data-selection-source={sanitized === content && sourceMatches ? source.text : undefined}>
      {streamingSlot ? (
        <>
          <ClosedMarkdownBlocks blocks={streamingSlot.closed} />
          <OpenMarkdownTail slot={streamingSlot} />
        </>
      ) : blocks?.map((block, index) => {
        const offsets = sanitized === content && sourceMatches
          ? markdownBlockSources.get(block)?.offsets.map((offset) => source.start + offset) : undefined;
        return (
          <MarkdownBlockView
            key={`block-${index}`}
            block={block}
            index={index}
            offsets={offsets}
            highlightFence
          />
        );
      })}
    </div>
  );
}

// memo：避免父组件无关状态变化（如 token usage）连带重渲全部历史消息。
export const MarkdownMessage = memo(MarkdownMessageImpl);
