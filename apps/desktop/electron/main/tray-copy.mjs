const ZH = Object.freeze({
  automations: (count) => `自动化 · ${count} 项运行中`,
  pause: '暂停全部自动化',
  resume: '恢复全部自动化',
  openAutomations: '打开自动化',
  open: '打开 Peer Agent',
  settings: '设置',
  quit: '退出 Peer Agent',
  newChat: '新任务',
  needsYou: '需要你',
  needsYouEmpty: '没有需要你的机器人',
  more: '更多',
});

const EN = Object.freeze({
  automations: (count) => `Automations · ${count} running`,
  pause: 'Pause all automations',
  resume: 'Resume all automations',
  openAutomations: 'Open Automations',
  open: 'Open Peer Agent',
  settings: 'Settings',
  quit: 'Quit Peer Agent',
  newChat: 'New task',
  needsYou: 'Needs you',
  needsYouEmpty: 'Nothing needs you',
  more: 'More',
});

export function trayMenuLabels(locale) {
  return /^en/i.test(String(locale || '')) ? EN : ZH;
}
