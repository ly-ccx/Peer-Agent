// Local Core only. A reference is scoped to one live connection, never a grant.
export type DirectoryRead = { version: 'v1' }
export type DirectoryChange =
  | { action: 'rename', name: string }
  | { action: 'address', baseUrl: string }
  | { action: 'editChannel', name: string, baseUrl: string }
  | { action: 'changeModel' | 'addModel', model: string }
  | { action: 'removeGroup' | 'removeRow' | 'compensate' }
  | { action: 'copyRow', destination: string }
  | { action: 'copyNew', name: string }
  | { action: 'create', name: string, channelId: string, baseUrl: string, model: string }
export type DirectoryAction = DirectoryChange['action']
export type DirectoryConditions = {
  complete: string | null
  rename: string | null
  address: string | null
}
export type DirectoryRow = {
  id: string
  model: string
  isDefault: boolean
  conditions: DirectoryConditions
}
export type DirectoryGroup = {
  id: string
  name: string
  channelId: string
  baseUrl: string
  authMethod: string
  conditions: DirectoryConditions
  rows: DirectoryRow[]
}
export type DirectoryReason = 'stale' | 'denied' | 'invalid' | 'unsupported' | 'busy'
  | 'cancelled' | 'isolationRequired' | 'sequence' | 'unavailable'
  | 'credentialsUnproven' | 'incomplete'
export type DirectoryView = DirectoryRead & { groups: DirectoryGroup[] } & (
  | { access: 'readOnly', reason: DirectoryReason }
  | { access: 'conditional', scope: string, nextOperation: number, actions: DirectoryAction[], create: string }
)
type DirectoryOperation = DirectoryRead & { scope: string, operation: number, target: string }
export type DirectoryMutation = DirectoryOperation & { change: DirectoryChange }
export type DirectoryEffects = {
  groupId: string
  added: string[]
  removed: string[]
  changed: string[]
  defaults: string[]
  group: DirectoryGroup | null
  compensation: string | null
}
export type DirectoryResult = DirectoryOperation & {
  action: DirectoryAction
  outcome:
    | { status: 'rejected' | 'partial' | 'unknown', reason: DirectoryReason }
    | { status: 'unchanged' }
    | { status: 'committed', effects: DirectoryEffects }
}
