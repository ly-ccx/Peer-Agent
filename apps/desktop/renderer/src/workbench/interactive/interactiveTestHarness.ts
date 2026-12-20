import { canonicalJSON, describeState, validateState } from '@peer-agent/interactive-content';
import {
  interactiveArtifactRef,
  type InteractiveContent,
  type InteractiveFollowup,
  type InteractiveOwner,
  type InteractivePublishedResult,
  type InteractiveResultReference,
  type InteractiveResultsApi,
  type InteractiveStateSnapshot,
  type InteractiveStateValues,
  type InteractiveViewHandle,
  type InteractiveWriter,
} from '@peer-agent/protocol';

function syncDigest(value: unknown): string {
  const text = canonicalJSON(value);
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  let h3 = 0x85ebca6b;
  let h4 = 0xc2b2ae35;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (ch + i), 0x85ebca6b) >>> 0;
    h3 = Math.imul(h3 ^ (ch << 1), 0xc2b2ae35) >>> 0;
    h4 = Math.imul(h4 ^ (ch + 31), 0x27d4eb2f) >>> 0;
  }
  const hex = (n: number) => (n >>> 0).toString(16).padStart(8, '0');
  return `sha256:${hex(h1)}${hex(h2)}${hex(h3)}${hex(h4)}${hex(h1 ^ h3)}${hex(h2 ^ h4)}${hex(h1 ^ h2)}${hex(h3 ^ h4)}`;
}

function clone<T>(value: T): T {
  return structuredClone(value);
}

interface ViewRecord {
  readonly sender: object;
  readonly handle: InteractiveViewHandle;
  readonly requestId: string;
  readonly reference: InteractiveResultReference;
}

interface SaveRecord {
  readonly writer: InteractiveWriter;
  readonly expectedRevision: number;
  readonly values: InteractiveStateValues;
  readonly inputDrafts: Readonly<Record<string, string>>;
  readonly snapshot: InteractiveStateSnapshot;
}

/**
 * Pure in-memory InteractiveResultsApi test harness for renderer unit tests
 * (zero Electron Main / SQLite dependencies; real Rust RPC & SQLite persistence
 * are covered by peer-core-rpc integration tests and Electron E2E tests).
 */
