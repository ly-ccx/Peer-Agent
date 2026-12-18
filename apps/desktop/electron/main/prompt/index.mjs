/**
 * Wave-3-only minimal System Context baseline snapshot & visual-review builder
 * (supersedes the retired legacy system-context JS package per ADR 165 Wave 2B;
 * live system prompt assembly runs in Rust `crates/peer-runtime/src/system_context/`).
 */
import { createHash, randomUUID } from 'node:crypto';

const SYSTEM_CORE_PROMPT = 'You are Peer Agent, a local-first AI coding and task assistant.';

function sha256(text) {
  return createHash('sha256').update(String(text)).digest('hex');
}

export function renderSystemCorePrompt() {
  return SYSTEM_CORE_PROMPT;
}

export function renderRuntimeContext(workspacePath) {
  if (!workspacePath) return 'No active workspace selected.';
  return `Active workspace path: ${workspacePath}`;
}

export function assembleSystemContext({
  workspacePath = null,
  conversationId = null,
  mode = 'chat',
  provider = null,
  model = null,
  effort = null,
  configInstructions = [],
  continuityContext = [],
  verifierContext = null,
} = {}) {
  const rawSections = [
    {
      id: 'core.identity',
      layer: 'L0_CORE',
      priority: 0,
      title: 'Core Identity',
      content: SYSTEM_CORE_PROMPT,
      source: { id: 'core.identity', kind: 'core' },
      trust: 'system',
    },
    {
      id: 'runtime.workspace',
      layer: 'L2_RUNTIME',
      priority: 10,
      title: 'Workspace Context',
      content: renderRuntimeContext(workspacePath),
      source: { id: 'runtime.workspace', kind: 'runtime' },
      trust: 'host',
    },
    {
      id: 'runtime.mode',
      layer: 'L2_RUNTIME',
      priority: 20,
      title: 'Execution Mode',
      content: `Mode: ${mode || 'chat'}${provider ? `\nProvider: ${provider}` : ''}${model ? `\nModel: ${model}` : ''}${effort ? `\nEffort: ${effort}` : ''}`,
      source: { id: 'runtime.mode', kind: 'runtime' },
      trust: 'host',
    },
  ];

  if (Array.isArray(configInstructions)) {
    for (const item of configInstructions) {
      const content = typeof item?.content === 'string' ? item.content.trim() : '';
      if (!content) continue;
      const rawId = typeof item.id === 'string' && item.id.trim() ? item.id.trim() : 'settings.instruction';
      const normalizedId = rawId.toLowerCase().replace(/[^a-z0-9._-]+/g, '-');
      const id = rawId.startsWith('project.instructions.config.')
        ? rawId
        : `project.instructions.config.${normalizedId}`;
      rawSections.push({
        id,
        layer: 'L3_INSTRUCTIONS',
        priority: Number.isFinite(item.priority) ? item.priority : 30,
        title: typeof item.title === 'string' && item.title.trim() ? item.title.trim() : rawId,
        content,
        source: { id: 'project.instructions', kind: 'config', path: item.source ?? rawId },
        trust: 'user',
      });
    }
  }

  if (Array.isArray(continuityContext) && continuityContext.length > 0) {
    const body = continuityContext
      .map((entry) => (typeof entry?.summary === 'string' ? entry.summary.trim() : ''))
      .filter(Boolean)
      .join('\n\n');
    if (body) {
      rawSections.push({
        id: 'runtime.continuity',
        layer: 'L3_CONTINUITY',
        priority: 40,
        title: 'Continuity Context',
        content: body,
        source: { id: 'runtime.continuity', kind: 'continuity' },
        trust: 'continuity',
      });
    }
  }

  if (verifierContext && typeof verifierContext === 'object') {
    const planTitle = verifierContext.plan?.title || verifierContext.planId || 'active plan';
    rawSections.push({
      id: 'agent.verifier',
      layer: 'L1_AGENT',
      priority: 15,
      title: 'Visual Verification',
      content: [
        `Perform an independent, evidence-backed visual review for ${planTitle}.`,
        'Ground your findings solely in the provided preview observation and emit a structured `ui_visual_judgment` JSON block with `decision` (`passed` | `failed` | `inconclusive`), `summary`, and concrete `issues`.',
      ].join(' '),
      source: { id: 'agent.verifier', kind: 'verifier' },
      trust: 'system',
    });
  }

  const sections = rawSections.map((section) => ({
    ...section,
    checksum: sha256(`${section.id}\n${section.layer}\n${section.priority}\n${section.title}\n${section.content}\n${section.trust}`),
  }));
  const rendered = sections.map((section) => section.content).join('\n\n');
  const renderedHash = sha256(rendered);
  const snapshot = {
    id: `ctx-snapshot-${randomUUID()}`,
    conversationId: conversationId ?? null,
    workspacePath: workspacePath ?? null,
    provider: provider ?? null,
    model: model ?? null,
    mode: mode ?? 'chat',
    renderedHash,
    sectionRefs: sections.map((section) => ({
      id: section.id,
      layer: section.layer,
      checksum: section.checksum,
    })),
  };

  return {
    version: 1,
    sections,
    rendered,
    snapshot,
  };
}

export function renderSystemContext(context) {
  if (typeof context === 'string') return context;
  if (typeof context?.rendered === 'string') return context.rendered;
  if (Array.isArray(context?.sections)) {
    return context.sections.map((section) => section.content).join('\n\n');
  }
  return SYSTEM_CORE_PROMPT;
}

export function renderStableSystemContext(context) {
  return renderSystemContext(context);
}
