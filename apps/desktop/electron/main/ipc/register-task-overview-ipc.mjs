/**
 * TaskOverview IPC 注册 —— Peer 2.0 阶段 1。
 *
 * 通道：
 * - taskOverview:list（invoke）：返回聚合投影 TaskOverviewItem[]。
 * - taskOverview:changed（event，main → renderer）：由 Rust peer-core-rpc
 *   `task_overview.changed` 通知扇出触发，renderer 收到后重拉 list。
 *
 * 治理红线：renderer 只消费 taskOverview:list 的投影产物，不自行推断行动权。
 * 聚合与持久化已读游标均位于 Rust `crates/peer-core-rpc/src/task_overview_rpc.rs`。
 */

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

/**
 * @param {object} deps
 * @param {{
 *   listTaskOverview: (query?: object) => Array<import('@peer-agent/protocol').TaskOverviewItem>,
 *   listTaskOverviewAsync?: (query?: object) => Promise<Array<import('@peer-agent/protocol').TaskOverviewItem>>,
 * }} deps.taskOverview
 */
export function createTaskOverviewIpcRegistrations({ taskOverview, bridge } = {}) {
  const src = taskOverview || (bridge ? {
    listTaskOverviewAsync: bridge.taskOverviewList,
    markTasksRead: bridge.taskOverviewMarkRead,
  } : null);
  const listTaskOverview = assertFunction(
    src?.listTaskOverviewAsync ?? src?.listTaskOverview,
    'taskOverview.listTaskOverview',
  );
  const markTasksRead = assertFunction(
    src?.markTasksRead,
    'taskOverview.markTasksRead',
  );

  return Object.freeze([
    owner('taskOverview-ipc', (ipc) => {
      // payload: { workspacePath?, includeTerminal?, activeWithinMs?, limit? }
      ipc.handle('taskOverview:list', (_event, payload) => listTaskOverview(payload ?? {}));
      ipc.handle('taskOverview:mark-read', (_event, payload) => markTasksRead(payload ?? {}));
    }),
  ]);
}
