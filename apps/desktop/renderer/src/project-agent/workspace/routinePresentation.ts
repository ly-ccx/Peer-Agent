import type { RoutineTrigger } from '@peer-agent/protocol';

export function routineCycle(trigger: RoutineTrigger, zh: boolean): string {
  function interval(value: number, unit: '秒' | '分钟' | '小时', english: string) {
    return zh ? `每 ${value} ${unit}` : `Every ${value} ${english}${value === 1 ? '' : 's'}`;
  }
  if (trigger.kind === 'manual') return zh ? '手动运行' : 'On demand';
  if (trigger.kind === 'event') return zh ? '事件触发' : 'On event';
  if (trigger.kind === 'once') {
    const at = new Date(trigger.at);
    if (!Number.isFinite(at.getTime())) return zh ? '运行一次' : 'Runs once';
    const formatted = new Intl.DateTimeFormat(zh ? 'zh-CN' : 'en-US', {
      dateStyle: 'medium',
      timeStyle: 'short',
    }).format(at);
    return zh ? `运行一次 · ${formatted}` : `Runs once · ${formatted}`;
  }
  if (trigger.kind === 'interval_secs') {
    if (trigger.seconds % 3600 === 0) return interval(trigger.seconds / 3600, '小时', 'hour');
    if (trigger.seconds % 60 === 0) return interval(trigger.seconds / 60, '分钟', 'minute');
    return interval(trigger.seconds, '秒', 'second');
  }
  const cron = trigger.expression.trim().split(/\s+/);
  const [minute, hour, day, month, week] = cron;
  if (cron.length === 5 && day === '*' && month === '*') {
    if (hour === '*' && week === '*' && /^\*\/\d+$/.test(minute))
      return interval(Number(minute.slice(2)), '分钟', 'minute');
    if (/^\d+$/.test(minute) && /^\d+$/.test(hour)) {
      const time = `${hour.padStart(2, '0')}:${minute.padStart(2, '0')}`;
      if (week === '*') return (zh ? '每天 ' : 'Daily at ') + time;
      if (/^(1-5|MON-FRI)$/i.test(week)) return (zh ? '每个工作日 ' : 'Weekdays at ') + time;
    }
  }
  return zh ? '自定义周期' : 'Custom schedule';
}
