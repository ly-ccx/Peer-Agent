import type { I18nRuntime } from '@peer-agent/i18n';
import { useId, useState } from 'react';
import { PeerIcon } from '../../ui/icons';
import { directActionForCapability, directActionTitle } from '../state/botDirectSteps';
import '../styles/bot-direct-tools.css';

function readReview(raw: string) {
  try {
    const review: unknown = JSON.parse(raw);
    if (review && typeof review === 'object' && 'tool' in review && typeof review.tool === 'string') {
      const args = 'arguments' in review && review.arguments && typeof review.arguments === 'object'
        && !Array.isArray(review.arguments) ? Object.entries(review.arguments) : [];
      return { tool: review.tool, args: new Map<string, unknown>(args) };
    }
  } catch {
    // The disclosure retains the complete review supplied by the host.
  }
  return { tool: '', args: new Map<string, unknown>() };
}

function humanReview(capability: string, raw: string, i18n: I18nRuntime) {
  const action = directActionForCapability(capability);
  const { tool, args } = readReview(raw);
  const text = (key: string) => {
    const value = args.get(key);
    return typeof value === 'string' ? value : '';
  };
  const path = text('path');
  const command = text('command');
  const target = path || command.split('\n', 1)[0] || text('url') || text('query') || text('taskId') || tool;
  const lines: string[] = [];
  if (path) lines.push(i18n.t('projectAgent.direct.path', { value: path }));
  if (action === 'write_file') {
    lines.push(i18n.t('projectAgent.direct.writePreview', { value: text('content') }));
  } else if (action === 'edit_file') {
    lines.push(i18n.t('projectAgent.direct.editBefore', { value: text('old_string') }),
      i18n.t('projectAgent.direct.editAfter', { value: text('new_string') }));
  } else if (action === 'run_command') {
    lines.push(i18n.t('projectAgent.direct.command', { value: command }),
      i18n.t('projectAgent.direct.directory', { value: text('cwd') || i18n.t('projectAgent.direct.defaultDirectory') }));
  } else if (action === 'web_fetch' || action === 'web_search') {
    if (target) lines.push(i18n.t('projectAgent.direct.target', { value: target }));
  } else {
    if (tool) lines.push(i18n.t('projectAgent.direct.tool', { value: tool }));
    for (const [key, value] of [...args].filter(([key]) => key !== 'path').slice(0, 4)) {
      lines.push(`${key} = ${typeof value === 'string' ? value : JSON.stringify(value)}`);
    }
  }
  return { action, target: target === capability ? '' : target, preview: lines.join('\n') };
}

export function DirectApprovalReview({ capability, raw, i18n }: {
  readonly capability: string; readonly raw: string; readonly i18n: I18nRuntime;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const { action, target, preview } = humanReview(capability, raw, i18n);
  return <>
    <div className="bot-direct-approval-heading">
      <div className="bot-direct-approval-title">
        <span className="bot-direct-approval-dot" role="img" aria-label={i18n.t('projectAgent.direct.awaitingApproval')} />
        <strong>{directActionTitle(action, i18n)}</strong>
        {target ? <code className="bot-direct-target" title={target}>{target}</code> : null}
      </div>
      {capability ? <code className="bot-direct-capability">{capability}</code> : null}
    </div>
    {preview ? <pre className="bot-direct-preview" tabIndex={0}>{preview}</pre> : null}
    <button className="bot-direct-raw-toggle" type="button" aria-controls={id} aria-expanded={open}
      onClick={() => setOpen(value => !value)}>
      <PeerIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      {i18n.t(open ? 'projectAgent.direct.hideRaw' : 'projectAgent.direct.showRaw')}
    </button>
    <pre id={id} className="bot-card-approval-review" hidden={!open} tabIndex={0}>{open ? raw : null}</pre>
  </>;
}
