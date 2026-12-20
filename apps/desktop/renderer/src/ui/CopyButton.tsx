import { useEffect, useRef, useState } from 'react';
import { PeerIcon } from './icons';

export function CopyButton({ text, zh, label, copiedLabel, failedLabel, className = '', showLabel = false, useDataTip = false }: {
  text: string; zh?: boolean; label?: string; copiedLabel?: string; failedLabel?: string; className?: string; showLabel?: boolean; useDataTip?: boolean;
}) {
  const [feedback, setFeedback] = useState<'copied' | 'failed'>();
  const request = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => {
    setFeedback(undefined);
    return () => { request.current++; clearTimeout(timer.current); };
  }, [text]);
  async function copy() {
    const id = ++request.current;
    let result: 'copied' | 'failed';
    try { await navigator.clipboard.writeText(text); result = 'copied'; }
    catch { result = 'failed'; }
    if (id !== request.current) return;
    clearTimeout(timer.current);
    setFeedback(result);
    timer.current = setTimeout(() => setFeedback(undefined), 1600);
  }
  const message = feedback === 'copied' ? copiedLabel ?? (zh ? '已复制' : 'Copied') : feedback === 'failed' ? failedLabel ?? (zh ? '复制失败' : 'Copy failed') : '';
  const title = message || label || (zh ? '复制' : 'Copy');
  return <>
    <button type="button" className={[className, feedback].filter(Boolean).join(' ')}
      data-copied={feedback === 'copied'} data-failed={feedback === 'failed'} aria-label={title}
      data-tip={useDataTip ? title : undefined} title={useDataTip ? undefined : title}
      onClick={() => void copy()}><PeerIcon name={feedback === 'copied' ? 'check' : 'copy'} size={14} />
      {(showLabel || feedback) && <span>{title}</span>}
    </button>
    <span className="sr-only" role="status">{message}</span>
  </>;
}
