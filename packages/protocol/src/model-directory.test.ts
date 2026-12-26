import assert from 'node:assert/strict'
import test from 'node:test'
import type { DirectoryView, DirectoryMutation, DirectoryResult } from './model-directory.js'

test('v1 removeRow carries the original reference and retains an empty group', () => {
  const group = {
    id: 'g', name: 'N', baseUrl: 'https://a.invalid/v1',
    channelId: 'openai-compatible', authMethod: 'api_key',
    conditions: { rename: 'gn', address: 'ga', complete: 'gc' },
    rows: [{ id: 'm', model: 'one', isDefault: false,
      conditions: { rename: 'mn', address: 'ma', complete: 'mc' } }],
  }
  const view = {
    version: 'v1', access: 'conditional', scope: 's', nextOperation: 1,
    actions: ['removeRow'], create: 'c', groups: [group],
  } satisfies DirectoryView
  const request = {
    version: view.version, scope: view.scope, operation: view.nextOperation,
    target: group.rows[0]!.conditions.complete, change: { action: 'removeRow' },
  } satisfies DirectoryMutation
  const result = {
    version: 'v1', scope: 's', operation: 1, action: 'removeRow', target: 'mc',
    outcome: { status: 'committed', effects: {
      groupId: 'g', added: [], removed: ['m'], changed: [], defaults: [],
      group: { ...group, rows: [], conditions: { rename: 'gn2', address: 'ga2', complete: 'gc2' } },
      compensation: null,
    } },
  } satisfies DirectoryResult
  assert.equal(result.target, request.target)
  assert.equal(result.action, request.change.action)
  assert.equal(result.outcome.effects.group.id, group.id)
  assert.notEqual(result.outcome.effects.group.conditions.complete, group.conditions.complete)
  assert.deepEqual(result.outcome.effects.removed, group.rows.map(r => r.id))
})
