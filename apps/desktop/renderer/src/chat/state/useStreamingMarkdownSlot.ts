import { useRef } from 'react';
import { advanceMarkdownOpenSlot, type MarkdownOpenSlot } from './streamingMarkdownSlot.ts';

/**
 * 按段落身份增量推进开放块。段落换了、或文本回退时槽位重新计算。
 * 非流式段落返回 null，让已收口正文走 MarkdownMessage 的稳定 memo 路径。
 */
export function useStreamingMarkdownSlot(id: string, text: string, streaming: boolean): MarkdownOpenSlot | null {
  const slotRef = useRef<{ id: string; slot: MarkdownOpenSlot } | null>(null);
  if (!streaming || !id) {
    slotRef.current = null;
    return null;
  }
  const previous = slotRef.current?.id === id ? slotRef.current.slot : null;
  const slot = advanceMarkdownOpenSlot(previous, text);
  slotRef.current = { id, slot };
  return slot;
}
