import { useRef, useState, useEffect } from 'react';
import { clientApi } from '../../clientApi';
import { useProjection } from '../state/useBotProjection';
import { PeerIcon } from '../../ui/icons/PeerIcon';

export function LegacyOrigin({sourceConversationId, messageId, originalOrdinal, jump}: {
  sourceConversationId: string; messageId: string; originalOrdinal?: number; jump: (message: string) => void;
}) {
  const projection = useProjection()!;
  const [error, setError] = useState(false);
  const epoch = useRef(0);
  useEffect(() => { epoch.current++; setError(false); return () => { epoch.current++; }; },
    [projection.scope, sourceConversationId, messageId, originalOrdinal]);
  const zh = projection.locale === 'zh';
  async function resolve() {
    const token = ++epoch.current;
    setError(false);
    try {
      const result = await clientApi.projectAgentResolveLegacyDeepLink({...projection.scope, sourceConversationId, messageId,
        ...(originalOrdinal !== undefined && {originalOrdinal})});
      if (token !== epoch.current) return;
      if ('code' in result || result.logicalConversationId !== projection.scope.logicalConversationId || !result.messageId) setError(true);
      else jump(result.messageId);
    } catch { if (token === epoch.current) setError(true); }
  }
  return <><button className="matter-origin-link" type="button" onClick={resolve}>
    {zh ? '定位原消息' : 'Locate original message'}<PeerIcon name="arrowUpRight" size={12}/>
  </button>{error && <span role="status">{zh ? '历史来源不可用' : 'Historical source unavailable'}</span>}</>;
}

export function Archive({matterId,messageId}: {matterId:string;messageId?:string}) {
  const p = useProjection()!;
  const zh = p.locale === 'zh';
  useEffect(() => { void load(); }, []);
  const [messages,setMessages] = useState<Record<string,unknown>[]>([]);
  const [next,setNext] = useState<string>();
  const [error,setError] = useState('');
  const [busy,setBusy] = useState(false);
  const epoch = useRef(0);
  useEffect(() => () => { epoch.current++; }, []);
  async function load(cursor?:string) {
    const token = ++epoch.current;
    setBusy(true); setError('');
    try {
      const result = await clientApi.projectAgentReadArchivedMatter({...p.scope,matterId,limit:50,...(messageId && {messageId}),...(cursor && {cursor})});
      if (token !== epoch.current) return;
      if ('code' in result) { setError(result.code); return; }
      setMessages(old => cursor ? old.concat(result.messages) : result.messages);
      setNext(result.nextCursor ?? undefined);
    } catch { if (token === epoch.current) setError('HistoricalSourceUnavailable'); }
    finally { if (token === epoch.current) setBusy(false); }
  }
  return <div aria-busy={busy}>
      {messages.map((m,i) => <p key={i}>{typeof m.content === 'string' ? m.content : zh ? '此消息无法显示' : 'Message unavailable'}</p>)}
      {error && <p role="status">{error === 'PermissionDenied' ? (zh ? '无权查看此归档' : 'Access denied') :
        (zh ? '历史原文不可用' : 'Historical source unavailable')}</p>}
      {!busy && !error && !messages.length && <p>{zh ? '暂无归档消息' : 'No archived messages'}</p>}
      {(next || error) && <button type="button" disabled={busy} onClick={() => void load(next)}>
        {error ? (zh ? '重新读取' : 'Read again') : zh ? '查看更多' : 'Load more'}</button>}
    </div>;
}
