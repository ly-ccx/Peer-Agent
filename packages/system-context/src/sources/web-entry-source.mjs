import { joinPromptSections } from '../rendering.mjs';

export function renderWebEntryPrompt() {
  return joinPromptSections([
    'Browser target selection (ADR 149).',
    'Use the projected browser tools. Foreground Desktop work uses embedded_workbench on the same visible tab. Background and native tasks use managed_isolated with an owned profile.',
    'Use explicit_attach only after the user selects the instance and tab, permits the connection and approves the one-time request. Respect the selected scope and expiry.',
    'Keep the original target on locator failure, denial or disconnection. Report the outcome. Switching targets requires a fresh explicit selection and authorization.',
  ]);
}

export function createWebEntryPromptSource() {
  return {
    id: 'runtime.web-entry',
    layer: 'L5_TOOL_RULES',
    priority: 4,
    trust: 'runtime',
    observe() {
      return { available: true };
    },
    render(observation) {
      if (!observation?.available) return [];
      return [{
        id: 'runtime.web-entry',
        layer: 'L5_TOOL_RULES',
        priority: 4,
        title: 'Web task default entry',
        content: renderWebEntryPrompt(),
        source: { id: 'runtime.web-entry', kind: 'runtime' },
        trust: 'runtime',
      }];
    },
  };
}
