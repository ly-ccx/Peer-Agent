import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { rejectionLabelKey } from '../../apps/desktop/renderer/src/project-agent/state/userReceiptState.ts';
import { agentFailureDetail, agentFailurePresentation, accountAdmissionMessage } from '../../apps/desktop/renderer/src/project-agent/state/recoveryPresentation.ts';
import { suppressExecutionFailureBanner } from '../../apps/desktop/renderer/src/project-agent/state/deliveryBanner.ts';

const require = createRequire(new URL('../../apps/desktop/package.json', import.meta.url));
const { createI18n } = await import(pathToFileURL(require.resolve('@peer-agent/i18n')));
const { classifyProjectAgentFailure } = require('@peer-agent/protocol');

async function deliveryKey() {
  const file = new URL('../../apps/desktop/renderer/src/project-agent/conversation/BotRecoveryControl.tsx', import.meta.url);
  const code = ts.transpileModule(await readFile(file, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  // This mapping has one non-UI dependency. Component imports are inert while
  // evaluating it, so no React surface or desktop API is mounted by the gate.
  const exports = {};
  runInNewContext(code, {
    exports,
    require: id => id === '../state/recoveryPresentation' ? { accountAdmissionMessage } : Object.freeze({}),
  });
  return exports.deliveryBlockerMessageKey;
}

export async function checkPresentation(codes) {
  const deliveryBlockerMessageKey = await deliveryKey();
  for (const locale of ['zh-CN', 'en-US']) {
    const { t } = createI18n(locale);
    for (const code of codes) {
      const card = { kind: 'agent_unavailable', content: `Assistant temporarily unavailable: ${code}`, meta: { errorCode: code } };
      const classification = classifyProjectAgentFailure(card.content, undefined, card.meta);
      if (code.endsWith('_unauthorized')) assert.equal(classification.kind, 'authentication');
      const title = t(agentFailurePresentation(card).messageKey);
      for (const copy of [title, t(rejectionLabelKey(code)), t(deliveryBlockerMessageKey(code, 'execution'))]) {
        assert.ok(copy.length > 0);
        assert.doesNotMatch(copy, /\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b|\b(?:codex|claude|runtime|acp)_[a-z_]+\b|\{code\}/);
      }
      assert.equal(agentFailureDetail(card, title), null);
      assert.equal(suppressExecutionFailureBanner({ stage: 'execution', errorCode: 'INPUT_EXECUTION_FAILED' }, [{ cards: [card] }]), true);
      assert.equal(suppressExecutionFailureBanner({ stage: 'model', errorCode: code }, [{ cards: [card] }]), true);
    }
  }
}