export function createInteractiveTestHarness({
  owner,
  content,
  title,
  textFallback,
  maxViews = 32,
}: {
  readonly owner: InteractiveOwner;
  readonly content: InteractiveContent;
  readonly title: string;
  readonly textFallback: string;
  readonly maxViews?: number;
}) {
  const reference: InteractiveResultReference = {
    owner: clone(owner),
    resultId: 'res-fixture-1',
    contentVersion: syncDigest({ title, textFallback, program: content.program, specHash: content.specHash }),
  };
  const locator = interactiveArtifactRef(reference);
  const createdAt = new Date().toISOString();
  const publishedResult: InteractivePublishedResult = {
    reference: clone(reference),
    source: {
      conversationId: 'worker-a',
      planId: 'plan-a',
      sessionId: 'session-a',
      toolCallId: 'publish-a',
      executionEpoch: 'epoch-a',
    },
    content: clone(content),
    provenance: [],
    dataLevel: 'D3_private',
    evidenceRef: locator,
    artifactRef: locator,
    createdAt,
  };

  let state: InteractiveStateSnapshot = {
    result: clone(reference),
    specHash: content.specHash,
    stateSchemaHash: content.stateSchemaHash,
    stateRevision: 0,
    requestId: 'initial',
    values: clone(content.initialValues),
    inputDrafts: {},
    stateDigest: syncDigest({ values: content.initialValues, inputDrafts: {} }),
    updatedAt: createdAt,
  };

  let currentWriter: InteractiveWriter | null = null;
  let seq = 0;
  const views = new Map<string, ViewRecord>();
  const viewsByRequest = new Map<string, string>();
  const savesByRequest = new Map<string, SaveRecord>();
  const followups = new Map<string, InteractiveFollowup>();
  const followupsByRequest = new Map<string, InteractiveFollowup>();
  const operationCount = 1;

  function findView(sender: object, handle: InteractiveViewHandle): ViewRecord | null {
    const view = views.get(handle.viewId);
    if (!view || view.sender !== sender) return null;
    if (view.handle.windowId !== handle.windowId || view.handle.generation !== handle.generation) return null;
    return view;
  }

  function directSave(input: {
    readonly reference: InteractiveResultReference;
    readonly identity: InteractiveViewHandle;
    readonly writer: InteractiveWriter;
    readonly expectedRevision: number;
    readonly requestId: string;
    readonly values: InteractiveStateValues;
    readonly inputDrafts: Readonly<Record<string, string>>;
  }): InteractiveStateSnapshot {
    const validated = validateState(input.values, content.stateSchema, input.inputDrafts);
    const next: InteractiveStateSnapshot = {
      result: clone(reference),
      specHash: content.specHash,
      stateSchemaHash: content.stateSchemaHash,
      stateRevision: input.expectedRevision + 1,
      requestId: input.requestId,
      values: clone(validated.values),
      inputDrafts: clone(validated.inputDrafts),
      stateDigest: syncDigest({ values: validated.values, inputDrafts: validated.inputDrafts }),
      updatedAt: new Date().toISOString(),
    };
    state = next;
    savesByRequest.set(input.requestId, {
      writer: clone(input.writer),
      expectedRevision: input.expectedRevision,
      values: clone(validated.values),
      inputDrafts: clone(validated.inputDrafts),
      snapshot: clone(next),
    });
    return clone(next);
  }

  const states = {
    read(_ref: InteractiveResultReference, _assertCurrent?: () => boolean): InteractiveStateSnapshot {
      return clone(state);
    },
    save(
      input: {
        readonly reference: InteractiveResultReference;
        readonly identity: InteractiveViewHandle;
        readonly writer: InteractiveWriter;
        readonly expectedRevision: number;
        readonly requestId: string;
        readonly values: InteractiveStateValues;
        readonly inputDrafts: Readonly<Record<string, string>>;
      },
      _assertCurrent?: () => boolean,
    ): InteractiveStateSnapshot {
      return directSave(input);
    },
    readFollowup(_owner: InteractiveOwner, followupId: string): InteractiveFollowup {
      const found = followups.get(followupId);
      if (!found) throw Object.assign(new Error('followup not found'), { code: 'interactive_followup_unavailable' });
      return clone(found);
    },
  };

  function adapt(sender: object): InteractiveResultsApi {
    const api: InteractiveResultsApi = {
      async open(request) {
        const reqKey = `${request.requestId}`;
        const existingId = viewsByRequest.get(reqKey);
        if (existingId && views.has(existingId)) {
          const existing = views.get(existingId)!;
          if (existing.sender === sender) {
            return {
              ok: true,
              handle: clone(existing.handle),
              result: clone(publishedResult),
              state: clone(state),
              writer: currentWriter ? clone(currentWriter) : null,
            };
          }
        }
        if (views.size >= maxViews) {
          return { ok: false, code: 'interactive_view_limit' };
        }
        const id = ++seq;
        const handle: InteractiveViewHandle = {
          viewId: `view-${id}`,
          windowId: `win-${id}`,
          generation: `gen-${id}`,
        };
        const record: ViewRecord = {
          sender,
          handle,
          requestId: request.requestId,
          reference: clone(reference),
        };
        views.set(handle.viewId, record);
        viewsByRequest.set(reqKey, handle.viewId);
        return {
          ok: true,
          handle: clone(handle),
          result: clone(publishedResult),
          state: clone(state),
          writer: currentWriter ? clone(currentWriter) : null,
        };
      },

      async cancelOpen(request) {
        const existingId = viewsByRequest.get(request.requestId);
        if (existingId) {
          const view = views.get(existingId);
          if (view && view.sender === sender) {
            if (currentWriter?.viewId === view.handle.viewId && currentWriter.generation === view.handle.generation) {
              currentWriter = null;
            }
            views.delete(existingId);
            viewsByRequest.delete(request.requestId);
          }
        }
        return { ok: true };
      },

      async readState(request) {
        if (!findView(sender, request.handle)) {
          return { ok: false, code: 'interactive_view_stale' };
        }
        return {
          ok: true,
          state: clone(state),
          writer: currentWriter ? clone(currentWriter) : null,
        };
      },

      async acquire(request) {
        const view = findView(sender, request.handle);
        if (!view) return { ok: false, code: 'interactive_view_stale' };
        const isCurrent =
          currentWriter?.viewId === view.handle.viewId && currentWriter.generation === view.handle.generation;
        if (currentWriter && !isCurrent && !request.takeover) {
          return { ok: false, code: 'interactive_writer_busy' };
        }
        if (request.expectedRevision !== undefined && request.expectedRevision !== state.stateRevision && !request.takeover) {
          return { ok: false, code: 'interactive_state_conflict' };
        }
        const token = isCurrent && currentWriter ? currentWriter.token : `writer-${++seq}`;
        currentWriter = {
          viewId: view.handle.viewId,
          generation: view.handle.generation,
          token,
        };
        return {
          ok: true,
          writer: clone(currentWriter),
          state: clone(state),
        };
      },

      async save(request) {
        const view = findView(sender, request.handle);
        if (!view) return { ok: false, code: 'interactive_view_stale' };

        const prior = savesByRequest.get(request.requestId);
        if (prior) {
          const samePayload =
            canonicalJSON(prior.writer) === canonicalJSON(request.writer)
            && prior.expectedRevision === request.expectedRevision
            && canonicalJSON(prior.values) === canonicalJSON(request.values)
            && canonicalJSON(prior.inputDrafts) === canonicalJSON(request.inputDrafts);
          if (!samePayload) {
            return { ok: false, code: 'interactive_state_conflict', saveStatus: 'not_committed' };
          }
          const writerCurrent =
            currentWriter !== null && canonicalJSON(currentWriter) === canonicalJSON(request.writer);
          return {
            ok: true,
            state: clone(prior.snapshot),
            writerCurrent,
          };
        }

        const writerMatches =
          currentWriter !== null && canonicalJSON(currentWriter) === canonicalJSON(request.writer);
        if (!writerMatches) {
          return { ok: false, code: 'interactive_writer_stale', saveStatus: 'not_committed' };
        }
        if (request.expectedRevision !== state.stateRevision) {
          return { ok: false, code: 'interactive_state_conflict', saveStatus: 'not_committed' };
        }
        try {
          const next = directSave({
            reference,
            identity: request.handle,
            writer: request.writer,
            expectedRevision: request.expectedRevision,
            requestId: request.requestId,
            values: request.values,
            inputDrafts: request.inputDrafts,
          });
          return { ok: true, state: next, writerCurrent: true };
        } catch (error) {
          const errCode = typeof (error as { code?: unknown })?.code === 'string'
            ? (error as { code: string }).code
            : 'interactive_state_invalid';
          return { ok: false, code: errCode, saveStatus: 'not_committed' };
        }
      },

      async release(request) {
        const view = findView(sender, request.handle);
        if (view) {
          if (currentWriter?.viewId === view.handle.viewId && currentWriter.generation === view.handle.generation) {
            currentWriter = null;
          }
          views.delete(view.handle.viewId);
          viewsByRequest.delete(view.requestId);
        }
        return { ok: true };
      },

      async prepareFollowup(request) {
        const view = findView(sender, request.handle);
        if (!view) return { ok: false, code: 'interactive_view_stale' };
        const existing = followupsByRequest.get(request.requestId);
        if (existing) {
          return { ok: true, followup: clone(existing) };
        }
        if (request.stateRevision !== state.stateRevision || request.stateDigest !== state.stateDigest) {
          return { ok: false, code: 'state_revision_unavailable' };
        }
        if (request.fields.length === 0) {
          return { ok: false, code: 'interactive_followup_empty' };
        }
        const selectedValues: Record<string, InteractiveStateValues[string]> = {};
        for (const field of request.fields) {
          if (field in state.values) selectedValues[field] = state.values[field];
        }
        const described = await describeState(content, state.values, { fields: request.fields });
        const followup: InteractiveFollowup = {
          followupId: request.requestId,
          recipient: clone(owner),
          result: clone(reference),
          specHash: content.specHash,
          stateRevision: state.stateRevision,
          stateDigest: state.stateDigest,
          selectionDigest: syncDigest(selectedValues),
          values: selectedValues,
          dataLevel: 'D3_private',
          capturedAt: new Date().toISOString(),
          excerpt: described.text,
        };
        followups.set(followup.followupId, followup);
        followupsByRequest.set(request.requestId, followup);
        return { ok: true, followup: clone(followup) };
      },

      async readVersions() {
        return { ok: true, versions: { reference: clone(reference), head: clone(reference) } };
      },

      async openVersion() {
        return { ok: false, code: 'interactive_window_unavailable' };
      },
    };
    return api;
  }

  return {
    reference,
    states,
    adapt,
    operationsCount: () => operationCount,
    dispose() {
      views.clear();
      viewsByRequest.clear();
    },
  };
}
