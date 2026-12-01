import { useEffect, useState } from 'react';

export function DocumentCopyButton({ content, label, copiedLabel, failedLabel, className }: {
  readonly content: string;
  readonly label: string;
  readonly copiedLabel: string;
  readonly failedLabel: string;
  readonly className?: string;
}) {
  const [result, setResult] = useState<'copied' | 'failed'>();
  useEffect(() => {
    if (!result) return;
    const timeout = window.setTimeout(() => setResult(undefined), 1200);
    return () => window.clearTimeout(timeout);
  }, [result, content]);

  return <button type="button" className={className} onClick={async () => {
    try {
      await navigator.clipboard.writeText(content);
      setResult('copied');
    } catch {
      setResult('failed');
    }
  }}><span aria-live="polite">{result === 'copied' ? copiedLabel : result === 'failed' ? failedLabel : label}</span></button>;
}
