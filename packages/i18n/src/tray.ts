export const trayZh = {
  'tray.openMain': '打开主窗',
  'tray.needsYou': '需要你',
  'tray.working': '推进中',
  'tray.idleBots': '全部机器人空闲',
  'tray.automations': '自动化与守望 · {count} 项运行中',
  'tray.pauseAll': '暂停全部',
  'tray.resumeAll': '恢复全部',
  'tray.askPeer': '问 Peer',
  'tray.usage': '额度与用量',
  'tray.settings': '设置',
  'tray.quit': '退出',
  'tray.headline.idle': '全部空闲',
  'tray.headline.working': '{count} 只推进中',
  'tray.headline.needs': '{count} 项待处理',
  'tray.headline.both': '{needs} 项待处理 · {working} 只推进中',
} as const;

export type TrayTranslationKey = keyof typeof trayZh;

export const trayEn: Record<TrayTranslationKey, string> = {
  'tray.openMain': 'Open window',
  'tray.needsYou': 'Needs you',
  'tray.working': 'In progress',
  'tray.idleBots': 'Every bot is idle',
  'tray.automations': 'Automations · {count} running',
  'tray.pauseAll': 'Pause all',
  'tray.resumeAll': 'Resume all',
  'tray.askPeer': 'Ask Peer',
  'tray.usage': 'Usage & quotas',
  'tray.settings': 'Settings',
  'tray.quit': 'Quit',
  'tray.headline.idle': 'All idle',
  'tray.headline.working': '{count} in progress',
  'tray.headline.needs': '{count} waiting',
  'tray.headline.both': '{needs} waiting · {working} in progress',
};
