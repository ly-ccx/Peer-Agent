import { CopyButton } from '../../ui/CopyButton';

export function DocumentCopyButton({ content, label, copiedLabel, failedLabel, className }: {
  readonly content: string;
  readonly label: string;
  readonly copiedLabel: string;
  readonly failedLabel: string;
  readonly className?: string;
}) {
  return <CopyButton text={content} className={className} label={label} copiedLabel={copiedLabel} failedLabel={failedLabel} showLabel />;
}
