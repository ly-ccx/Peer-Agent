import { randomUUID } from 'node:crypto';

const attentionStatuses = new Set(['waiting_permission', 'waiting_user', 'failed', 'blocked', 'timed_out']);

/** Compatibility reads and commands for the former Automation surface. */
export function createAutomationRuntimeOwner({ request, legacyStore } = {}) {
  if (typeof request !== 'function' || !legacyStore) {
    throw new TypeError('Routine RPC and the legacy read store are required');
  }
  let projection = null;
  let refreshPending = null;
  let directoryTicket = 0;

  async function call(method, params) {
    const result = await request(method, params);
    if (result?.ok === false) throw Object.assign(new Error(result.code), { code: result.code, recovery: result.recovery });
    return result;
  }

  async function directory() {
    const ticket = ++directoryTicket;
    let globallyPaused = false;
    const rows = [];
    let cursor;
    do {
      const page = await call('routine.list', { cursor });
      if (!cursor) globallyPaused = Boolean(page.globallyPaused);
      rows.push(...(page.items ?? []).filter((row) => row.sourceKind !== 'project_watch'));
      cursor = page.nextCursor;
    } while (cursor);
    const snapshot = { rows, globallyPaused };
    if (ticket === directoryTicket) projection = snapshot;
    return projection ?? snapshot;
  }

  function refresh() {
    if (!refreshPending) refreshPending = directory().finally(() => { refreshPending = null; });
    return refreshPending;
  }

  const overview = Object.freeze({
    listDefinitions: () => projection ? projection.rows.map(definition) : legacyStore.listDefinitions(),
    listRuns: ({ limit } = {}) => {
      if (!projection) return legacyStore.listRuns({ limit });
      return projection.rows.filter((row) => row.latestRun).map((row) => automationRun(row.latestRun))
        .sort((a, b) => b.scheduledAt.localeCompare(a.scheduledAt)).slice(0, limit);
    },
  });

  function definition(row) {
    const legacy = row.legacyDefinition ?? legacyStore.getDefinition(row.id);
    const paused = row.diagnostic || legacy?.status === 'active' ? 'paused' : legacy?.status ?? 'paused';
    return {
      ...legacy,
      automationId: row.id,
      version: row.revision,
      name: row.name,
      status: row.archived ? 'archived' : row.enabled ? 'active' : paused,
      diagnostic: row.diagnostic,
      nextRunAt: row.nextRunAt,
      consecutiveFailures: row.consecutiveFailures ?? 0,
    };
  }

  function automationRun(row) {
    const legacy = legacyStore.getRun(row.id);
    return {
      ...legacy,
      ...row,
      runId: row.id,
      automationId: row.routineId,
      scheduledAt: row.scheduledFor,
      createdAt: row.scheduledFor,
      snapshot: row.snapshot ?? legacy?.snapshot ?? {
        definitionVersion: row.definitionRevision,
        unavailable: true,
      },
      receipt: { ...legacy?.receipt, summary: row.summary ?? legacy?.receipt?.summary },
      failureReason: row.reason,
      sourceRunId: row.retryOf,
    };
  }

  async function list(input = {}) {
    const query = input.query?.toLowerCase() ?? '';
    return (await refresh()).rows.map((row) => {
      const current = definition(row);
      const latestRun = row.latestRun && automationRun(row.latestRun);
      return {
        definition: current,
        ...(latestRun ? { latestRun } : {}),
        ...(row.activeRun ? { activeRun: automationRun(row.activeRun) } : {}),
        needsAttention: Boolean(row.diagnostic || attentionStatuses.has(latestRun?.status) || attentionStatuses.has(row.activeRun?.status)),
      };
    })
      .filter(({ definition: row }) => (!query || row.name.toLowerCase().includes(query))
        && (!input.workspacePath || input.workspacePath === row.workspacePath)
        && (!input.statuses || input.statuses.includes(row.status)));
  }

  async function get({ automationId }) {
    const row = (await directory()).rows.find((item) => item.id === automationId);
    return row ? definition(row) : null;
  }

  async function listRuns({ automationId, limit, before, statuses }) {
    try {
      const rows = [];
      let cursor;
      do {
        const page = await call('routine.runs', { routineId: automationId, cursor, limit });
        rows.push(...(page.items ?? []).map(automationRun)
          .filter((row) => (!before || row.scheduledAt < before) && (!statuses || statuses.includes(row.status))));
        cursor = page.nextCursor;
      } while (cursor && (limit == null || rows.length < limit));
      return rows.slice(0, limit);
    } catch (error) {
      if (error.message === 'NOT_FOUND') return legacyStore.listRuns({ automationId, limit, before, statuses });
      throw error;
    }
  }

  async function getRun({ runId }) {
    try {
      const { item } = await call('routine.get_run', { runId });
      return automationRun(item);
    } catch (error) {
      if (error.message === 'NOT_FOUND') return legacyStore.getRun(runId);
      if (error.code !== -32601 && error.code !== 'METHOD_NOT_FOUND' && error.code !== 'DAEMON_REQUIRED') throw error;
    }
    for (const row of (await directory()).rows) {
      let cursor;
      do {
        let page;
        try {
          page = await call('routine.runs', { routineId: row.id, cursor, limit: 100 });
        } catch (error) {
          if (error.message === 'NOT_FOUND') break;
          throw error;
        }
        const run = page.items.find((item) => item.id === runId);
        if (run) return automationRun(run);
        cursor = page.nextCursor;
      } while (cursor);
    }
    return legacyStore.getRun(runId);
  }

  async function runNow({ automationId, retryOf }) {
    const definition = await get({ automationId });
    if (!definition) throw new Error('NOT_FOUND');
    const receipt = await call('routine.run_now', {
      routineId: automationId, expectedRevision: definition.version,
      operationId: randomUUID(), retryOf,
    });
    return automationRun(receipt.run ?? { id: receipt.runId, routineId: automationId, status: receipt.status });
  }

  const applicationService = Object.freeze({
    bootstrap: async () => ({ automations: await list(), runtime: await runtimeState() }),
    list,
    get,
    create: async (definition) => (await call('routine.create_compatibility', {
      definition, operationId: randomUUID(),
    })).definition,
    update: async ({ automationId, expectedVersion, patch }) => (await call('routine.update_compatibility', {
      routineId: automationId, expectedRevision: expectedVersion, patch, operationId: randomUUID(),
    })).definition,
    listRuns,
    getRun,
    runNow,
    retryRun: async ({ runId }) => {
      const prior = await getRun({ runId });
      if (!prior) throw new Error('NOT_FOUND');
      return runNow({ automationId: prior.automationId, retryOf: runId });
    },
    cancelRun: async ({ runId }) => automationRun((await call('routine.cancel', {
      runId, operationId: randomUUID(),
    })).run),
    setRuntimePaused: async ({ paused }) => call('routine.set_runtime_paused', {
      paused, operationId: randomUUID(),
    }),
  });

  async function runtimeState() {
    const { rows, globallyPaused } = await refresh();
    const activeRunIds = rows.filter((row) => row.activeRun).map((row) => row.activeRun.id);
    return { globallyPaused, activeRunIds, updatedAt: new Date().toISOString() };
  }

  return Object.freeze({
    applicationService,
    overview,
    refresh: async () => (await refresh()).rows,
    runtimeState,
    start: ({ ownsPackagedInstance } = {}) => ownsPackagedInstance
      ? call('routine.cutover_legacy', { confirmed: true, mode: 'desktop_single_instance' })
      : Promise.resolve(),
    dispose() {},
  });
}
