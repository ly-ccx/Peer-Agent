import { randomUUID } from 'node:crypto';

const activeStatuses = new Set(['scheduled', 'queued', 'preparing', 'running', 'waiting_permission', 'waiting_user']);
const attentionStatuses = new Set(['waiting_permission', 'waiting_user', 'failed', 'blocked', 'timed_out']);

/** Compatibility reads and commands for the former Automation surface. */
export function createAutomationRuntimeOwner({ request, legacyStore } = {}) {
  if (typeof request !== 'function' || !legacyStore) {
    throw new TypeError('Routine RPC and the legacy read store are required');
  }
  let projection = null;
  let refreshPending = null;
  let globallyPaused = false;

  async function call(method, params) {
    const result = await request(method, params);
    if (result?.ok === false) throw new Error(result.code);
    return result;
  }

  async function directory() {
    const rows = [];
    let cursor;
    do {
      const page = await call('routine.list', { cursor });
      if (!cursor) globallyPaused = Boolean(page.globallyPaused);
      rows.push(...(page.items ?? []).filter((row) => row.sourceKind !== 'project_watch'));
      cursor = page.nextCursor;
    } while (cursor);
    projection = rows;
    return rows;
  }

  function refresh() {
    if (!refreshPending) refreshPending = directory().finally(() => { refreshPending = null; });
    return refreshPending;
  }

  const overview = Object.freeze({
    listDefinitions: () => projection ? projection.map(definition) : legacyStore.listDefinitions(),
    listRuns: ({ limit } = {}) => {
      if (!projection) return legacyStore.listRuns({ limit });
      return projection.filter((row) => row.latestRun).map((row) => automationRun(row.latestRun, definition(row)))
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

  function automationRun(row, routine) {
    const legacy = legacyStore.getRun(row.id);
    return {
      ...legacy,
      ...row,
      runId: row.id,
      automationId: row.routineId,
      scheduledAt: row.scheduledFor,
      createdAt: row.scheduledFor,
      snapshot: legacy?.snapshot ?? {
        name: routine?.name,
        definitionVersion: row.definitionRevision,
        prompt: routine?.prompt,
        workspacePath: routine?.workspacePath,
        schedule: routine?.schedule,
        grant: routine?.grant,
        budget: routine?.budget,
      },
      receipt: { ...legacy?.receipt, summary: row.summary ?? legacy?.receipt?.summary },
      failureReason: row.reason,
      sourceRunId: row.retryOf,
    };
  }

  async function list(input = {}) {
    const query = input.query?.toLowerCase() ?? '';
    return (await refresh()).map((row) => {
      const current = definition(row);
      const latestRun = row.latestRun && automationRun(row.latestRun, current);
      return {
        definition: current,
        ...(latestRun ? { latestRun } : {}),
        ...(activeStatuses.has(latestRun?.status) ? { activeRun: latestRun } : {}),
        needsAttention: Boolean(row.diagnostic || attentionStatuses.has(latestRun?.status)),
      };
    })
      .filter(({ definition: row }) => (!query || row.name.toLowerCase().includes(query))
        && (!input.workspacePath || input.workspacePath === row.workspacePath)
        && (!input.statuses || input.statuses.includes(row.status)));
  }

  async function get({ automationId }) {
    const row = (await directory()).find((item) => item.id === automationId);
    return row ? definition(row) : null;
  }

  async function listRuns({ automationId, limit, before, statuses }) {
    try {
      const source = (await refresh()).find((item) => item.id === automationId);
      const current = source && definition(source);
      const rows = [];
      let cursor;
      do {
        const page = await call('routine.runs', { routineId: automationId, cursor, limit });
        rows.push(...(page.items ?? []).map((run) => automationRun(run, current))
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
    for (const row of await directory()) {
      const run = (await listRuns({ automationId: row.id, limit: 100 })).find((item) => item.runId === runId);
      if (run) return run;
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
    return automationRun(receipt.run ?? { id: receipt.runId, routineId: automationId, status: receipt.status }, definition);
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
    const rows = await refresh();
    const activeRunIds = rows.filter((row) => activeStatuses.has(row.latestRun?.status)).map((row) => row.latestRun.id);
    return { globallyPaused, activeRunIds, updatedAt: new Date().toISOString() };
  }

  return Object.freeze({
    applicationService,
    overview,
    refresh,
    runtimeState,
    start: ({ ownsPackagedInstance } = {}) => ownsPackagedInstance
      ? call('routine.cutover_legacy', { confirmed: true, mode: 'desktop_single_instance' })
      : Promise.resolve(),
    dispose() {},
  });
}
