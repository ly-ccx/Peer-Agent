import path from 'node:path';
import { lstatSync, realpathSync, readFileSync, statSync } from 'node:fs';
import { createDocumentPathPolicy, insideDocumentRoot as inside } from './document-preview-path.mjs';
import { checkedHistoricalDocumentPath, historicalAliasTarget, isGitDocumentRevision } from './historical-document-path.mjs';

const KNOWLEDGE_NAMES = ['Peer-Knowledge', 'peer-knowledge'];
const isKnowledgeName = name => name?.toLowerCase() === 'peer-knowledge';
const failure = (status, extra) => ({ ok: false, status, content: '', error: status, ...extra });
const permission = error => ['EACCES', 'EPERM'].includes(error?.code);
const identity = remote => /^(?:https:\/\/github\.com\/|git@github\.com:|ssh:\/\/git@github\.com\/)ly-ccx\/peer-knowledge(?:\.git)?\/?$/i.test(String(remote).trim());
const mostSpecificRoot = (roots, target, ceiling) => roots.reduce((best, root) =>
  (!best || root.length > best.length) && (!ceiling || inside(ceiling, root)) && inside(root, target) ? root : best, ceiling);

/** Bounded resource resolution for the existing file:read service; never a model tool. */
export function createBotDocumentResolver({ getWorkspace, getKnownRoots = () => [], readGitOrigin,
  getTaskSession, getTaskPlan, isProtected = createDocumentPathPolicy(),
  environment = process.env, realpath = realpathSync, stat = statSync, lstat = lstatSync, readFile = readFileSync } = {}) {
  function knowledgeConfiguration(root) {
    const configured = environment.PEER_KNOWLEDGE_ROOT;
    if (configured) return { ok: true, root: configured };
    const configPath = path.join(root, '.peer-workspace.local.json');
    try {
      lstat(configPath);
    } catch (error) {
      return error?.code === 'ENOENT' ? null : failure(permission(error) ? 'permission_denied' : 'invalid_path');
    }
    try {
      const physicalConfig = realpath(configPath);
      if (!inside(root, physicalConfig) || isProtected(physicalConfig)) return failure('permission_denied');
      const value = JSON.parse(readFile(physicalConfig, 'utf8'));
      if (!value || typeof value !== 'object' || Array.isArray(value)) return failure('invalid_path');
      const hint = value.peerKnowledgeRoot;
      if (hint === undefined || hint === '') return null;
      if (typeof hint !== 'string' || !hint.trim() || /[\u0000-\u001f]/.test(hint)) return failure('invalid_path');
      return { ok: true, root: path.resolve(root, hint) };
    } catch (error) {
      return failure(permission(error) ? 'permission_denied' : 'invalid_path');
    }
  }

  async function knowledgeRoot(root, registered, { optional = false, external = false, configuration = knowledgeConfiguration(root) } = {}) {
    if (configuration && !configuration.ok) return configuration;
    const groups = configuration ? [{ candidates: [configuration.root] }] : [
      ...(external ? [] : [{ candidates: KNOWLEDGE_NAMES.map(name => path.join(root, name)), withinWorkspace: true }]),
      { candidates: KNOWLEDGE_NAMES.map(name => path.join(path.dirname(root), name)) },
      { candidates: registered.filter(candidate => isKnowledgeName(path.basename(candidate))) },
    ];
    for (const { candidates, withinWorkspace } of groups) {
      const matched = new Set();
      for (const candidate of candidates) {
        try {
          const canonical = realpath(candidate);
          if (withinWorkspace && (canonical === root || !inside(root, canonical))) continue;
          if (stat(canonical).isDirectory() && identity(await readGitOrigin(canonical))) matched.add(canonical);
        } catch (error) { if (permission(error)) return failure('permission_denied'); }
      }
      if (matched.size > 1) return failure('ambiguous_path');
      if (matched.size === 1) return { ok: true, root: [...matched][0] };
    }
    return optional && !configuration ? null : failure('workspace_unavailable');
  }

  function checkedFile(target, scope, kind = 'file', taskRoot) {
    if (!scope || !inside(scope, target)) return failure('scope_denied');
    try {
      const canonical = realpath(target);
      if (isProtected(canonical, taskRoot)) return failure('sensitive_path');
      if (!inside(scope, canonical)) return failure('scope_denied', { error: 'symlink_escape' });
      const info = stat(canonical);
      if (kind === 'directory' ? !info.isDirectory() : !info.isFile()) return failure('not_file');
      return { ok: true, target: canonical, root: scope };
    } catch (error) {
      return failure(permission(error) ? 'permission_denied' : ['ENOENT', 'ENOTDIR'].includes(error?.code) ? 'not_found' : 'invalid_path');
    }
  }

  function checkedTarget(target, scope, reference, taskRoot) {
    if (isProtected(target, taskRoot) || isProtected(path.normalize(target), taskRoot)) return failure('sensitive_path');
    if (reference.revision === undefined) return checkedFile(target, scope, reference.kind, taskRoot);
    const checked = checkedHistoricalDocumentPath(target, scope, { stat, realpath: candidate => {
      const physical = realpath(candidate);
      if (isProtected(physical, taskRoot)) throw Object.assign(new Error('sensitive_path'), { code: 'EACCES' });
      return physical;
    } });
    return checked;
  }

  function scopedTarget(target, scope, reference, known) {
    if (!scope || !inside(scope, target)) return failure('scope_denied');
    const lexicalScope = mostSpecificRoot(known, target, scope);
    const checked = checkedTarget(target, lexicalScope, reference);
    if (!checked.ok) return checked.status === 'not_found' ? { ...checked, attemptedRoot: lexicalScope } : checked;
    // Keep identity stable while retaining the lexical scope as a ceiling.
    return { ...checked, root: mostSpecificRoot(known, checked.target, lexicalScope) };
  }

  function relativeTarget(base, raw, scope) {
    const target = path.resolve(base, raw);
    if (!inside(scope, target)) return null;
    const parts = raw.split('/');
    if (parts.includes('..')) {
      // A path may not leave its selected root and re-enter it via later segments.
      for (const part of parts) {
        base = path.join(base, part);
        if (!inside(scope, base)) return null;
      }
    }
    return target;
  }

  function relativeOrigin(origin, scope, historical, taskRoot) {
    const checked = checkedTarget(origin, scope, historical ? { revision: true } : {}, taskRoot);
    return checked.ok ? checked.target : null;
  }

  async function resolveTask(reference) {
    const task = reference.task;
    const validId = value => typeof value === 'string' && value.trim() && value.length <= 256 && !/[\u0000-\u001f/\\:]/.test(value);
    if (!task || !validId(task.sessionId) || !validId(task.planId)) return failure('invalid_path');
    const session = await getTaskSession?.(task.sessionId);
    const plan = await getTaskPlan?.(task.planId);
    if (!session || !plan || session.workspaceId !== reference.workspaceId || session.sessionId !== task.sessionId
      || session.report?.planId !== task.planId || plan.planId !== task.planId
      || plan.delegationOrigin?.workspaceId !== reference.workspaceId || plan.delegationOrigin?.sessionId !== task.sessionId) return failure('scope_denied');
    const binding = plan.deliveryBinding;
    const baseline = binding?.baseCommit || plan.baseCommit;
    const recorded = binding?.executionIsolation === 'worktree' ? binding.worktreePath : binding?.targetWorkspacePath;
    if (!recorded || !path.isAbsolute(recorded) || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(baseline ?? '')) return failure('workspace_unavailable');
    // Only this task's recorded root is admitted. No global roots or companion fallback.
    const scope = realpath(recorded);
    if (!stat(scope).isDirectory()) return failure('workspace_unavailable');
    let base = scope;
    if (reference.relativeTo) {
      const origin = relativeOrigin(reference.relativeTo, scope, reference.revision !== undefined, scope);
      if (!origin) return failure('scope_denied');
      base = path.dirname(origin);
    }
    const raw = reference.path.replace(/\\/g, '/');
    if (!path.isAbsolute(raw)) {
      const target = relativeTarget(base, raw, scope);
      return target ? checkedTarget(target, scope, reference, scope) : failure('scope_denied');
    }
    if (raw.split('/').includes('..')) return failure('scope_denied');
    if (isProtected(raw, scope) && !inside(recorded, raw)) return failure('sensitive_path');
    let target = raw;
    if (!inside(scope, target)) {
      try { target = reference.revision !== undefined ? historicalAliasTarget(target, realpath) : realpath(target); } catch { return failure('scope_denied'); }
    }
    return checkedTarget(target, scope, reference, scope);
  }

  async function otherRelativeLocations(raw, root, known, registered) {
    const companion = await knowledgeRoot(root, registered, { optional: true });
    if (companion && !companion.ok) return companion;
    const roots = [...new Set([...known, ...(companion ? [companion.root] : [])])];
    const candidates = [], seen = new Set();
    let denied = false;
    for (const scope of roots) {
      if (scope === root) continue;
      const target = relativeTarget(scope, raw, scope);
      if (!target) continue;
      const match = scopedTarget(target, scope, { kind: 'file' }, known);
      if (match.status === 'permission_denied') denied = true;
      if (!match.ok || seen.has(match.target)) continue;
      seen.add(match.target); candidates.push({ path: match.target, root: match.root });
      if (candidates.length === 16) break;
    }
    return candidates.length ? { ...failure('relative_base_required'), candidates }
      : failure(denied ? 'permission_denied' : 'not_found', denied ? undefined : { attemptedRoot: root });
  }

  return async function resolve(reference) {
    if (!reference || typeof reference.workspaceId !== 'string' || typeof reference.path !== 'string'
      || !reference.path.trim() || reference.path.length > 8192 || /[\u0000-\u001f]/.test(reference.path)
      || (reference.kind !== undefined && !['file', 'directory'].includes(reference.kind))
      || (reference.metadataOnly !== undefined && typeof reference.metadataOnly !== 'boolean')
      || (reference.revision !== undefined && (!isGitDocumentRevision(reference.revision) || reference.kind === 'directory'))
      || (reference.relativeTo !== undefined && (typeof reference.relativeTo !== 'string'
        || reference.relativeTo.length > 8192 || !path.isAbsolute(reference.relativeTo) || /[\u0000-\u001f]/.test(reference.relativeTo)))
      || /^[a-z][\w+.-]*:\/\//i.test(reference.path)) return failure('invalid_path');
    const workspace = getWorkspace(reference.workspaceId);
    if (!workspace?.ok || !workspace.path) return failure('workspace_unavailable');
    try {
      if (reference.task !== undefined) return await resolveTask(reference);
      const root = realpath(workspace.path);
      const registered = getKnownRoots();
      const known = [...new Set([root, ...registered.flatMap(value => {
        try { return [realpath(value)]; } catch { return []; }
      })])];
      const raw = reference.path.replace(/\\/g, '/');
      const absolute = path.isAbsolute(raw);
      if (absolute && (isProtected(raw) || isProtected(path.normalize(raw)))) return failure('sensitive_path');
      const parts = raw.split('/').filter(part => part && part !== '.');
      const qualifiedKnowledge = !absolute && isKnowledgeName(parts[0]);
      const configuration = qualifiedKnowledge ? knowledgeConfiguration(root) : undefined;
      let companion;
      if (configuration) {
        companion = await knowledgeRoot(root, registered, { configuration });
        if (!companion.ok) return companion;
      }
      const absoluteOrigin = reference.relativeTo?.replace(/\\/g, '/');
      if ((absolute && !mostSpecificRoot(known, raw)) || (absoluteOrigin && !mostSpecificRoot(known, absoluteOrigin))) {
        companion ??= await knowledgeRoot(root, registered, { configuration, external: true });
        if (companion.ok) known.push(companion.root);
      }
      if (absolute) {
        if (parts.includes('..')) return failure('scope_denied');
        let scope = mostSpecificRoot(known, raw);
        let target = raw;
        // Match a registered OS alias without letting a symlink inside it switch roots.
        if (!scope) {
          const lexicalRoot = mostSpecificRoot([workspace.path, ...registered], raw);
          if (lexicalRoot) {
            const physicalRoot = realpath(lexicalRoot);
            if (known.includes(physicalRoot)) {
              scope = physicalRoot;
              target = path.join(physicalRoot, path.relative(lexicalRoot, raw));
            }
          }
        }
        if (!scope) {
          // Native tools may retain a physical root's OS alias (e.g. /var vs /private/var).
          // Resolve this exact target only; aliases never add an allowed root.
          try { target = reference.revision !== undefined ? historicalAliasTarget(raw, realpath) : realpath(raw); } catch { return failure('scope_denied'); }
          if (isProtected(target)) return failure('sensitive_path');
          scope = mostSpecificRoot(known, target);
        }
        return scopedTarget(target, scope, reference, known);
      }
      if (absoluteOrigin) {
        const scope = mostSpecificRoot(known, absoluteOrigin);
        if (!scope) return failure('scope_denied');
        const origin = relativeOrigin(absoluteOrigin, scope, reference.revision !== undefined);
        const target = origin && relativeTarget(path.dirname(origin), raw, scope);
        return target ? scopedTarget(target, scope, reference, known) : failure('scope_denied');
      }

      const named = known.filter(base => path.basename(base).toLowerCase() === parts[0]?.toLowerCase());
      const localTarget = relativeTarget(root, raw, root);
      if (!localTarget) return failure('scope_denied');
      if (qualifiedKnowledge || named.length) {
        const prefix = path.join(root, parts[0]);
        const suffix = parts.slice(1).join('/');
        if (!relativeTarget(prefix, suffix, prefix)) return failure('scope_denied');
        // An existing local prefix fixes the source, including missing historical entries.
        // lstat also reserves a dangling symlink so it cannot redirect a read to a namesake.
        let localPrefix = true;
        try { lstat(prefix); } catch (error) {
          if (error?.code !== 'ENOENT') return failure(permission(error) ? 'permission_denied' : 'invalid_path');
          localPrefix = false;
        }
        if (localPrefix) {
          const local = scopedTarget(localTarget, mostSpecificRoot(known, prefix, root), reference, known);
          // A configured companion can answer a missing qualifier. A literal match or an
          // explicitly local path keeps its source, as does a virtual historical locator.
          if (local.status !== 'not_found' || !configuration || /^\.\//.test(raw)) return local;
        }
        if (qualifiedKnowledge) {
          companion ??= await knowledgeRoot(root, registered, { configuration });
          if (!companion.ok) return companion;
          return scopedTarget(path.resolve(companion.root, suffix), companion.root, reference, known);
        }
        if (named.length > 1) return failure('ambiguous_path');
        return scopedTarget(path.resolve(named[0], suffix), named[0], reference, known);
      }
      const checked = scopedTarget(localTarget, root, reference, known);
      if (checked.status === 'not_found' && !/^\.{1,2}(?:\/|$)/.test(raw) && reference.kind !== 'directory' && reference.revision === undefined) {
        return await otherRelativeLocations(raw, root, known, registered);
      }
      return checked;
    } catch (error) {
      return failure(permission(error) ? 'permission_denied' : ['ENOENT', 'ENOTDIR'].includes(error?.code) ? 'not_found' : 'invalid_path');
    }
  };
}
