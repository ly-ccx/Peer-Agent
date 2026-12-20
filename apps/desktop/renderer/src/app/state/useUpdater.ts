import type { UpdaterEvent, UpdaterStatus } from '@peer-agent/protocol';
import { useCallback, useEffect, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { reduceUpdaterStatus } from './updaterStatus';

/**
 * useUpdater —— 渲染层消费更新能力的统一入口（表达层）。
 *
 * 能力真相在主进程：本 hook 只负责
 *   - 拉取初始状态快照（updaterGetStatus）
 *   - 订阅主进程广播的 updater:event 并据此刷新本地状态
 *   - 暴露 check / download / install / setChannel 动作（均转调主进程）
 *
 * 设计要点：
 *   - hasUpdate：phase=available|downloading|downloaded 时为 true（侧边栏据此显示红点）。
 *   - 同一份状态可被侧边栏徽标与设置面板共享，避免双事实源。
 */
export interface UseUpdaterResult {
  readonly status: UpdaterStatus | null;
  readonly hasUpdate: boolean;
  readonly check: () => Promise<void>;
  readonly download: () => Promise<void>;
  readonly install: () => Promise<void>;
  /** 兜底：打开当前版本的 GitHub Release 页面（下载或安装失败时调用）。 */
  readonly openReleasePage: () => Promise<void>;
  readonly setChannel: (preference: UpdaterStatus['preference']) => Promise<void>;
}

const FALLBACK: UpdaterStatus = {
  currentVersion: '0.0.0',
  channel: 'stable',
  preference: 'auto',
  enabled: false,
  phase: 'idle',
};

const channelStatusSubscribers = new Set<(status: UpdaterStatus) => void>();

export function useUpdater(): UseUpdaterResult {
  const [status, setStatus] = useState<UpdaterStatus | null>(null);

  const eventRevision = useRef(0);
  useEffect(() => {
    const updateChannel = (next: UpdaterStatus) => setStatus(previous => previous
      ? { ...previous, channel: next.channel, preference: next.preference }
      : next);
    channelStatusSubscribers.add(updateChannel);
    return () => { channelStatusSubscribers.delete(updateChannel); };
  }, []);
  useEffect(() => {
    let cancelled = false;
    let duringSnapshot: UpdaterEvent[] | null = [];
    const unsubscribe = clientApi.onUpdaterEvent((event) => {
      eventRevision.current += 1;
      duringSnapshot?.push(event);
      setStatus((prev) => reduceUpdaterStatus(prev ?? FALLBACK, event));
    });
    const receiveSnapshot = (snapshot: UpdaterStatus | undefined) => {
      if (cancelled) return;
      const events = duringSnapshot ?? [];
      duringSnapshot = null;
      setStatus(events.reduce(reduceUpdaterStatus, snapshot ?? FALLBACK));
    };
    void clientApi.updaterGetStatus().then(receiveSnapshot, () => receiveSnapshot(undefined));
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const check = useCallback(async () => {
    const revision = eventRevision.current;
    try {
      const next = await clientApi.updaterCheck();
      if (next && revision === eventRevision.current) setStatus(next);
    } catch {
      /* 错误经 updater:event(error) 反映 */
    }
  }, []);

  const download = useCallback(async () => {
    const revision = eventRevision.current;
    try {
      const next = await clientApi.updaterDownload();
      if (next && revision === eventRevision.current) setStatus(next);
    } catch {
      /* 错误经 updater:event(error) 反映 */
    }
  }, []);

  const install = useCallback(async () => {
    try {
      await clientApi.updaterInstall();
    } catch {
      /* 安装会触发退出，异常忽略 */
    }
  }, []);

  const openReleasePage = useCallback(async () => {
    const revision = eventRevision.current;
    try {
      const next = await clientApi.updaterOpenReleasePage();
      if (next && revision === eventRevision.current) setStatus(next);
    } catch {
      /* 打开外链失败，忽略 */
    }
  }, []);

  const setChannel = useCallback(async (preference: UpdaterStatus['preference']) => {
    try {
      const next = await clientApi.updaterSetChannel(preference);
      if (next) {
        for (const subscriber of channelStatusSubscribers) subscriber(next);
      }
    } catch {
      /* 错误经 updater:event(error) 反映 */
    }
  }, []);

  const phase = status?.phase;
  const hasUpdate =
    phase === 'available' ||
    phase === 'downloading' ||
    phase === 'downloaded';

  return {
    status,
    hasUpdate,
    check,
    download,
    install,
    openReleasePage,
    setChannel,
  };
}
