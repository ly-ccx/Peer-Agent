export function installBotLayout() {
  localStorage.setItem('peer.projectAgent.botListWidth', new URLSearchParams(location.search).get('view'));
  const settings = { appearance: { mode: new URLSearchParams(location.search).get('theme') || 'dark', windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const model = { id: 'm', label: 'GPT-5.4', available: true, groupId: 'openai', model: 'gpt-5.4', providerName: 'OpenAI' };
  const provider = { ...model, enabled: true, name: 'OpenAI', apiKeyConfigured: true, authMethod: 'api_key' };
  const profile = {
    workspaceId: 'dev', displayName: 'peer-dev', kind: 'project', agentConversationId: 'thread',
    avatar: { kind: 'generated', shape: 'star', color: 'teal', variant: 0, neck: 'none' },
    modelPolicy: { overrides: { project_agent: { mode: 'fixed', modelProviderId: model.id } } },
  };
  const item = { workspaceId: 'dev', profile, state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview: 'Ready', lastActiveAt: new Date().toISOString() };
  const subscribe = () => () => {};
  const unavailable = async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
  const reclick = location.search.includes('reclick');
  const createdAt = new Date().toISOString();
  const active = [58, 59].map(number => ({
    number, matterId: String(number), title: number === 58 ? '修复后重跑 #57' : '复核交付结果',
    status: 'in_progress', needsYou: false, revision: 1, briefRevision: 1, lastEffectiveChangeAt: createdAt,
    doneMeans: [{ id: 'c1', text: '核对任务执行结果', status: 'open' }], runCount: 0,
    origin: { kind: 'bot_chat' }, latestSeq: 0, deliveryHistory: [],
  }));
  window.peerAgent = new Proxy({
    initialSettings: settings,
    updaterGetStatus: async () => ({ currentVersion: '0.1.0-rc.55', status: 'idle' }),
    getBootstrap: async () => ({
      availableLocales: ['zh-CN','en-US'], capabilities: [], projects: [], llmProviders: [provider],
      session: { sessionId: 'fixture', status: 'local_ready', accessLevel: 'full_access', locale: new URLSearchParams(location.search).get('lang') || 'zh-CN' },
    }),
    getSettings: async () => settings,
    getShortcutStatus: async () => null,
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({ ok: true, items: [item] }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: false, pinned: false, revision: 'fixture' }),
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [], snapshots: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, groups: [], teams: [], revision: 1 }),
    projectAgentGet: async () => ({
      ok: true, profile, path: '/fixture/peer-dev', pathExists: true, modelOptions: [model],
      modelViews: { project_agent: { eligibleModelIds: ['m'], resolution: { ok: true, selection: { modelProviderId: 'm' } } } },
    }),
    projectAgentGitOverview: async () => ({ ok: true, mode: 'single', repos: [{ repoKey: '.', name: 'peer-dev', defaultRef: 'origin/main' }], defaultBases: {} }),
    projectAgentReadAccessPolicy: async () => ({ ok: true, policy: { workspaceId: 'dev', conversationId: 'thread', revision: 1, accessLevel: 'full_local' } }),
    projectAgentReadInputDraft: async () => ({ ok: true, snapshot: { revision: 0, draft: { text: '', attachments: [] }, pending: [] } }),
    projectAgentListObligationGrants: async () => ({ ok: true, grants: [] }),
    projectAgentListSessions: async () => ({ ok: true, sessions: [] }),
    projectAgentListApprovals: async () => ({ ok: true, directCards: [], approvals: [] }),
    projectMatter: async ({ method, matterId }) => !reclick ? unavailable() : method === 'list'
      ? { ok: true, active, activeCount: 2, delivered: [], cancelled: [], needsYou: [] }
      : { ok: true, matter: active.find(m => m.matterId === matterId), runs: [], activities: [], events: [] },
    projectAgentReadConversation: async () => ({
      ok: true, messages: reclick ? [{ id: 'r', role: 'assistant', kind: 'agent_reply', createdAt,
        content: '已重新派发 [修复后重跑 #57](matter:58)，完成后将 [复核交付结果](matter:59)。', meta: { modelLabel: 'Peer' } }] : [], nextCursor: null, cards: [], pendingInputs: [],
      threadRuntime: { runtimeState: 'locked', lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin' }, conversationId: 'thread' },
    }),
    llmListProviders: async () => [provider],
    botBus: { list: unavailable, onChange: subscribe },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      return String(key).startsWith('on') ? subscribe : unavailable;
    },
  });
  if (location.search.includes('post-decision')) {
    const tail = 'handoff-active';
    profile.activeConversationId = tail;
    const at = n => new Date(Date.now() - (10 - n) * 60000).toISOString();
    const gate = { workspaceId: 'dev', matterId: '58', gateId: 'g', status: 'answered', version: 2,
      questions: [{ questionId: 'q', prompt: '复验哪个版本？', options: [{ id: 'app', label: '只修了运行中的 Peer，按各任务原候选复验' }] }],
      answers: [{ questionId: 'q', optionId: 'app' }], updatedAt: at(4), createdAt: at(2) };
    const task = { ...active[0], title: '修复后重跑 #57：批量复核未通过核对的任务', lastGate: gate, latestRunHostStatus: 'verification_failed' };
    const session = { sessionId: 'session', title: task.title, matterId: '58', status: 'result_ready', followUpEpoch: 1,
      resultRevision: at(8), followUp: { owner: 'bot', reason: 'verification_failed', inCurrentList: true } };
    item.activeSessions = [session];
    const messages = [
      { id: 'u', role: 'user', kind: 'user_input', createdAt: at(0), content: '我修复了以上的问题，所以请你再派一次' },
      { id: 'reply', role: 'assistant', kind: 'agent_reply', sources: ['session'], createdAt: at(1), content: '已重新派发 [修复后重跑 #57](matter:58)。我会按各项任务的交付证据复核。' },
      { id: 'gate', role: 'assistant', kind: 'system_card', card: 'decision_gate', createdAt: at(2),
        cards: [{ cardId: 'gate', kind: 'decision_gate', actions: [{ id: 'open_matter', payload: gate }] }] },
      { id: 'notice', role: 'assistant', kind: 'system_card', card: 'matter_verification', createdAt: at(9),
        cards: [{ cardId: 'notice', kind: 'matter_verification', matterId: '58', number: 58, title: task.title, noCodeChanges: true,
          sessionId: 'session', followUpEpoch: 1, resultRevision: at(8), briefRevision: 1, replyMessageId: 'reply-final',
          summary: '按原候选复核后发现，#49 和 #51 的交付报告都是相同的 404 错误。建议优先追查报告写入环节，再补验 #49 的死锁修复。' }] },
      { id: 'reply-final', role: 'assistant', kind: 'agent_reply', createdAt: at(9),
        content: '按原候选复核后发现，#49 和 #51 的交付报告都是相同的 404 错误。建议优先追查报告写入环节，再补验 #49 的死锁修复。详见 [修复后重跑 #57](matter:58)。' },
    ];
    const items = ['已按原候选继续复验', '已检查七项交付报告'].map((statusText, n) => ({
      id: 'step' + n, sortKey: { occurredAtMs: Date.parse(at(5 + n)), sourceRank: 30, sourceSeq: n, stableId: 'step' + n },
      payload: { kind: 'worker_status', statusText, executor: { id: 'peer', displayName: 'Peer' }, targetTitle: task.title },
      inspectTarget: { kind: 'matter', matterId: '58' },
    }));
    window.reads = [];
    Object.assign(window.peerAgent, {
      projectAgentListSessions: async () => ({ ok: true, sessions: [session] }),
      projectMatter: async ({ method }) => method === 'list' ? { ok: true, active: [task], delivered: [], cancelled: [], needsYou: [] }
        : { ok: true, matter: task, runs: [], events: [], activities: [{
          kind: 'matter_thread_message', actorKind: 'main_bot', activityId: 'final', seq: 21, createdAt: at(9),
          body: '按各任务原候选复验的完整收尾回复', payload: { conversationId: '58', messageId: 'reply-final' },
        }] },
      projectAgentReadConversation: async p => {
        window.reads.push(p);
        return { ok: true, messages, nextCursor: null, cards: [], pendingInputs: [],
          threadRuntime: { runtimeState: 'locked', lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin' }, conversationId: tail },
          ...(p.includeQuietFeed && p.conversationId === tail ? { quietFeedStatus: 'full', quietFeed: { items, activeWaits: [], feedVersion: 'active' } } : {}) };
      },
    });
  }
  const view = new URLSearchParams(location.search).get('view');
  if (!view?.startsWith('v10') && view !== 'post-decision') return;
  const failure = view === 'v10-failure';
  const blocked = view === 'v10-quarantine';
  const display = (zh,en) => ({zh,en});
  const user = (id,content) => ({id,role:'user',kind:'user_input',createdAt,inputId:id,content});
  const history = [user('anchor-a','请核对第一个工作区快照。'),user('anchor-b','请核对第二个工作区快照。')];
  const messages = view === 'v10-history' ? history : [user('i',failure ? '请帮我检查模型配置。' : '请按原候选复核任务 #58，保留每项证据。')];
  const version = 4;
  let ack = ['v10-acked','post-decision','v10-history'].includes(view);
  const healthy = {...item,workspaceId:'other',profile:{...profile,workspaceId:'other',agentConversationId:'other',displayName:'今日安排'},botId:'other',logicalConversationId:'other'};
  Object.assign(item,{botId:'bot',logicalConversationId:'L'});
  let revision=0;
  let invalidate;
  window.commands = [];
  window.ack = () => {ack = true; invalidate({workspaceIds:['dev']});};
  const oldRead = window.peerAgent.projectAgentReadConversation;
  Object.assign(window.peerAgent,{
    projectAgentWriteInputDraft:async()=>({ok:true,revision:++revision}),
    projectAgentGet:async ({workspaceId})=>({ok:true,profile:workspaceId==='other'?healthy.profile:profile,item:workspaceId==='other'?healthy:item,path:'/fixture/'+workspaceId,pathExists:true,modelOptions:[model],modelViews:{project_agent:{eligibleModelIds:['m'],resolution:{ok:true,selection:{modelProviderId:'m'}}}}}),
    projectAgentList:async()=>({ok:true,items:blocked ? [item,healthy] : [item]}),
    onProjectAgentConversationChanged:fn=>{invalidate=fn;return ()=>{};},
    projectAgentReadConversation:async q => ({...await oldRead(q),...(view !== 'post-decision' && {messages,threadRuntime:{runtimeState:'locked',lockedRuntime:{kind:'peer',instanceId:'peer-builtin'},conversationId:q.workspaceId==='other'?'other':'thread'}})}),
    projectAgentReconcileEffectUnknown:async q=>{window.commands.push(q);return {status:'pending_reconciliation',reason:'workspace_paused'};},
    projectAgentRetryAttempt:async q=>{
      window.commands.push(q);
      await new Promise(r=>setTimeout(r,200));
      if (window.retried) return {ok:false,code:'VERSION_CONFLICT'};
      window.retried = true;
      return {status:'committed',receipt:'second'};
    },
    projectAgentReopenFinalization:async q=>{window.commands.push(q);window.ack();return {status:'committed',receipt:'r'};},
    projectAgentReadProjectionV1:async q=>{
      const base={schemaVersion:1,generation:2,snapshotSeq:ack?12:11,logicalConversationId:q.logicalConversationId,segmentNo:1,
        sourceWatermarks:{},items:[],attempts:[],rail:[],actions:[],tombstones:[],resetRequired:false};
      if(q.workspaceId==='other')return base;
      if(blocked)return {...base,...(window.allowed && {snapshotSeq:12,attempts:[{
        attemptId:'a',inputId:'i',version,state:'effect_unknown',retryable:false,actionIds:['check']}]}),actions:[{subject:{gateId:'workspace-quarantine'},actionId:'quarantine-workspace',target:'workspace',version,
        kind:'quarantine',priority:1,enabled:false,display:display('工作区隔离，只读对账','Workspace quarantined, read-only reconciliation'),blockedReason:'unverified_history'},
        ...(window.allowed?[{subject:{attemptId:'a'},actionId:'check',target:'a',version,kind:'reconcile',priority:1,enabled:true,
          display:display('核对状态','Check status')}]:[])]};
      if(failure && window.retried)return {...base,snapshotSeq:12,attempts:[
        {attemptId:'a',inputId:'i',version,state:'failed',retryable:true,actionIds:[],supersededByAttemptId:'second'},
        {attemptId:'second',inputId:'i',version,state:'failed',retryable:true,actionIds:['retry-second'],parentAttemptId:'a',
          failure:{subject:{kind:'attempt',attemptId:'second'},failureStage:'config',causeCode:'CONFIG_READ_FAILED',helperLookupSource:'none',
            helperExists:null,helperExitKind:null,durationMs:83,retryable:true,diagnosticId:'diag-84202',userSafeMessage:'未能读取模型配置'}}],
        actions:[{subject:{attemptId:'second'},actionId:'retry-second',target:'second',kind:'retry_attempt',priority:2,version,enabled:true,display:display('重试','Retry')}]};
      if(failure)return {...base,attempts:[{attemptId:'a',inputId:'i',version,state:'failed',retryable:true,actionIds:['retry_attempt-a'],
        failure:{subject:{kind:'attempt',attemptId:'a'},failureStage:'helper_lookup',causeCode:'HELPER_NOT_FOUND',helperLookupSource:'bundle_sibling',
          helperExists:false,helperExitKind:'missing',durationMs:143,retryable:true,diagnosticId:'diag-84201',userSafeMessage:'找不到凭据助手'}}],
        actions:[{subject:{attemptId:'a'},actionId:'retry_attempt-a',target:'a',kind:'retry_attempt',priority:2,version,enabled:true,display:display('重试','Retry')}]};
      if(view==='v10-silent')return {...base,items:[{matterId:'58',number:58,briefRevision:1,resultId:'r',version,executionOutcome:'completed',
        verification:{status:'passed',deliveryValidity:'valid',l1:'passed',l2:null,reasonCodes:[]},finalization:{status:'no_reply'},
        timeline:{status:'none'},resourceAvailability:'unknown',actionIds:[],semanticCode:'no_reply',display:display('已完成，无需回复','Finished without a reply'),
        presentation:{phase:'done',tone:'good',badgeLabel:display('已完成','Done'),attentionFlags:[],actions:[]}}],
        rail:[{eventId:'silent',sortKey:1,source:'matter',resultId:'r',actorLabel:'主机器人',semanticCode:'no_reply',
          display:display('已完成，无需回复','Finished without a reply'),deepLink:'58',pinned:false}]};
      const title=ack?display('#58 核对未通过，已汇报结果','#58 Verification failed, receipt delivered'):
        display('#58 已执行完成，主机器人收尾暂不可用','#58 Run finished, finalization unavailable');
      const kind=ack?'candidate_review':'retry_finalization';
      const semanticCode=ack?'verification_failed_delivered':'finalization_failed';
      const presentation=ack
        ? {phase:'failed',tone:'danger',badgeLabel:display('核对未通过','Verification rejected'),detailLine:display('独立核验未通过，请审阅候选','Independent verification rejected'),attentionFlags:[],durationMs:42000,actions:[]}
        : {phase:'failed',tone:'warn',badgeLabel:display('收尾暂不可用','Finalization unavailable'),attentionFlags:[],actions:[{actionId:'retry_finalization-r',kind:'retry_finalization',label:display('重试收尾','Retry finalization'),enabled:true,priority:10}]};
      return {...base,items:[{matterId:'58',number:58,briefRevision:1,resultId:'r',version,executionOutcome:'completed',
        verification:{status:'blocked',deliveryValidity:'valid',l1:'blocked',l2:null,reasonCodes:[]},
        finalization:ack?{status:'completed',summary:'按原候选复核后发现，#49 和 #51 的交付报告都是相同的 404 错误。建议优先追查报告写入环节，再补验 #49 的死锁修复。'}:{status:'failed'},
        timeline:ack?{status:'acked',messageId:'reply-final'}:{status:'none'},resourceAvailability:'unknown',actionIds:[kind+'-r'],semanticCode,display:title,presentation}],
        rail:[...(view==='post-decision'?[{eventId:'progress',sortKey:9,source:'matter',actorLabel:'主机器人',semanticCode:'progress',display:display('已检查七项交付报告','Checked seven reports'),deepLink:'58',pinned:false}]:[]),{eventId:'event',sortKey:10,source:'matter',resultId:'r',actorLabel:'主机器人',semanticCode,display:title,deepLink:'58',pinned:false,
          ...(ack && {foldedIntoMessageId:'reply-final'})}],
        actions:[{subject:{resultId:'r'},actionId:kind+'-r',kind,version,enabled:true,priority:ack?3:2,target:'r',display:ack?display('审阅候选','Review candidate'):display('重试收尾','Retry finalization')}]};
    },
    projectAgentResolveLegacyDeepLink:async q=>{window.commands.push(q);return {logicalConversationId:'L',seq:1,messageId:'anchor-'+q.sourceConversationId,segmentNo:1,sourceProvenance:{}};},
    projectAgentReadArchivedMatter:async q=>q.cursor ? {messages:[{content:'原始核对记录已归档。'}],nextCursor:null} :
      {messages:[{content:'已核查任务 #58 的执行记录，未产生代码提交。'}],nextCursor:'1'},
  });
  if (view !== 'post-decision') window.peerAgent.projectMatter = async ({method})=>method==='list'
    ? {ok:true,active:[active[0]],activeCount:1,delivered:[],cancelled:[],needsYou:[]}
    : {ok:true,matter:{...active[0],source:{validity:'available',chatId:window.source || 'a',messageId:'same'}},runs:[],activities:[],events:[]};
}
