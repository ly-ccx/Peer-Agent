import { securityConnectivityZh, securityConnectivityEn, type SecurityConnectivityKey } from './security-connectivity.ts';
import { botBusZh, botBusEn, type BotBusTranslationKey } from './bot-bus.ts';
import { skillMarketZh, skillMarketEn, type SkillMarketTranslationKey } from './skill-market.ts';
import { mcpZh, mcpEn, type McpTranslationKey } from './mcp.ts';
import { persistentWorkspaceZh, persistentWorkspaceEn, type PersistentWorkspaceKey } from './persistent-workspace.ts';
import { globalBotZh, globalBotEn, type GlobalBotTranslationKey } from './global-bot.ts';
import { recoveryZh, recoveryEn, type RecoveryTranslationKey } from './recovery.ts';
import { resourcesZh, resourcesEn, type ResourcesTranslationKey } from './resources.ts';
import { formsZh, formsEn, type FormsTranslationKey } from './forms.ts';
import { workPanelZh, workPanelEn, type WorkPanelTranslationKey } from './work-panel.ts';
import type { CapabilityManifest, LocaleCode, LocalizedText } from '@peer-agent/protocol';
import {remoteAccessZh,remoteAccessEn,type RemoteAccessTranslationKey} from './remote-access.ts';
import { trayZh, trayEn, type TrayTranslationKey } from './tray.ts';

export type { LocaleCode };

export const DEFAULT_LOCALE: LocaleCode = 'zh-CN';

export const AVAILABLE_LOCALES = ['zh-CN', 'en-US'] as const satisfies readonly LocaleCode[];

export type TranslationKey =
  | 'shortcuts.title'
  | 'shortcuts.description'
  | 'shortcuts.filter'
  | 'shortcuts.resetAll'
  | 'shortcuts.reset'
  | 'shortcuts.windowGroup'
  | 'shortcuts.inputGroup'
  | 'shortcuts.navigationGroup'
  | 'shortcuts.globalSearch'
  | 'shortcuts.globalSearch.description'
  | 'shortcuts.toggleSidebar'
  | 'shortcuts.toggleSidebar.description'
  | 'shortcuts.newConversation'
  | 'shortcuts.newConversation.description'
  | 'shortcuts.newBot'
  | 'shortcuts.newBot.description'
  | 'shortcuts.toggleDrawer'
  | 'shortcuts.toggleDrawer.description'
  | 'shortcuts.filterBots'
  | 'shortcuts.filterBots.description'
  | 'shortcuts.send'
  | 'shortcuts.newline'
  | 'shortcuts.composerHint'
  | 'shortcuts.stop'
  | 'shortcuts.switchBots'
  | 'shortcuts.history'
  | 'shortcuts.openSettings'
  | 'shortcuts.closeLayer'
  | 'shortcuts.back'
  | 'shortcuts.forward'
  | 'shortcuts.expandSidebar'
  | 'shortcuts.collapseSidebar'
  | 'shortcuts.record'
  | 'shortcuts.recording'
  | 'shortcuts.recordingHelp'
  | 'shortcuts.conflict'
  | 'shortcuts.available'
  | 'shortcuts.loading'
  | 'shortcuts.conflictDetail'
  | 'shortcuts.reserved'
  | 'shortcuts.invalid'
  | 'shortcuts.saveFailed'
  | 'shortcuts.retry'
  | 'shortcuts.noMatches'
  | BotBusTranslationKey
  | PersistentWorkspaceKey
  | 'workspace.scheduleDetails'
  | GlobalBotTranslationKey
  | WorkPanelTranslationKey
  | RecoveryTranslationKey
  | SecurityConnectivityKey
  | RemoteAccessTranslationKey
  | TrayTranslationKey
  | ResourcesTranslationKey
  | SkillMarketTranslationKey
  | McpTranslationKey
  | FormsTranslationKey
  | 'interaction.selected'
  | 'interaction.waiting'
  | 'interaction.working'
  | 'capabilities.type'
  | 'capabilities.countUnknown'
  | 'capabilities.connectionNotReady'
  | 'capabilities.noDescription'
  | 'app.newTask'
  | 'searchChats.open'
  | 'searchChats.placeholder'
  | 'searchChats.section.chats'
  | 'searchChats.section.suggested'
  | 'searchChats.workspace.current'
  | 'searchChats.workspace.unassigned'
  | 'searchChats.empty'
  | 'searchChats.untitled'
  | 'app.search'
  | 'app.plugins'
  | 'app.agents'
  | 'app.automations'
  | 'app.pinned'
  | 'app.projects'
  | 'app.settings'
  | 'app.run'
  | 'app.open'
  | 'app.workspaceFallback'
  | 'account.personal'
  | 'account.usageRemaining'
  | 'developer.title'
  | 'developer.subtitle'
  | 'developer.currentMode'
  | 'developer.enable'
  | 'developer.cloudMode'
  | 'developer.gatewayUrl'
  | 'developer.streamUrl'
  | 'developer.runtimeGatewayUrl'
  | 'developer.auth'
  | 'developer.bucEnv'
  | 'developer.lastRequest'
  | 'developer.probe'
  | 'developer.apply'
  | 'developer.reset'
  | 'developer.saving'
  | 'developer.probing'
  | 'developer.loadFailed'
  | 'developer.saveFailed'
  | 'developer.probeFailed'
  | 'developer.ipcUnavailable'
  | "projectAgent.chat.taskFallback"
  | "projectAgent.chat.inputTooLong"
  | "projectAgent.background.title"
  | "projectAgent.background.device"
  | "projectAgent.background.close"
  | "projectAgent.background.readFailed"
  | "projectAgent.background.previous"
  | "projectAgent.background.retry"
  | "projectAgent.background.loading"
  | "projectAgent.background.unavailable"
  | "projectAgent.background.empty"
  | "projectAgent.background.history"
  | "projectAgent.background.more"
  | "projectAgent.background.refresh"
  | "projectAgent.settings.quietStart"
  | "projectAgent.settings.quietEnd"
  | "projectAgent.settings.hour"
  | "projectAgent.settings.minute"
  | 'projectAgent.host.title'
  | 'projectAgent.host.hint'
  | 'projectAgent.host.action'
  | 'projectAgent.host.requested'
  | 'projectAgent.host.ready'
  | 'projectAgent.host.failed'
  | 'projectAgent.host.notOwnerAction'
  | 'developer.diagnostics.saved'
  | 'developer.diagnostics.cancelled'
  | 'developer.diagnostics.failed'
  | 'projectAgent.list.brand'
  | 'projectAgent.list.newBot'
  | 'projectAgent.list.searchPlaceholder'
  | 'projectAgent.attention.title'
  | 'projectAgent.attention.subtitle'
  | 'projectAgent.attention.close'
  | 'projectAgent.attention.failed'
  | 'projectAgent.attention.retry'
  | 'projectAgent.attention.empty'
  | 'projectAgent.attention.emptyHint'
  | 'projectAgent.attention.question'
  | 'projectAgent.attention.approval'
  | 'projectAgent.attention.confirmation'
  | 'projectAgent.attention.openSource'
  | 'projectAgent.attention.closed'
  | 'projectAgent.list.needsYou'
  | 'projectAgent.list.empty'
  | 'projectAgent.list.emptyHint'
  | 'projectAgent.list.emptyNeedsYou'
  | 'projectAgent.list.emptySearch'
  | 'projectAgent.list.me'
  | 'projectAgent.list.automations'
  | 'projectAgent.list.capabilities'
  | 'projectAgent.list.history'
  | 'projectAgent.history.hint'
  | 'projectAgent.history.search'
  | 'projectAgent.history.clear'
  | 'projectAgent.history.loading'
  | 'projectAgent.history.unavailable'
  | 'projectAgent.history.retry'
  | 'projectAgent.history.noMatch'
  | 'projectAgent.history.untitled'
  | 'projectAgent.history.group.today'
  | 'projectAgent.history.group.yesterday'
  | 'projectAgent.history.group.week'
  | 'projectAgent.history.group.earlier'
  | 'projectAgent.history.group.other'
  | 'projectAgent.history.more'
  | 'projectAgent.history.count'
  | 'projectAgent.history.back'
  | 'projectAgent.history.loadingPreview'
  | 'projectAgent.history.previewUnavailable'
  | 'projectAgent.history.noPreview'
  | 'projectAgent.history.user'
  | 'projectAgent.history.assistant'
  | 'projectAgent.history.attachmentOnly'
  | 'projectAgent.history.continueFailed'
  | 'projectAgent.history.continueTargetUnavailable'
  | 'projectAgent.history.continueHostOffline'
  | 'projectAgent.history.continueBusy'
  | 'projectAgent.history.continueReadonly'
  | 'projectAgent.history.submitting'
  | 'projectAgent.onboarding.connectTitle'
  | 'projectAgent.onboarding.connectBody'
  | 'projectAgent.onboarding.connectAction'
  | 'projectAgent.onboarding.createTitle'
  | 'projectAgent.onboarding.createBody'
  | 'projectAgent.onboarding.createAction'
  | 'projectAgent.search.placeholder'
  | 'projectAgent.search.empty'
  | 'projectAgent.search.section.bots'
  | 'projectAgent.search.section.messages'
  | 'projectAgent.search.section.tasks'
  | 'projectAgent.search.section.memory'
  | 'projectAgent.list.loading'
  | 'projectAgent.list.unavailable'
  | 'projectAgent.list.loadFailed'
  | 'projectAgent.list.noPreview'
  | 'projectAgent.list.mainEmptyTitle'
  | 'projectAgent.list.mainEmptyBody'
  | 'projectAgent.list.recentBots'
  | 'projectAgent.list.openBot'
  | 'projectAgent.list.mainPlaceholder'
  | 'projectAgent.list.profile'
  | 'projectAgent.list.unread'
  | 'projectAgent.list.running'
  | 'projectAgent.list.needsYouBadge'
  | 'projectAgent.list.subtasks.awaiting'
  | 'projectAgent.list.subtasks.activeOne'
  | 'projectAgent.list.subtasks.active'
  | 'projectAgent.list.subtasks.header'
  | 'projectAgent.list.subtasks.ownerOne'
  | 'projectAgent.list.subtasks.owner'
  | 'projectAgent.list.subtasks.expand'
  | 'projectAgent.list.subtasks.collapse'
  | 'projectAgent.list.subtasks.close'
  | 'projectAgent.list.subtasks.summaryOne'
  | 'projectAgent.list.subtasks.summary'
  | 'projectAgent.list.newSheetTitle'
  | 'projectAgent.list.bindFolder'
  | 'projectAgent.list.bindFolderHint'
  | 'projectAgent.list.blankBot'
  | 'projectAgent.list.blankBotHint'
  | 'projectAgent.list.namePlaceholder'
  | 'projectAgent.list.nameInvalid'
  | 'projectAgent.list.nameWillUse'
  | 'projectAgent.list.create'
  | 'projectAgent.list.creating'
  | 'projectAgent.list.createFailed'
  | 'projectAgent.list.nameExhausted'
  | 'projectAgent.usageQuota.title'
  | 'projectAgent.usageQuota.period'
  | 'projectAgent.usageQuota.days30'
  | 'projectAgent.usageQuota.days7'
  | 'projectAgent.usageQuota.today'
  | 'projectAgent.usageQuota.overview'
  | 'projectAgent.usageQuota.overviewTitle'
  | 'projectAgent.usageQuota.limited'
  | 'projectAgent.usageQuota.quotaPending'
  | 'projectAgent.usageQuota.budgetEstimate'
  | 'projectAgent.usageQuota.budgetRemaining'
  | 'projectAgent.usageQuota.budgetSpend'
  | 'projectAgent.usageQuota.noBudget'
  | 'projectAgent.usageQuota.setBudget'
  | 'projectAgent.usageQuota.cacheRate'
  | 'projectAgent.usageQuota.cacheSummary'
  | 'projectAgent.usageQuota.noCacheData'
  | 'projectAgent.usageQuota.methodology'
  | 'projectAgent.usageQuota.diagnosticsHint'
  | 'projectAgent.usageQuota.missingPriceNote'
  | 'projectAgent.usageQuota.inspectDay'
  | 'projectAgent.usageQuota.engines'
  | 'projectAgent.usageQuota.peer'
  | 'projectAgent.usageQuota.vendor'
  | 'projectAgent.usageQuota.peerTitle'
  | 'projectAgent.usageQuota.cliTitle'
  | 'projectAgent.usageQuota.vendorTitle'
  | 'projectAgent.usageQuota.logsOff'
  | 'projectAgent.usageQuota.logsTitle'
  | 'projectAgent.usageQuota.logsBeforePath'
  | 'projectAgent.usageQuota.logsAfterPath'
  | 'projectAgent.usageQuota.enableLogs'
  | 'projectAgent.usageQuota.saveFailed'
  | 'projectAgent.usageQuota.total'
  | 'projectAgent.usageQuota.totalsNote'
  | 'projectAgent.usageQuota.sessions'
  | 'projectAgent.usageQuota.settings'
  | 'projectAgent.usageQuota.refresh'
  | 'projectAgent.usageQuota.resetRemaining'
  | 'projectAgent.usageQuota.refreshing'
  | 'projectAgent.usageQuota.stale'
  | 'projectAgent.usageQuota.close'
  | 'projectAgent.usageQuota.unavailable'
  | 'projectAgent.usageQuota.monthly'
  | 'projectAgent.usageQuota.readingActivity'
  | 'projectAgent.usageQuota.observedEarlier'
  | 'projectAgent.usageQuota.channelFailures'
  | 'projectAgent.usageQuota.retryChannel'
  | 'projectAgent.usageQuota.directoryFailed'
  | 'projectAgent.usageQuota.status.ok'
  | 'projectAgent.usageQuota.status.unsupported'
  | 'projectAgent.usageQuota.status.auth_expired'
  | 'projectAgent.usageQuota.status.oauth_refresh_pending'
  | 'projectAgent.usageQuota.status.timeout'
  | 'projectAgent.usageQuota.status.lock_busy'
  | 'projectAgent.usageQuota.status.network_error'
  | 'projectAgent.usageQuota.status.identity_changed'
  | 'projectAgent.usageQuota.status.rate_limited'
  | 'projectAgent.usageQuota.interruptions'
  | 'projectAgent.usageQuota.budget'
  | 'projectAgent.usageQuota.balance'
  | 'projectAgent.usageQuota.spend'
  | 'projectAgent.usageQuota.window'
  | 'projectAgent.usageQuota.weekly'
  | 'projectAgent.usageQuota.fiveHours'
  | 'projectAgent.usageQuota.session'
  | 'projectAgent.usageQuota.steady'
  | 'projectAgent.usageQuota.available'
  | 'projectAgent.usageQuota.fast'
  | 'projectAgent.usageQuota.low'
  | 'projectAgent.usageQuota.partial'
  | 'projectAgent.usageQuota.cost'
  | 'projectAgent.usageQuota.currency'
  | 'projectAgent.usageQuota.catalog'
  | 'projectAgent.usageQuota.subscriptionNote'
  | 'projectAgent.usageQuota.subscriptionTotal'
  | 'projectAgent.usageQuota.subscriptionEquivalent'
  | 'projectAgent.usageQuota.apiActual'
  | 'projectAgent.usageQuota.metric'
  | 'projectAgent.usageQuota.activity'
  | 'projectAgent.usageQuota.noActivity'
  | 'projectAgent.usageQuota.noDailyCost'
  | 'projectAgent.usageQuota.unknownPrice'
  | 'projectAgent.usageQuota.dayTotal'
  | 'projectAgent.usageQuota.localOnly'
  | 'projectAgent.usageQuota.channelOverview'
  | 'projectAgent.usageQuota.channelHint'
  | 'projectAgent.usageQuota.channelSection'
  | 'projectAgent.usageQuota.backOverview'
  | 'projectAgent.usageQuota.effectiveAvailability'
  | 'projectAgent.usageQuota.availableBalance'
  | 'projectAgent.usageQuota.remainingBudget'
  | 'projectAgent.usageQuota.summaryLimited'
  | 'projectAgent.usageQuota.summaryExhausted'
  | 'projectAgent.usageQuota.summaryTight'
  | 'projectAgent.usageQuota.summaryHealthyWindows'
  | 'projectAgent.usageQuota.summaryFullWindows'
  | 'projectAgent.usageQuota.summaryHealthyPools'
  | 'projectAgent.usageQuota.summaryBalance'
  | 'projectAgent.usageQuota.summaryBudgetHealthy'
  | 'projectAgent.usageQuota.moreWindows'
  | 'projectAgent.usageQuota.noChannelLedger'
  | 'projectAgent.usageQuota.noChannelLedgerHint'
  | 'projectAgent.usageQuota.offlineHint'
  | 'projectAgent.usageQuota.checkAgain'
  | 'projectAgent.usageQuota.checkingAgain'
  | 'projectAgent.usageQuota.localEngines'
  | 'projectAgent.usageQuota.drillHint'
  | 'projectAgent.usageQuota.loadingQuotas'
  | 'projectAgent.usageQuota.emptyQuotas'
  | 'projectAgent.usageQuota.balanceMark'
  | 'projectAgent.usageQuota.budgetMark'
  | 'projectAgent.usageQuota.dailyWindow'
  | 'projectAgent.list.columnResize'
  | 'projectAgent.list.backToBots'
  | 'projectAgent.list.close'
  | 'projectAgent.quiet.handled'
  | 'projectAgent.quiet.worked'
  | 'projectAgent.quiet.commands'
  | 'projectAgent.quiet.checks'
  | 'projectAgent.quiet.updates'
  | 'projectAgent.quiet.middle'
  | 'projectAgent.quiet.waitFailed'
  | 'projectAgent.quiet.waiting'
  | 'projectAgent.quiet.until'
  | 'projectAgent.quiet.back'
  | 'projectAgent.quiet.close'
  | 'projectAgent.quiet.missing'
  | 'projectAgent.quiet.failed'
  | 'projectAgent.quiet.github'
  | 'projectAgent.quiet.created'
  | 'projectAgent.quiet.deadline'
  | 'projectAgent.quiet.triggerMail'
  | 'projectAgent.quiet.triggerReport'
  | 'projectAgent.quiet.triggerWait'
  | 'projectAgent.quiet.triggerRoutine'
  | 'projectAgent.quiet.triggerCoordination'
  | 'projectAgent.quiet.triggerUser'
  | 'projectAgent.quiet.waitType'
  | 'projectAgent.quiet.workflow'
  | 'projectAgent.quiet.pullRequest'
  | 'projectAgent.quiet.timer'
  | 'projectAgent.quiet.webhook'
  | 'projectAgent.quiet.process'
  | 'projectAgent.quiet.received'
  | 'projectAgent.quiet.confirmed'
  | 'projectAgent.quiet.pendingMail'
  | 'projectAgent.quiet.complete'
  | 'projectAgent.quiet.failure'
  | 'projectAgent.quiet.pending'
  | 'projectAgent.quiet.inProgress'
  | 'projectAgent.quiet.waitingTask'
  | 'projectAgent.quiet.delivered'
  | 'projectAgent.quiet.unknown'
  | 'projectAgent.quiet.activity'
  | 'projectAgent.quiet.trigger'
  | 'projectAgent.quiet.tools'
  | 'projectAgent.quiet.task'
  | 'projectAgent.quiet.trace'
  | 'projectAgent.quiet.correlation'
  | 'projectAgent.quiet.status'
  | 'projectAgent.quiet.fired'
  | 'projectAgent.quiet.expired'
  | 'projectAgent.quiet.cancelled'
  | 'projectAgent.chat.empty'
  | 'projectAgent.chat.loading'
  | 'projectAgent.chat.loadFailed'
  | 'projectAgent.handoff.mismatch'
  | 'projectAgent.handoff.occupied'
  | 'projectAgent.handoff.missing'
  | 'projectAgent.handoff.landed'
  | 'projectAgent.handoff.remoteMissing'
  | 'projectAgent.handoff.pushFailed'
  | 'projectAgent.handoff.unsaved'
  | 'projectAgent.handoff.occupiedClean'
  | 'projectAgent.handoff.merge_to_base_branch'
  | 'projectAgent.handoff.publish_branch_for_pr'
  | 'projectAgent.handoff.mark_already_landed'
  | 'projectAgent.handoff.clean'
  | 'projectAgent.handoff.publishedClean'
  | 'projectAgent.handoff.externalClean'
  | 'projectAgent.handoff.externalClose'
  | 'projectAgent.handoff.published_branch'
  | 'projectAgent.handoff.closed_external'
  | 'projectAgent.handoff.already_landed'
  | 'projectAgent.handoff.landedElsewhere'
  | 'projectAgent.handoff.delivered'
  | 'projectAgent.handoff.repairing'
  | 'projectAgent.handoff.discarded'
  | 'projectAgent.handoff.failure'
  | 'projectAgent.handoff.current'
  | 'projectAgent.handoff.different'
  | 'projectAgent.handoff.summary'
  | 'projectAgent.handoff.overflow'
  | 'projectAgent.handoff.open'
  | 'projectAgent.handoff.copy'
  | 'projectAgent.handoff.copied'
  | 'projectAgent.handoff.ancestor'
  | 'projectAgent.handoff.equivalent'
  | 'projectAgent.handoff.cleaned'
  | 'projectAgent.handoff.retained'
  | 'projectAgent.handoff.published'
  | 'projectAgent.handoff.landedOn'
  | 'projectAgent.handoff.ready'
  | 'projectAgent.handoff.paused'
  | 'projectAgent.handoff.conflict'
  | 'projectAgent.handoff.target'
  | 'projectAgent.handoff.base'
  | 'projectAgent.handoff.unknownTarget'
  | 'projectAgent.handoff.merge_now'
  | 'projectAgent.handoff.defer'
  | 'projectAgent.handoff.later'
  | 'projectAgent.handoff.recheck_target'
  | 'projectAgent.handoff.resolve_conflict_in_task'
  | 'projectAgent.handoff.ask_lead_bot'
  | 'projectAgent.handoff.leadBotDrafted'
  | 'projectAgent.handoff.handle_manually'
  | 'projectAgent.handoff.discard_changes'
  | 'projectAgent.handoff.confirm'
  | 'projectAgent.handoff.discard'
  | 'projectAgent.handoff.view'
  | 'projectAgent.handoff.dirty'
  | 'projectAgent.handoff.counts'
  | 'projectAgent.handoff.operation'
  | 'projectAgent.handoff.both'
  | 'projectAgent.handoff.files'
  | 'projectAgent.handoff.filesForBranch'
  | 'projectAgent.handoff.unknownFiles'
  | 'projectAgent.handoff.unknownFilesForBranch'
  | 'projectAgent.handoff.more'
  | 'projectAgent.handoff.changed'
  | 'projectAgent.handoff.stale'
  | 'projectAgent.handoff.matterClosed'
  | 'projectAgent.handoff.reconciling'
  | 'projectAgent.handoff.running'
  | 'projectAgent.handoff.worktreeMismatch'
  | 'projectAgent.handoff.cleanupFailed'
  | 'projectAgent.handoff.leaseRequired'
  | 'projectAgent.handoff.worktree'
  | 'projectAgent.handoff.evidence'
  | 'projectAgent.handoff.securityCheck'
  | 'projectAgent.handoff.failed'
  | 'projectAgent.handoff.unknown'
  | 'projectAgent.handoff.unavailable'
  | 'projectAgent.chat.cardsUnavailable'
  | 'projectAgent.chat.recoveryDiagnostics'
  | 'projectAgent.chat.recoveryBlocked'
  | 'projectAgent.chat.recoveryReconcile'
  | 'projectAgent.chat.recoveryConflict'
  | 'projectAgent.chat.refreshFailed'
  | 'projectAgent.chat.thinking'
  | 'projectAgent.chat.waiting'
  | 'projectAgent.chat.generating'
  | 'projectAgent.chat.reply.reconnecting'
  | 'projectAgent.chat.reply.unconfirmed'
  | 'projectAgent.chat.reply.interrupted'
  | 'projectAgent.chat.reply.synchronizing'
  | 'projectAgent.chat.reply.received'
  | 'projectAgent.chat.reply.waitingModel'
  | 'projectAgent.chat.recoveryReasoning'
  | 'projectAgent.chat.reply.refresh'
  | 'projectAgent.chat.reply.related'
  | 'projectAgent.chat.reply.relatedTurn'
  | 'projectAgent.chat.reply.deliveryIssue'
  | 'projectAgent.chat.activity.preparing'
  | 'projectAgent.chat.activity.thinking'
  | 'projectAgent.chat.activity.thinkingWithOneStep'
  | 'projectAgent.chat.activity.thinkingWithSteps'
  | 'projectAgent.chat.activity.responding'
  | 'projectAgent.chat.activity.settling'
  | 'projectAgent.chat.activity.advancing'
  | 'projectAgent.chat.activity.prepareRead'
  | 'projectAgent.chat.activity.readFile'
  | 'projectAgent.chat.activity.reading'
  | 'projectAgent.chat.activity.image'
  | 'projectAgent.chat.activity.command'
  | 'projectAgent.chat.activity.search'
  | 'projectAgent.chat.activity.edit'
  | 'projectAgent.chat.activity.verification'
  | 'projectAgent.chat.activity.delegating'
  | 'projectAgent.chat.activity.waitingSessions'
  | 'projectAgent.chat.activity.work'
  | 'projectAgent.chat.activity.memory'
  | 'projectAgent.chat.activity.memoryUpdate'
  | 'projectAgent.chat.activity.directory'
  | 'projectAgent.chat.activity.git'
  | 'projectAgent.chat.activity.webSearch'
  | 'projectAgent.chat.activity.webFetch'
  | 'projectAgent.chat.toolLabel.read'
  | 'projectAgent.chat.toolLabel.search'
  | 'projectAgent.chat.toolLabel.webSearch'
  | 'projectAgent.chat.toolLabel.webFetch'
  | 'projectAgent.chat.toolLabel.edit'
  | 'projectAgent.chat.toolLabel.command'
  | 'projectAgent.chat.toolRunning'
  | 'projectAgent.chat.toolDone'
  | 'projectAgent.chat.toolFailed'
  | 'projectAgent.chat.stop'
  | 'projectAgent.chat.stopHint'
  | 'projectAgent.chat.stopping'
  | 'projectAgent.chat.stopped'
  | 'projectAgent.chat.stoppedWithRetry'
  | 'projectAgent.chat.stoppedReply'
  | 'projectAgent.chat.stopFailed'
  | 'projectAgent.chat.latest'
  | 'projectAgent.chat.restoringReading'
  | 'projectAgent.chat.readingUnavailable'
  | 'projectAgent.chat.restoreReading'
  | 'projectAgent.chat.received'
  | 'projectAgent.chat.receivedWaiting'
  | 'projectAgent.delivery.takeover'
  | 'projectAgent.delivery.terminal'
  | 'projectAgent.delivery.otherHost'
  | 'projectAgent.delivery.model'
  | 'projectAgent.delivery.blocked'
  | 'projectAgent.delivery.executionFailed'
  | 'projectAgent.delivery.commitFailed'
  | 'projectAgent.delivery.queueCorrupt'
  | 'projectAgent.delivery.storeBusy'
  | 'projectAgent.delivery.runtimeDisconnected'
  | 'projectAgent.delivery.runtimeAuthRequired'
  | 'projectAgent.delivery.runtimeUsageLimit'
  | 'projectAgent.delivery.runtimeRateLimited'
  | 'projectAgent.delivery.configLockBusy'
  | 'projectAgent.delivery.accountDbBusy'
  | 'projectAgent.delivery.accountVersionChanged'
  | 'projectAgent.delivery.accountUnavailable'
  | 'projectAgent.delivery.openModelSettings'
  | 'projectAgent.delivery.exportDiagnostics'
  | 'projectAgent.delivery.actionFailed'
  | 'projectAgent.delivery.queueUnavailable'
  | 'projectAgent.delivery.truncated'
  | 'projectAgent.chat.loadOlder'
  | 'projectAgent.chat.loadingOlder'
  | 'projectAgent.chat.olderFailed'
  | 'projectAgent.chat.sending'
  | 'projectAgent.chat.failed'
  | 'projectAgent.chat.retry'
  | 'projectAgent.chat.continueRetry'
  | 'projectAgent.chat.recoveryScheduled'
  | 'projectAgent.chat.agent.open'
  | 'projectAgent.chat.agent.queued'
  | 'projectAgent.chat.agent.started'
  | 'projectAgent.chat.agent.update'
  | 'projectAgent.chat.agent.question'
  | 'projectAgent.chat.agent.answer'
  | 'projectAgent.chat.agent.reported'
  | 'projectAgent.chat.agent.verified'
  | 'projectAgent.chat.agent.verifying'
  | 'projectAgent.chat.agent.verificationProgress'
  | 'projectAgent.chat.agent.ended'
  | 'projectAgent.chat.agent.cancelled'
  | 'projectAgent.chat.agent.blocked'
  | 'projectAgent.chat.recoveryContinuing'
  | 'projectAgent.chat.recoveryExhausted'
  | 'projectAgent.chat.recoveryAuthentication'
  | 'projectAgent.chat.recoveryConfiguration'
  | 'projectAgent.chat.recoveryInvalidRequest'
  | 'projectAgent.chat.recoveryPermission'
  | 'projectAgent.chat.recoveryUnknownOutcome'
  | 'projectAgent.chat.recoveryHistory'
  | 'projectAgent.chat.recoveryEarlierReply'
  | 'projectAgent.chat.recoveryCancelled'
  | 'projectAgent.chat.recoveryPaused'
  | 'projectAgent.chat.childWorkContinues'
  | 'projectAgent.chat.recoveryAttemptFailed'
  | 'projectAgent.chat.recoveryEmptyResponse'
  | 'projectAgent.chat.acpPermissionInterrupted'
  | 'projectAgent.chat.acpManagedWorktreeDenied'
  | 'projectAgent.chat.acpManagedWorktreeDetail'
  | 'projectAgent.chat.acpReadOnlyDetail'
  | 'projectAgent.chat.acpProtectedTargetDetail'
  | 'projectAgent.chat.acpProtectedPayloadDetail'
  | 'projectAgent.chat.acpProtectedCommandDetail'
  | 'projectAgent.chat.acpRuntimePolicyDetail'
  | 'projectAgent.chat.acpApprovalDeniedDetail'
  | 'projectAgent.chat.acpDeniedTool'
  | 'projectAgent.chat.acpDeniedTarget'
  | 'projectAgent.chat.acpTargetWorkspaceFile'
  | 'projectAgent.chat.acpTargetOutsideWorkspace'
  | 'projectAgent.chat.acpTargetProtectedPath'
  | 'projectAgent.chat.acpTargetManagedWorktree'
  | 'projectAgent.chat.acpTargetGitMetadata'
  | 'projectAgent.chat.acpTargetCredentialPayload'
  | 'projectAgent.chat.acpTargetCommand'
  | 'projectAgent.chat.acpTargetRuntimePolicy'
  | 'projectAgent.chat.acpEmptyReply'
  | 'projectAgent.chat.acpTurnIncomplete'
  | 'projectAgent.chat.codexTurnFailed'
  | 'projectAgent.chat.claudeTurnFailed'
  | 'projectAgent.chat.runtimeSessionMissing'
  | 'projectAgent.chat.runtimeAuthorityChanged'
  | 'projectAgent.chat.runtimeAuthRequired'
  | 'projectAgent.chat.runtimeUsageLimit'
  | 'projectAgent.chat.runtimeRateLimited'
  | 'projectAgent.chat.continuityUnavailable'
  | 'projectAgent.chat.timeoutResume'
  | 'projectAgent.chat.timeoutNew'
  | 'projectAgent.chat.timeoutWrite'
  | 'projectAgent.chat.timeoutResponse'
  | 'projectAgent.chat.timeoutUnknown'
  | 'projectAgent.chat.runtimeTurnTimeout'
  | 'projectAgent.chat.runtimeTransportUnavailable'
  | 'projectAgent.chat.runtimeModelUnavailable'
  | 'projectAgent.chat.cardActionRevisionConflict'
  | 'projectAgent.chat.cardActionApprovalStale'
  | 'projectAgent.chat.cardActionApprovalNotLive'
  | 'projectAgent.chat.cardActionPersistentRuleNotAllowed'
  | 'projectAgent.chat.cardActionRetryInFlight'
  | 'projectAgent.chat.cardActionBrowserUploadRequired'
  | 'projectAgent.chat.recoveryModelChanged'
  | 'projectAgent.chat.recoveryEnded'
  | 'projectAgent.chat.recoveryStale'
  | 'projectAgent.chat.recoveryMissingCheckpoint'
  | 'projectAgent.chat.unavailable'
  | 'projectAgent.chat.noProgress'
  | 'projectAgent.chat.budgetExhausted'
  | 'projectAgent.chat.budgetUsageUnknown'
  | 'projectAgent.chat.budgetRequests'
  | 'projectAgent.chat.budgetTools'
  | 'projectAgent.chat.budgetTokens'
  | 'projectAgent.chat.budgetCost'
  | 'projectAgent.chat.budgetReady'
  | 'projectAgent.chat.budgetReserved'
  | 'projectAgent.chat.budgetAvailable'
  | 'projectAgent.chat.recoveryLegacyLimit'
  | 'projectAgent.chat.budgetSourceSettings'
  | 'projectAgent.chat.budgetSourceStored'
  | 'projectAgent.chat.budgetUnconfirmed'
  | 'projectAgent.chat.budgetCostUnknown'
  | 'projectAgent.chat.budgetTokensUnknown'
  | 'projectAgent.chat.context.error'
  | 'projectAgent.chat.replied'
  | 'projectAgent.chat.disposition.answered'
  | 'projectAgent.chat.disposition.merged'
  | 'projectAgent.chat.disposition.stopped'
  | 'projectAgent.chat.disposition.superseded'
  | 'projectAgent.chat.disposition.parallel'
  | 'projectAgent.chat.disposition.queued'
  | 'projectAgent.chat.disposition.outOfScope'
  | 'projectAgent.chat.quote'
  | 'projectAgent.chat.replyingTo'
  | 'projectAgent.chat.copyContent'
  | 'projectAgent.chat.copied'
  | 'projectAgent.chat.copyFailed'
  | 'projectAgent.chat.quoteReply'
  | 'projectAgent.chat.replyThread.replied'
  | 'projectAgent.chat.replyThread.countOne'
  | 'projectAgent.chat.replyThread.countMany'
  | 'projectAgent.chat.replyThread.previewQuote'
  | 'projectAgent.chat.replyThread.imageFallback'
  | 'projectAgent.chat.replyThread.attachmentFallback'
  | 'projectAgent.chat.replyThread.view'
  | 'projectAgent.chat.replyThread.barLabel'
  | 'projectAgent.chat.replyThread.drawerTitle'
  | 'projectAgent.chat.replyThread.filterLabel'
  | 'projectAgent.chat.replyThread.filterPaired'
  | 'projectAgent.chat.replyThread.filterUserOnly'
  | 'projectAgent.chat.replyThread.originMeta'
  | 'projectAgent.chat.replyThread.originLabel'
  | 'projectAgent.chat.replyThread.jumpOrigin'
  | 'projectAgent.chat.replyThread.expandOrigin'
  | 'projectAgent.chat.replyThread.collapseOrigin'
  | 'projectAgent.chat.replyThread.divider'
  | 'projectAgent.chat.replyThread.quoteOrdinal'
  | 'projectAgent.chat.replyThread.jump'
  | 'projectAgent.chat.replyThread.botFollowup'
  | 'projectAgent.chat.replyThread.loadedOnlyHint'
  | 'projectAgent.chat.replyThread.loadOlder'
  | 'projectAgent.chat.replyThread.empty'
  | 'projectAgent.chat.replyThread.unavailable'
  | 'projectAgent.chat.replyThread.placeholder'
  | 'projectAgent.chat.replyThread.send'
  | 'projectAgent.chat.replyThread.composerNote'
  | 'projectAgent.chat.replyThread.sendFailed'
  | 'projectAgent.chat.replyThread.imagesCount'
  | 'projectAgent.chat.replyThread.attachmentsCount'
  | 'projectAgent.chat.detailsShort'
  | 'projectAgent.chat.quoteRemove'
  | 'projectAgent.chat.protocolLeakFallback'
  | 'projectAgent.chat.placeholder'
  | 'projectAgent.chat.readOnlyHistory'
  | 'projectAgent.chat.attach'
  | 'projectAgent.chat.previewAttachment'
  | 'projectAgent.chat.removeAttachment'
  | 'projectAgent.chat.attachmentMetadataOnly'
  | 'projectAgent.chat.readingAttachments'
  | 'projectAgent.chat.dropAttachments'
  | 'projectAgent.chat.send'
  | 'projectAgent.chat.hint'
  | 'projectAgent.chat.source'
  | 'projectAgent.chat.evidenceMore'
  | 'projectAgent.chat.evidenceCollapse'
  | 'projectAgent.chat.evidence'
  | 'projectAgent.chat.process'
  | 'projectAgent.chat.chooseAnswer'
  | 'projectAgent.chat.you'
  | 'projectAgent.process.reply'
  | 'projectAgent.process.heading'
  | 'projectAgent.trace.running'
  | 'projectAgent.trace.issues'
  | 'projectAgent.trace.issuesCount'
  | 'projectAgent.trace.steps'
  | 'projectAgent.trace.contextUsage'
  | 'projectAgent.trace.expand'
  | 'projectAgent.trace.wide'
  | 'projectAgent.trace.wideTitle'
  | 'projectAgent.trace.closeWide'
  | 'projectAgent.trace.facts'
  | 'projectAgent.trace.all'
  | 'projectAgent.trace.failed'
  | 'projectAgent.trace.commands'
  | 'projectAgent.trace.thoughts'
  | 'projectAgent.trace.search'
  | 'projectAgent.trace.view'
  | 'projectAgent.trace.summary'
  | 'projectAgent.trace.full'
  | 'projectAgent.trace.partYielded'
  | 'projectAgent.trace.partRetry'
  | 'projectAgent.trace.partContinued'
  | 'projectAgent.trace.loadEarlier'
  | 'projectAgent.trace.burst'
  | 'projectAgent.trace.empty'
  | 'projectAgent.trace.noSteps'
  | 'projectAgent.trace.model'
  | 'projectAgent.trace.tool'
  | 'projectAgent.trace.modelRequest'
  | 'projectAgent.trace.timing'
  | 'projectAgent.trace.unmeasured'
  | 'projectAgent.trace.insight'
  | 'projectAgent.trace.modelUnknown'
  | 'projectAgent.trace.engineEventTiming'
  | 'projectAgent.trace.partialTiming'
  | 'projectAgent.trace.error'
  | 'projectAgent.trace.matches'
  | 'projectAgent.trace.open'
  | 'projectAgent.trace.runningCommand'
  | 'projectAgent.trace.runningTool'
  | 'projectAgent.process.steps'
  | 'projectAgent.process.sessions'
  | 'projectAgent.process.session'
  | 'projectAgent.process.start'
  | 'projectAgent.process.resume'
  | 'projectAgent.process.cancel'
  | 'projectAgent.process.update'
  | 'projectAgent.process.verification'
  | 'projectAgent.process.memory'
  | 'projectAgent.process.objective'
  | 'projectAgent.process.tool'
  | 'projectAgent.process.runningTitle'
  | 'projectAgent.process.preparingTitle'
  | 'projectAgent.process.organizing'
  | 'projectAgent.process.preparingReply'
  | 'projectAgent.process.preparing'
  | 'projectAgent.process.running'
  | 'projectAgent.process.stopped'
  | 'projectAgent.process.awaitingContent'
  | 'projectAgent.process.receiving'
  | 'projectAgent.process.preparingNote'
  | 'projectAgent.process.runningNote'
  | 'projectAgent.process.parameters'
  | 'projectAgent.process.output'
  | 'projectAgent.process.truncated'
  | 'projectAgent.process.redacted'
  | 'projectAgent.process.previewLimit'
  | 'projectAgent.process.seconds'
  | 'projectAgent.process.lessThanSecond'
  | 'projectAgent.process.minutes'
  | 'projectAgent.process.hours'
  | 'projectAgent.taskTiming.spawned'
  | 'projectAgent.taskTiming.started'
  | 'projectAgent.taskTiming.ended'
  | 'projectAgent.taskTiming.queuedFor'
  | 'projectAgent.process.done'
  | 'projectAgent.process.failed'
  | 'projectAgent.process.cancelled'
  | 'projectAgent.process.noOutput'
  | 'projectAgent.process.suppressed'
  | 'projectAgent.process.unknown'
  | 'projectAgent.process.sent'
  | 'projectAgent.process.count'
  | 'projectAgent.process.technical'
  | 'projectAgent.process.input'
  | 'projectAgent.process.result'
  | 'projectAgent.process.empty'
  | 'projectAgent.chat.openProcess'
  | 'projectAgent.chat.memoryAutoInjected'
  | 'projectAgent.chat.memoryUserCorrected'
  | 'projectAgent.chat.memoryUsed'
  | 'projectAgent.chat.memoryLearned'
  | 'projectAgent.chat.digest'
  | 'projectAgent.chat.today'
  | 'projectAgent.chat.earlierDay'
  | 'projectAgent.chat.replyTo'
  | 'projectAgent.chat.sessionState.stopping'
  | 'projectAgent.chat.sessionState.awaiting_outcome'
  | 'projectAgent.task.coordination.heading'
  | 'projectAgent.task.coordination.replacement'
  | 'projectAgent.task.coordination.prior'
  | 'projectAgent.task.coordination.applied'
  | 'projectAgent.task.coordination.executionQueued'
  | 'projectAgent.task.coordination.executionObserved'
  | 'projectAgent.task.coordination.pending'
  | 'projectAgent.task.coordination.unknown'
  | 'projectAgent.task.coordination.withdrawnUnknown'
  | 'projectAgent.task.coordination.blocked'
  | 'projectAgent.task.coordination.handoff'
  | 'projectAgent.chat.sessionState.paused'
  | 'projectAgent.chat.sessionState.blocked'
  | 'projectAgent.chat.sessionState.queued'
  | 'projectAgent.chat.sessionState.starting'
  | 'projectAgent.chat.work.heading'
  | 'projectAgent.chat.work.more'
  | 'projectAgent.chat.work.related'
  | 'projectAgent.chat.work.reportedState'
  | 'projectAgent.chat.work.unavailable'
  | 'projectAgent.chat.work.unavailableHint'
  | 'projectAgent.chat.work.waiting'
  | 'projectAgent.chat.work.awaitingReport'
  | 'projectAgent.chat.work.reported'
  | 'projectAgent.chat.work.awaitingReportCount'
  | 'projectAgent.chat.work.verifyingCount'
  | 'projectAgent.chat.work.verificationFailed'
  | 'projectAgent.chat.work.resultReady'
  | 'projectAgent.chat.work.handoff'
  | 'projectAgent.chat.work.verifyingHint'
  | 'projectAgent.chat.work.open'
  | 'projectAgent.matter.viewExecutionTrace'
  | 'projectAgent.task.cancel'
  | 'projectAgent.task.cancelling'
  | 'projectAgent.task.cancelFailed'
  | 'projectAgent.task.stopping'
  | 'projectAgent.task.withdraw'
  | 'projectAgent.task.withdrawTitle'
  | 'projectAgent.task.withdrawing'
  | 'projectAgent.task.withdrawConfirm'
  | 'projectAgent.task.keep'
  | 'projectAgent.task.withdrawFailed'
  | 'projectAgent.chat.work.background'
  | 'projectAgent.chat.context.basis'
  | 'projectAgent.chat.originalMessage'
  | 'projectAgent.chat.viewOriginal'
  | 'projectAgent.chat.context.details'
  | 'projectAgent.chat.context.title'
  | 'projectAgent.chat.context.back'
  | 'projectAgent.chat.context.unavailable'
  | 'projectAgent.chat.context.memoryUnavailable'
  | 'projectAgent.drawer.inspectBack'
  | 'projectAgent.drawer.evidenceUnavailable'
  | 'projectAgent.evidence.title'
  | 'projectAgent.evidence.record'
  | 'projectAgent.evidence.listHelp'
  | 'projectAgent.evidence.historical'
  | 'projectAgent.evidence.bodyMissing'
  | 'projectAgent.evidence.notFound'
  | 'projectAgent.evidence.readFailed'
  | 'projectAgent.evidence.cannotVerify'
  | 'projectAgent.evidence.tryLater'
  | 'projectAgent.evidence.emptyOutput'
  | 'projectAgent.drawer.botDescription'
  | 'projectAgent.drawer.acceptance.confirm'
  | 'projectAgent.drawer.memory.details'
  | 'projectAgent.chat.sessionState.running'
  | 'projectAgent.chat.sessionState.runningAwaitingOutput'
  | 'projectAgent.chat.sessionState.waiting_user'
  | 'projectAgent.chat.sessionState.waiting_agent'
  | 'projectAgent.chat.sessionState.verifying'
  | 'projectAgent.chat.sessionState.result_ready'
  | 'projectAgent.chat.sessionState.accepted'
  | 'projectAgent.chat.sessionState.failed'
  | 'projectAgent.chat.sessionState.cancelled'
  | 'projectAgent.chat.sessionState.superseded'
  | 'projectAgent.chat.verdict.passed'
  | 'projectAgent.chat.verdict.failed'
  | 'projectAgent.chat.verdict.partial'
  | 'projectAgent.chat.verdict.unverifiable'
  | 'projectAgent.chat.surfacingLabel'
  | 'projectAgent.chat.surfacing.interrupt'
  | 'projectAgent.chat.surfacing.message'
  | 'projectAgent.chat.surfacing.digest'
  | 'projectAgent.chat.surfacing.silent'
  | 'projectAgent.chat.approve'
  | 'projectAgent.chat.approvePlan'
  | 'projectAgent.chat.planApprovalPending'
  | 'projectAgent.chat.allowOnce'
  | 'projectAgent.direct.readFile'
  | 'projectAgent.direct.writeFile'
  | 'projectAgent.direct.editFile'
  | 'projectAgent.direct.listFiles'
  | 'projectAgent.direct.searchFiles'
  | 'projectAgent.direct.readResult'
  | 'projectAgent.direct.queryGit'
  | 'projectAgent.direct.runCommand'
  | 'projectAgent.direct.stopCommand'
  | 'projectAgent.direct.webFetch'
  | 'projectAgent.direct.webSearch'
  | 'projectAgent.direct.readSkill'
  | 'projectAgent.direct.runTool'
  | 'projectAgent.direct.awaitingApproval'
  | 'projectAgent.direct.allowOnce'
  | 'projectAgent.direct.noOsSandbox'
  | 'projectAgent.direct.hookAsk'
  | 'projectAgent.direct.askAccess'
  | 'projectAgent.direct.missingReview'
  | 'projectAgent.direct.onceOnlyReason'
  | 'projectAgent.direct.risk'
  | 'access.full_local_hint'
  | 'access.full_local_menu_hint'
  | 'projectAgent.direct.path'
  | 'projectAgent.direct.writePreview'
  | 'projectAgent.direct.editBefore'
  | 'projectAgent.direct.editAfter'
  | 'projectAgent.direct.command'
  | 'projectAgent.direct.directory'
  | 'projectAgent.direct.defaultDirectory'
  | 'projectAgent.direct.target'
  | 'projectAgent.direct.tool'
  | 'projectAgent.direct.showRaw'
  | 'projectAgent.direct.hideRaw'
  | 'projectAgent.direct.oneStep'
  | 'projectAgent.direct.steps'
  | 'projectAgent.direct.actionCount'
  | 'projectAgent.direct.duration'
  | 'projectAgent.direct.succeeded'
  | 'projectAgent.direct.legacyClaimBlocked'
  | 'projectAgent.direct.legacyClaimReview'
  | 'projectAgent.direct.legacyClaimRequested'
  | 'projectAgent.direct.legacyClaimReleased'
  | 'projectAgent.direct.legacyClaimUnavailable'
  | 'projectAgent.direct.failed'
  | 'projectAgent.direct.skipped'
  | 'projectAgent.chat.allowTask'
  | 'projectAgent.chat.allowImage'
  | 'projectAgent.chat.activity.permission'
  | 'projectAgent.process.awaiting_permission'
  | 'projectAgent.process.permissionTitle'
  | 'projectAgent.process.permissionNote'
  | 'projectAgent.process.image'
  | 'projectAgent.chat.cancelImageRead'
  | 'projectAgent.chat.imageWaitLimit'
  | 'projectAgent.chat.imageTimeout'
  | 'projectAgent.chat.imageCancelled'
  | 'projectAgent.chat.imageDenied'
  | 'projectAgent.chat.imageApproved'
  | 'projectAgent.chat.approvalReceipt.title'
  | 'projectAgent.chat.approvalReceipt.approved'
  | 'projectAgent.chat.approvalReceipt.denied'
  | 'projectAgent.chat.approvalReceipt.cancelled'
  | 'projectAgent.chat.approvalReceipt.expired'
  | 'projectAgent.chat.approvalReceipt.closed'
  | 'projectAgent.chat.imageUnavailable'
  | 'projectAgent.chat.imageReadNotice'
  | 'projectAgent.chat.approveContinue'
  | 'projectAgent.chat.reject'
  | 'projectAgent.chat.answer'
  | 'projectAgent.policy.planApproval'
  | 'projectAgent.policy.planApproval.never'
  | 'projectAgent.policy.planApproval.writes'
  | 'projectAgent.policy.planApproval.always'
  | 'projectAgent.policy.acceptance.auto'
  | 'projectAgent.policy.acceptance.confirm'
  | 'projectAgent.policy.models'
  | 'projectAgent.model.defaults'
  | 'projectAgent.model.botOnly'
  | 'projectAgent.model.nextReply'
  | 'projectAgent.model.replyLock'
  | 'projectAgent.model.runningReply'
  | 'projectAgent.model.unavailable'
  | 'projectAgent.model.select'
  | 'projectAgent.model.noEffort'
  | 'projectAgent.access.changed'
  | 'projectAgent.access.label'
  | 'projectAgent.access.scope'
  | 'projectAgent.access.loading'
  | 'projectAgent.access.failed'
  | 'projectAgent.access.retry'
  | 'projectAgent.model.saveFailed'
  | 'projectAgent.policy.modelsHint'
  | 'projectAgent.policy.inherit'
  | 'projectAgent.policy.autoPool'
  | 'projectAgent.policy.moreRoles'
  | 'projectAgent.policy.fewerRoles'
  | 'projectAgent.policy.scope'
  | 'projectAgent.policy.scope.all'
  | 'projectAgent.policy.scope.restricted'
  | 'projectAgent.policy.localOnly'
  | 'projectAgent.chat.confirmResult'
  | 'projectAgent.chat.confirmCompletion'
  | 'projectAgent.chat.reviewReport'
  | 'projectAgent.chat.completionHint'
  | 'projectAgent.chat.retryCompletion'
  | 'projectAgent.chat.completionRetryHint'
  | 'projectAgent.chat.resultChanged'
  | 'projectAgent.chat.acceptReadme'
  | 'projectAgent.chat.actionFailed'
  | 'projectAgent.chat.draftLoading'
  | 'projectAgent.chat.draftSaveFailed'
  | 'projectAgent.chat.draftConflict'
  | 'projectAgent.chat.inputUnconfirmed'
  | 'projectAgent.chat.retrySameInput'
  | 'projectAgent.chat.restoreToDraft'
  | 'projectAgent.chat.removePending'
  | 'projectAgent.chat.deletePending'
  | 'projectAgent.chat.confirmDiscardPending'
  | 'projectAgent.chat.cancelDiscardPending'
  | 'projectAgent.chat.discardUnconfirmedHint'
  | 'projectAgent.chat.restoreDraftOccupied'
  | 'projectAgent.chat.restoredUnconfirmedNotice'
  | 'projectAgent.composer.runtimeOverride.label'
  | 'projectAgent.composer.runtimeOverride.active'
  | 'projectAgent.composer.runtimeOverride.clear'
  | 'projectAgent.composer.runtimeOverride.checking'
  | 'projectAgent.composer.runtimeOverride.unavailable'
  | 'projectAgent.composer.runtimeOverride.refresh'
  | 'projectAgent.chat.restoredClosedQuestionNotice'
  | 'projectAgent.chat.inputRejected'
  | 'projectAgent.chat.inputRejectedQuestionClosed'
  | 'projectAgent.chat.inputRejectedResourceFeedback'
  | 'projectAgent.chat.inputRejectedTargetUnavailable'
  | 'projectAgent.chat.inputRejectedImageUnsupported'
  | 'projectAgent.chat.inputRejectedAttachmentMimeUnsupported'
  | 'projectAgent.chat.inputRejectedAttachmentTooLarge'
  | 'projectAgent.chat.inputRejectedAttachmentUnsupported'
  | 'projectAgent.chat.inputRejectedRuntimeUnavailable'
  | 'projectAgent.chat.inputRejectedReadonly'
  | 'projectAgent.chat.inputRejectedConflict'
  | 'projectAgent.chat.inputRejectedEmpty'
  | 'projectAgent.chat.inputRejectedTooLarge'
  | 'projectAgent.chat.inputRejectedAttachmentInvalid'
  | 'projectAgent.chat.inputRejectedMatterUnavailable'
  | 'projectAgent.chat.inputRejectedBrowserSelection'
  | 'projectAgent.chat.composerImageUnsupportedHint'
  | 'projectAgent.chat.inputDeliveryIssue'
  | 'projectAgent.chat.planDecisionRecord'
  | 'projectAgent.chat.decisionUpdating'
  | 'projectAgent.chat.verificationPending'
  | 'projectAgent.drawer.title'
  | 'projectAgent.drawer.close'
  | 'projectAgent.drawer.back'
  | 'projectAgent.drawer.sceneBack'
  | 'projectAgent.drawer.missing'
  | 'projectAgent.drawer.tab.general'
  | 'projectAgent.drawer.tab.brain'
  | 'projectAgent.drawer.tab.permissions'
  | 'projectAgent.drawer.watchDetail'
  | 'projectAgent.drawer.leaseTimeline'
  | 'projectAgent.access.default'
  | 'projectAgent.drawer.settings.proactivityHint'
  | 'projectAgent.drawer.settings.planApprovalHint'
  | 'projectAgent.drawer.settings.acceptanceHint'
  | 'projectAgent.drawer.settings.communicationStyleSummary'
  | 'projectAgent.drawer.settings.unknownOutcomeSummary'
  | 'projectAgent.drawer.settings.customizeAvatar'
  | 'projectAgent.drawer.settings.workshopTitle'
  | 'projectAgent.drawer.settings.workshopDone'
  | 'projectAgent.drawer.settings.peerIdentity'
  | 'projectAgent.drawer.settings.projectIdentity'
  | 'projectAgent.drawer.settings.openGlobal'
  | 'projectAgent.drawer.settings.removeHint'
  | 'projectAgent.drawer.settings.confirmRemove'
  | 'projectAgent.drawer.settings.cancelDelete'
  | 'projectAgent.drawer.settings.builtinsPermissions'
  | 'projectAgent.capabilities.connected'
  | 'projectAgent.drawer.tab.overview'
  | 'projectAgent.drawer.tab.tasks'
  | 'projectAgent.drawer.tab.objectives'
  | 'projectAgent.drawer.tab.capabilities'
  | 'projectAgent.drawer.tab.memory'
  | 'projectAgent.drawer.tab.settings'
  | 'projectAgent.capabilities.trigger'
  | 'projectAgent.capabilities.triggerCount'
  | 'projectAgent.capabilities.inheritedTrigger'
  | 'projectAgent.capabilities.title'
  | 'projectAgent.capabilities.subtitle'
  | 'projectAgent.capabilities.inheritedTitle'
  | 'projectAgent.capabilities.inheritedSubtitle'
  | 'projectAgent.capabilities.inheritedReadOnlyHint'
  | 'projectAgent.capabilities.adjustOnBot'
  | 'projectAgent.capabilities.resetGlobal'
  | 'projectAgent.capabilities.manageGlobal'
  | 'projectAgent.capabilities.openInDrawer'
  | 'projectAgent.capabilities.group.skills'
  | 'projectAgent.capabilities.group.mcp'
  | 'projectAgent.capabilities.group.builtin'
  | 'projectAgent.capabilities.builtinHint'
  | 'projectAgent.capabilities.builtin.files'
  | 'projectAgent.capabilities.builtin.shell'
  | 'projectAgent.capabilities.builtin.web'
  | 'projectAgent.capabilities.empty.skills'
  | 'projectAgent.capabilities.empty.mcp'
  | 'projectAgent.capabilities.empty.inherited'
  | 'projectAgent.capabilities.badge.workspace'
  | 'projectAgent.capabilities.badge.overrideOn'
  | 'projectAgent.capabilities.badge.overrideOff'
  | 'projectAgent.capabilities.badge.globalOff'
  | 'projectAgent.capabilities.badge.unhealthy'
  | 'projectAgent.capabilities.badge.untrusted'
  | 'projectAgent.capabilities.toolsCount'
  | 'projectAgent.capabilities.overviewLabel'
  | 'projectAgent.capabilities.overviewSummary'
  | 'projectAgent.capabilities.overviewEmpty'
  | 'projectAgent.capabilities.saveFailed'
  | 'projectAgent.capabilities.loading'
  | 'projectAgent.drawer.folder'
  | 'projectAgent.drawer.folderMissing'
  | 'projectAgent.drawer.rebindFolder'
  | 'projectAgent.drawer.changeFolder'
  | 'projectAgent.drawer.rebinding'
  | 'projectAgent.drawer.rebindSuccess'
  | 'projectAgent.drawer.rebindError.pathTaken'
  | 'projectAgent.drawer.rebindError.notFound'
  | 'projectAgent.drawer.rebindError.failed'
  | 'projectAgent.drawer.noPath'
  | 'projectAgent.drawer.reveal'
  | 'projectAgent.drawer.brief'
  | 'projectAgent.drawer.briefEmpty'
  | 'projectAgent.drawer.running'
  | 'projectAgent.drawer.runningEmpty'
  | 'projectAgent.drawer.acceptance'
  | 'projectAgent.drawer.acceptance.auto'
  | 'projectAgent.drawer.acceptance.pending'
  | 'projectAgent.drawer.model'
  | 'projectAgent.drawer.modelEmpty'
  | 'projectAgent.drawer.model.pending'
  | 'projectAgent.drawer.tasksEmpty'
  | 'projectAgent.drawer.showAll'
  | 'projectAgent.drawer.collapse'
  | 'projectAgent.drawer.group.needsYou'
  | 'projectAgent.drawer.group.running'
  | 'projectAgent.drawer.group.queued'
  | 'projectAgent.drawer.group.done'
  | 'projectAgent.drawer.group.paused'
  | 'projectAgent.drawer.supersededBy'
  | 'projectAgent.drawer.resume'
  | 'projectAgent.drawer.resumeFailed'
  | 'projectAgent.drawer.replacement'
  | 'projectAgent.drawer.group.history'
  | 'projectAgent.drawer.group.classic'
  | 'projectAgent.drawer.historyEmpty'
  | 'projectAgent.drawer.continueHistory'
  | 'projectAgent.drawer.historyPartial'
  | 'projectAgent.drawer.historyPartialConfirm'
  | 'projectAgent.drawer.historyPickBot'
  | 'projectAgent.drawer.classicOpen'
  | 'projectAgent.drawer.legacyAutomations'
  | 'projectAgent.drawer.legacyAutomationsEmpty'
  | 'projectAgent.drawer.anchor'
  | 'projectAgent.drawer.frozenModel'
  | 'projectAgent.task.frozenModel'
  | 'projectAgent.task.frozenModelWithEffort'
  | 'projectAgent.task.roleDispatchedTask'
  | 'projectAgent.task.roleGuidance'
  | 'projectAgent.task.roleUser'
  | 'projectAgent.task.subagent'
  | 'projectAgent.task.subagentWithModel'
  | 'projectAgent.task.briefMatterSummary'
  | 'projectAgent.task.briefSuccessCriteria'
  | 'projectAgent.task.briefTurnBudget'
  | 'projectAgent.task.briefExpand'
  | 'projectAgent.task.briefCollapse'
  | 'projectAgent.drawer.conclusion'
  | 'projectAgent.drawer.evidence'
  | 'projectAgent.drawer.progress'
  | 'projectAgent.drawer.openScene'
  | 'projectAgent.drawer.scene'
  | 'projectAgent.drawer.sceneMissing'
  | 'projectAgent.drawer.task.created'
  | 'projectAgent.drawer.task.conversation'
  | 'projectAgent.drawer.task.question'
  | 'projectAgent.drawer.task.followUp'
  | 'projectAgent.drawer.task.followUpEnded'
  | 'projectAgent.drawer.task.endedQuestion'
  | 'projectAgent.drawer.task.askEnded'
  | 'projectAgent.drawer.task.askEndedDraft'
  | 'projectAgent.drawer.task.noQuestion'
  | 'projectAgent.drawer.task.answer'
  | 'projectAgent.drawer.task.ask'
  | 'projectAgent.drawer.task.askDraft'
  | 'projectAgent.drawer.task.draftHint'
  | 'projectAgent.drawer.task.update'
  | 'projectAgent.drawer.task.viewUpdate'
  | 'projectAgent.drawer.task.instructions'
  | 'projectAgent.drawer.task.description'
  | 'projectAgent.drawer.task.descriptionMissing'
  | 'projectAgent.drawer.task.openConversation'
  | 'projectAgent.drawer.task.conversationUnavailable'
  | 'projectAgent.drawer.task.openFull'
  | 'projectAgent.drawer.task.closeFull'
  | 'projectAgent.drawer.task.progressNote'
  | 'projectAgent.drawer.task.progressPending'
  | 'projectAgent.drawer.task.information'
  | 'projectAgent.drawer.task.readingReport'
  | 'projectAgent.drawer.task.reportUnavailable'
  | 'projectAgent.drawer.task.reportStale'
  | 'projectAgent.drawer.task.noReport'
  | 'projectAgent.drawer.task.id'
  | 'projectAgent.drawer.task.records'
  | 'projectAgent.drawer.task.verification'
  | 'projectAgent.drawer.task.verificationScope'
  | 'projectAgent.drawer.task.verificationChecks'
  | 'projectAgent.drawer.task.verificationEvidence'
  | 'projectAgent.drawer.task.verificationIndependent'
  | 'projectAgent.drawer.task.verificationHistory'
  | 'projectAgent.drawer.task.verificationHistorical'
  | 'projectAgent.drawer.task.verificationPassed'
  | 'projectAgent.drawer.task.verificationFailed'
  | 'projectAgent.drawer.task.verificationMissing'
  | 'projectAgent.drawer.task.verificationNotRequired'
  | 'projectAgent.drawer.task.verificationNotReviewed'
  | 'projectAgent.drawer.task.verificationQualityCriteria'
  | 'projectAgent.drawer.task.verificationOther'
  | 'projectAgent.drawer.task.hint.confirm'
  | 'projectAgent.drawer.task.hint.failed'
  | 'projectAgent.drawer.task.hint.ended'
  | 'projectAgent.drawer.task.hint.working'
  | 'projectAgent.drawer.objective.source'
  | 'projectAgent.drawer.objective.empty'
  | 'projectAgent.drawer.objective.hint'
  | 'projectAgent.drawer.objective.active'
  | 'projectAgent.drawer.objective.paused'
  | 'projectAgent.drawer.objective.achieved'
  | 'projectAgent.drawer.objective.abandoned'
  | 'projectAgent.drawer.objective.pending'
  | 'projectAgent.drawer.objective.report_only'
  | 'projectAgent.drawer.objective.propose'
  | 'projectAgent.drawer.objective.act'
  | 'projectAgent.drawer.objective.autonomy'
  | 'projectAgent.drawer.objective.budget'
  | 'projectAgent.drawer.objective.probes'
  | 'projectAgent.drawer.objective.autoAccept'
  | 'projectAgent.drawer.objective.autoUsage'
  | 'projectAgent.drawer.objective.usage'
  | 'projectAgent.drawer.objective.watch.unavailable'
  | 'projectAgent.drawer.objective.watch.auth'
  | 'projectAgent.drawer.objective.watch.cli'
  | 'projectAgent.drawer.objective.watch.daily'
  | 'projectAgent.drawer.objective.watch.hourly'
  | 'projectAgent.drawer.objective.watch.scope'
  | 'projectAgent.drawer.objective.watch.range'
  | 'projectAgent.drawer.objective.watch.model'
  | 'projectAgent.drawer.objective.watch.cancelled'
  | 'projectAgent.drawer.objective.last'
  | 'projectAgent.drawer.objective.next'
  | 'projectAgent.drawer.objective.unchecked'
  | 'projectAgent.drawer.objective.event'
  | 'projectAgent.drawer.objective.edit'
  | 'projectAgent.drawer.objective.save'
  | 'projectAgent.drawer.objective.cancel'
  | 'projectAgent.drawer.objective.pause'
  | 'projectAgent.drawer.objective.resume'
  | 'projectAgent.drawer.objective.reopen'
  | 'projectAgent.drawer.objective.abandon'
  | 'projectAgent.drawer.objective.failed'
  | 'projectAgent.drawer.objective.loading'
  | 'projectAgent.drawer.objective.title'
  | 'projectAgent.drawer.objective.outcome'
  | 'projectAgent.drawer.objective.tasks'
  | 'projectAgent.drawer.objective.noTasks'
  | 'projectAgent.drawer.objectives.body'
  | 'projectAgent.drawer.objectives.hint'
  | 'projectAgent.drawer.memory.empty'
  | 'projectAgent.drawer.memory.emptyHint'
  | 'projectAgent.drawer.memory.filterEmpty'
  | 'projectAgent.drawer.memory.controls'
  | 'projectAgent.drawer.memory.review.stale'
  | 'projectAgent.drawer.memory.review.merge'
  | 'projectAgent.drawer.memory.health'
  | 'projectAgent.drawer.memory.consolidate'
  | 'projectAgent.drawer.memory.purge'
  | 'projectAgent.drawer.memory.purgePrompt'
  | 'projectAgent.drawer.memory.purgeConfirm'
  | 'projectAgent.drawer.memory.saved'
  | 'projectAgent.drawer.memory.page'
  | 'projectAgent.drawer.memory.previous'
  | 'projectAgent.drawer.memory.next'
  | 'projectAgent.drawer.memory.scope.project'
  | 'projectAgent.drawer.memory.scope.global'
  | 'projectAgent.drawer.memory.readonly'
  | 'projectAgent.drawer.memory.filter.kind'
  | 'projectAgent.drawer.memory.filter.trust'
  | 'projectAgent.drawer.memory.filter.status'
  | 'projectAgent.drawer.memory.filter.all'
  | 'projectAgent.drawer.memory.kind.fact'
  | 'projectAgent.drawer.memory.kind.preference'
  | 'projectAgent.drawer.memory.review.pending'
  | 'projectAgent.drawer.memory.review.project'
  | 'projectAgent.drawer.memory.review.global'
  | 'projectAgent.drawer.memory.review.ignore'
  | 'projectAgent.drawer.memory.review.learned'
  | 'projectAgent.drawer.memory.review.undo'
  | 'projectAgent.drawer.memory.kind.project_preference'
  | 'projectAgent.drawer.memory.kind.user_profile'
  | 'projectAgent.drawer.memory.kind.user_preference'
  | 'projectAgent.drawer.memory.kind.cross_project_rule'
  | 'projectAgent.drawer.memory.kind.decision'
  | 'projectAgent.drawer.memory.kind.procedure'
  | 'projectAgent.drawer.memory.kind.responsibility'
  | 'projectAgent.drawer.memory.trust.stated'
  | 'projectAgent.drawer.memory.trust.verified'
  | 'projectAgent.drawer.memory.status.active'
  | 'projectAgent.drawer.memory.status.forgotten'
  | 'projectAgent.drawer.memory.status.expired'
  | 'projectAgent.drawer.memory.sources'
  | 'projectAgent.drawer.memory.status.conflicted'
  | 'projectAgent.drawer.memory.needsReverify'
  | 'projectAgent.drawer.memory.keepThis'
  | 'projectAgent.drawer.memory.pin'
  | 'projectAgent.drawer.memory.unpin'
  | 'projectAgent.drawer.memory.revoke'
  | 'projectAgent.drawer.memory.restore'
  | 'projectAgent.drawer.memory.edit'
  | 'projectAgent.drawer.memory.save'
  | 'projectAgent.drawer.memory.exportJson'
  | 'projectAgent.drawer.memory.exportMarkdown'
  | 'projectAgent.drawer.memory.projectSwitch'
  | 'projectAgent.drawer.memory.useMemory'
  | 'projectAgent.drawer.memory.learnPreferences'
  | 'projectAgent.drawer.memory.autoCurate'
  | 'projectAgent.drawer.memory.coveredGlobal'
  | 'projectAgent.drawer.memory.coveredProject'
  | 'projectAgent.drawer.memory.coveredCurator'
  | 'projectAgent.drawer.memory.effectiveOn'
  | 'projectAgent.drawer.memory.effectiveOff'
  | 'projectAgent.drawer.memory.unknown'
  | 'projectAgent.drawer.memory.applying'
  | 'projectAgent.drawer.memory.appliedVersion'
  | 'projectAgent.drawer.memory.partial'
  | 'projectAgent.drawer.memory.conflict'
  | 'projectAgent.drawer.memory.commitFailed'
  | 'projectAgent.drawer.memory.invalidSettings'
  | 'projectAgent.drawer.memory.invalidProfile'
  | 'projectAgent.drawer.memory.invalidScope'
  | 'projectAgent.drawer.memory.policyUnavailable'
  | 'projectAgent.drawer.memory.rootPublished'
  | 'projectAgent.drawer.memory.rootIncomplete'
  | 'projectAgent.drawer.memory.rootUnsupported'
  | 'projectAgent.drawer.memory.rootInvalid'
  | 'projectAgent.drawer.memory.rootDrift'
  | 'projectAgent.drawer.memory.disabledNotice'
  | 'projectAgent.drawer.settings.name'
  | 'projectAgent.drawer.settings.appearance'
  | 'projectAgent.drawer.settings.workflow'
  | 'projectAgent.drawer.settings.runtime'
  | 'projectAgent.drawer.settings.globalScope'
  | 'projectAgent.drawer.settings.advancedModels'
  | 'projectAgent.drawer.settings.save'
  | 'projectAgent.drawer.settings.avatar'
  | 'projectAgent.drawer.settings.avatarWorkshop'
  | 'projectAgent.drawer.settings.avatarAutoSaved'
  | 'projectAgent.drawer.settings.avatarBareCoat'
  | 'projectAgent.drawer.settings.avatarPhoto'
  | 'projectAgent.drawer.settings.avatarTryOn'
  | 'projectAgent.drawer.settings.avatarRemove'
  | 'projectAgent.drawer.settings.avatarBubbleSync'
  | 'projectAgent.drawer.settings.avatarColorSync'
  | 'projectAgent.drawer.settings.avatarHint.coat'
  | 'projectAgent.drawer.settings.avatarHint.head'
  | 'projectAgent.drawer.settings.avatarHint.neck'
  | 'projectAgent.drawer.settings.avatarCount.coat'
  | 'projectAgent.drawer.settings.avatarCount.head'
  | 'projectAgent.drawer.settings.avatarCount.neck'
  | 'projectAgent.drawer.settings.avatarNew'
  | 'projectAgent.drawer.settings.avatarClearAccessories'
  | 'projectAgent.drawer.settings.avatarTab.head'
  | 'projectAgent.drawer.settings.avatarTab.neck'
  | 'projectAgent.drawer.settings.avatarHead.none'
  | 'projectAgent.drawer.settings.avatarHead.beret'
  | 'projectAgent.drawer.settings.avatarHead.glasses'
  | 'projectAgent.drawer.settings.avatarHead.beanie'
  | 'projectAgent.drawer.settings.avatarHead.vermeer'
  | 'projectAgent.drawer.settings.avatarHead.straw'
  | 'projectAgent.drawer.settings.avatarHead.headphones'
  | 'projectAgent.drawer.settings.avatarHead.crown'
  | 'projectAgent.drawer.settings.avatarNeck.none'
  | 'projectAgent.drawer.settings.avatarNeck.bowtie'
  | 'projectAgent.drawer.settings.avatarNeck.scarf'
  | 'projectAgent.drawer.settings.avatarNeck.sweater'
  | 'projectAgent.drawer.settings.avatarNeck.moon'
  | 'projectAgent.drawer.settings.avatarNeck.sailor'
  | 'projectAgent.drawer.settings.avatarNeck.cape'
  | 'projectAgent.drawer.settings.avatarColor'
  | 'projectAgent.drawer.settings.avatarTab.coat'
  | 'projectAgent.drawer.settings.avatarCoat.circle'
  | 'projectAgent.drawer.settings.avatarCoat.square'
  | 'projectAgent.drawer.settings.avatarCoat.pill'
  | 'projectAgent.drawer.settings.avatarCoat.arch'
  | 'projectAgent.drawer.settings.avatarCoat.hex'
  | 'projectAgent.drawer.settings.avatarCoat.diamond'
  | 'projectAgent.drawer.settings.avatarCoat.triangle'
  | 'projectAgent.drawer.settings.avatarCoat.star'
  | 'projectAgent.drawer.settings.avatarColorImageHint'
  | 'projectAgent.drawer.settings.avatarColor.0'
  | 'projectAgent.drawer.settings.avatarColor.1'
  | 'projectAgent.drawer.settings.avatarColor.2'
  | 'projectAgent.drawer.settings.avatarColor.3'
  | 'projectAgent.drawer.settings.avatarColor.4'
  | 'projectAgent.drawer.settings.avatarColor.5'
  | 'projectAgent.drawer.settings.avatarColor.6'
  | 'projectAgent.drawer.settings.avatarColor.7'
  | 'projectAgent.drawer.settings.delete'
  | 'projectAgent.drawer.settings.deleteManaged'
  | 'projectAgent.drawer.settings.deleteConfirm'
  | 'projectAgent.drawer.settings.concurrency'
  | 'projectAgent.drawer.settings.concurrencyHint'
  | 'projectAgent.drawer.queuedBehind'
  | 'projectAgent.drawer.dependencyFailed'
  | 'projectAgent.drawer.dependencyMissing'
  | 'projectAgent.drawer.resourceReleaseAction'
  | 'projectAgent.drawer.resourceReleaseRequested'
  | 'projectAgent.drawer.resourceReleaseFailed'
  | 'projectAgent.drawer.claimClosed'
  | 'projectAgent.drawer.claimClosedUnknown'
  | 'projectAgent.drawer.claimClosedHint'
  | 'projectAgent.drawer.resourceOutcomeUnknown'
  | 'projectAgent.drawer.resourceStopUnconfirmed'
  | 'projectAgent.drawer.resourceRecovery'
  | 'projectAgent.drawer.resourceBusy'
  | 'projectAgent.drawer.resourceScope'
  | 'projectAgent.drawer.resourceScopeFile'
  | 'projectAgent.drawer.resourceSource'
  | 'projectAgent.drawer.diskSpace'
  | 'projectAgent.drawer.isolationFailed'
  | 'projectAgent.drawer.settings.autoHandoff'
  | 'projectAgent.drawer.settings.autoHandoffHint'
  | 'projectAgent.drawer.settings.unknownOutcomePolicy'
  | 'projectAgent.drawer.settings.unknownOutcomePolicy.ask'
  | 'projectAgent.drawer.settings.unknownOutcomePolicy.botVerified'
  | 'projectAgent.drawer.settings.unknownOutcomePolicyHint'
  | 'projectAgent.drawer.settings.proactivity'
  | 'projectAgent.drawer.settings.proactivity.inherit'
  | 'projectAgent.drawer.settings.proactivity.quiet'
  | 'projectAgent.drawer.settings.proactivity.low'
  | 'projectAgent.drawer.settings.proactivity.standard'
  | 'projectAgent.drawer.settings.proactivity.high'
  | 'projectAgent.drawer.settings.proactivity.muted'
  | 'projectAgent.drawer.settings.communicationStyle'
  | 'projectAgent.drawer.settings.communicationStyle.inherit'
  | 'projectAgent.drawer.settings.communicationStyle.natural'
  | 'projectAgent.drawer.settings.communicationStyle.concise'
  | 'projectAgent.drawer.settings.communicationStyle.detailed'
  | 'projectAgent.drawer.settings.communicationStyle.technical'
  | 'projectAgent.drawer.settings.communicationStyleHint'
  | 'appearance.title'
  | 'appearance.subtitle'
  | 'appearance.mode'
  | 'appearance.mode.light'
  | 'appearance.mode.dark'
  | 'appearance.mode.system'
  | 'appearance.palette'
  | 'appearance.quick'
  | 'appearance.quick.black'
  | 'appearance.quick.white'
  | 'appearance.swatches'
  | 'appearance.codePreview'
  | 'appearance.editTheme'
  | 'appearance.scheme.light'
  | 'appearance.scheme.dark'
  | 'appearance.import'
  | 'appearance.copy'
  | 'appearance.copied'
  | 'appearance.copyFallback'
  | 'appearance.importPrompt'
  | 'appearance.importFailed'
  | 'appearance.preset'
  | 'appearance.custom'
  | 'appearance.accent'
  | 'appearance.background'
  | 'appearance.foreground'
  | 'appearance.uiFont'
  | 'appearance.codeFont'
  | 'appearance.windowMaterial'
  | 'appearance.windowMaterial.glass'
  | 'appearance.windowMaterial.solid'
  | 'appearance.diffMarker'
  | 'appearance.diffMarker.color'
  | 'appearance.diffMarker.sign'
  | 'appearance.translucentSidebar'
  | 'appearance.contrast'
  | 'appearance.fontScale'
  | 'appearance.fontScale.small'
  | 'appearance.fontScale.medium'
  | 'appearance.fontScale.large'
  | 'appearance.preview'
  | 'appearance.diffPreview'
  | 'appearance.deriveCustom'
  | 'appearance.settingsList'
  | 'appearance.reset'
  | 'appearance.language'
  | 'settings.search'
  | 'settings.searchEmpty'
  | 'settings.group.personal'
  | 'settings.group.security'
  | 'settings.group.app'
  | 'settings.nav'
  | 'settings.personalization'
  | 'settings.remote'
  | 'settings.clearSearch'
  | 'settings.runtimes'
  | 'settings.providers'
  | 'settings.permissions'
  | 'settings.updates'
  | 'settings.permissions.description'
  | 'settings.permissions.guidance'
  | 'settings.permissions.personalize'
  | 'settings.runtimes.description'
  | 'settings.runtimes.instances'
  | 'settings.runtimes.providersHint'
  | 'settings.runtimes.openProviders'
  | 'settings.legacyRules.title'
  | 'settings.legacyRules.description'
  | 'settings.legacyRules.edit'
  | 'settings.legacyRules.clear'
  | 'settings.memory.title'
  | 'settings.memory.effectiveOn'
  | 'settings.memory.effectiveOff'
  | 'settings.memory.description'
  | 'settings.memory.manage'
  | 'settings.memory.hide'
  | 'settings.memory.unavailable'
  | 'settings.memory.globalEnabled'
  | 'settings.memory.globalEnabled.hint'
  | 'settings.memory.autoCurate'
  | 'settings.memory.autoCurate.hint'
  | 'settings.memory.learnPreferences'
  | 'settings.memory.learnPreferences.hint'
  | 'settings.diagnostics.title'
  | 'settings.diagnostics.description'
  | 'settings.diagnostics.export'
  | 'settings.diagnostics.busy'
  | 'settings.diagnostics.saved'
  | 'settings.diagnostics.cancelled'
  | 'settings.diagnostics.failed'
  | 'settings.general'
  | 'settings.backToChat'
  | 'settings.appearance.description'
  | 'settings.language.description'
  | 'settings.general.description'
  | 'settings.general.loadFailed'
  | 'settings.general.interfaceAndLanguage'
  | 'settings.general.interfaceAndLanguage.description'
  | 'settings.replyLanguage'
  | 'settings.bots.title'
  | 'settings.bots.description'
  | 'settings.bots.proactivity'
  | 'settings.bots.proactivity.description'
  | 'settings.bots.proactivity.quiet'
  | 'settings.bots.proactivity.low'
  | 'settings.bots.proactivity.standard'
  | 'settings.bots.proactivity.high'
  | 'settings.bots.quietHours'
  | 'settings.bots.quietHours.description'
  | 'settings.bots.quietFrom'
  | 'settings.bots.quietUntil'
  | 'settings.bots.digestTime'
  | 'settings.bots.digestTime.description'
  | 'settings.bots.interactiveResults'
  | 'settings.bots.interactiveResults.description'
  | 'settings.replyLanguage.description'
  | 'settings.replyLanguage.followInterface'
  | 'settings.replyLanguage.auto'
  | 'settings.replyLanguage.autoShort'
  | 'settings.git'
  | 'settings.git.branchNaming'
  | 'settings.git.branchPrefix'
  | 'settings.git.branchPrefix.description'
  | 'settings.fallbackVision'
  | 'settings.fallbackVision.description'
  | 'settings.fallbackVision.none'
  | 'settings.fallbackVision.strippedHint'
  | 'settings.config'
  | 'settings.config.description'
  | 'settings.config.export'
  | 'settings.config.import'
  | 'settings.config.exported'
  | 'settings.config.imported'
  | 'settings.config.canceled'
  | 'settings.config.failed'
  | 'settings.usage'
  | 'settings.usage.description'
  | 'settings.usage.loading'
  | 'settings.usage.refresh'
  | 'settings.usage.loadFailed'
  | 'settings.usage.totalTokens'
  | 'settings.usage.estimatedCost'
  | 'settings.usage.conversations'
  | 'settings.usage.inputTokens'
  | 'settings.usage.outputTokens'
  | 'settings.usage.cacheTokens'
  | 'settings.usage.cacheSplit'
  | 'settings.usage.note'
  | 'settings.usage.unpricedNote'
  | 'settings.usage.byProvider'
  | 'settings.usage.byModel'
  | 'settings.usage.byRole'
  | 'settings.usage.showByRole'
  | 'settings.usage.breakdown'
  | 'settings.usage.breakdown.currentRate'
  | 'settings.usage.breakdown.averageRate'
  | 'settings.usage.col.role'
  | 'modelRouting.nav'
  | 'modelRouting.title'
  | 'modelRouting.description'
  | 'modelRouting.singleModel'
  | 'modelRouting.noModel'
  | 'modelRouting.tiers'
  | 'modelRouting.roles'
  | 'modelRouting.primary'
  | 'modelRouting.modeLabel'
  | 'modelRouting.targetLabel'
  | 'modelRouting.chooseModel'
  | 'modelRouting.modelUnavailable'
  | 'modelRouting.followingTier'
  | 'modelRouting.checkTier'
  | 'modelRouting.checkFixed'
  | 'modelRouting.parameters'
  | 'modelRouting.channel'
  | 'modelRouting.channelFast'
  | 'modelRouting.channelNormal'
  | 'modelRouting.channelUnavailable'
  | 'modelRouting.inheritedValue'
  | 'modelRouting.chooseCandidates'
  | 'modelRouting.noSharedEffort'
  | 'modelRouting.fastUnsupported'
  | 'modelRouting.fallbacks'
  | 'modelRouting.addFallback'
  | 'modelRouting.moveUp'
  | 'modelRouting.moveDown'
  | 'modelRouting.remove'
  | 'modelRouting.mode.tier'
  | 'modelRouting.mode.fixed'
  | 'modelRouting.mode.auto'
  | 'modelRouting.pool'
  | 'modelRouting.poolInvalid'
  | 'modelRouting.resolved'
  | 'modelRouting.reasoning'
  | 'modelRouting.reasoningDefault'
  | 'modelRouting.reasoningInvalid'
  | 'modelRouting.reasoningNoCommon'
  | 'modelRouting.unresolved'
  | 'modelRouting.preferDifferentFamily'
  | 'modelRouting.spendCap'
  | 'modelRouting.spendExceeded'
  | 'modelRouting.essentialSpend'
  | 'modelRouting.tier.strong'
  | 'modelRouting.tier.fast'
  | 'modelRouting.tier.economy'
  | 'modelRouting.tier.vision'
  | 'modelRouting.role.project_agent'
  | 'modelRouting.role.session_worker'
  | 'modelRouting.role.explorer'
  | 'modelRouting.role.verifier'
  | 'modelRouting.role.visual_verifier'
  | 'modelRouting.role.memory_curator'
  | 'modelRouting.role.objective_probe'
  | 'modelRouting.role.compactor'
  | 'modelRouting.role.input_predictor'
  | 'inputPrediction.title'
  | 'inputPrediction.description'
  | 'inputPrediction.enabled'
  | 'inputPrediction.nextDisclosure'
  | 'inputPrediction.model'
  | 'inputPrediction.modelHelp'
  | 'inputPrediction.noModels'
  | 'inputPrediction.chooseModel'
  | 'inputPrediction.routing'
  | 'inputPrediction.continuation'
  | 'inputPrediction.draftDisclosure'
  | 'inputPrediction.requestLimit'
  | 'inputPrediction.tokenLimit'
  | 'inputPrediction.limitHelp'
  | 'inputPrediction.project'
  | 'inputPrediction.accept'
  | 'inputPrediction.available'
  | 'inputPrediction.statusReady'
  | 'inputPrediction.statusDisabled'
  | 'inputPrediction.statusBudget'
  | 'inputPrediction.statusUsage'
  | 'inputPrediction.statusProvider'
  | 'inputPrediction.usage'
  | 'inputPrediction.estimated'
  | 'modelRouting.reason.vision'
  | 'modelRouting.reason.tools'
  | 'modelRouting.reason.structured'
  | 'modelRouting.reason.context'
  | 'modelRouting.loadFailed'
  | 'modelRouting.saveFailed'
  | 'settings.usage.emptyGroup'
  | 'settings.usage.col.provider'
  | 'settings.usage.col.model'
  | 'settings.usage.col.conversations'
  | 'settings.usage.col.input'
  | 'settings.usage.col.output'
  | 'settings.usage.col.cacheRead'
  | 'settings.usage.col.cacheWrite'
  | 'settings.usage.col.total'
  | 'settings.usage.col.cost'
  | 'settings.usage.range'
  | 'settings.usage.range.7d'
  | 'settings.usage.range.1m'
  | 'settings.usage.range.3m'
  | 'settings.usage.range.6m'
  | 'settings.usage.range.1y'
  | 'settings.usage.heatmap'
  | 'settings.usage.heatmap.note'
  | 'settings.usage.heatmap.empty'
  | 'settings.usage.heatmap.less'
  | 'settings.usage.heatmap.more'
  | 'settings.usage.trend'
  | 'settings.usage.daily.totalTokens'
  | 'settings.usage.daily.requests'
  | 'settings.usage.daily.activeDays'
  | 'settings.usage.dayDetail'
  | 'settings.usage.dayDetail.close'
  | 'settings.usage.dayDetail.hint'
  | 'settings.usage.dayDetail.models'
  | 'settings.usage.dayDetail.hours'
  | 'settings.usage.dayDetail.hour'
  | 'settings.usage.dayDetail.empty'
  | 'settings.usage.col.requests'
  | 'auth.login'
  | 'auth.logout'
  | 'auth.not_configured'
  | 'auth.signed_out'
  | 'auth.signing_in'
  | 'auth.authenticated'
  | 'auth.error'
  | 'auth.loginFailed'
  | 'auth.cancelLogin'
  | 'auth.permissionHint'
  | 'header.subtitle'
  | 'status.connecting'
  | 'session.cloud_only'
  | 'session.local_ready'
  | 'session.hybrid_ready'
  | 'session.permission_required'
  | 'session.degraded'
  | 'session.offline'
  | 'status.cloud.not_configured'
  | 'status.cloud.configured'
  | 'status.cloud.connected'
  | 'status.cloud.degraded'
  | 'status.localCapabilityRegistered'
  | 'status.accessMode'
  | 'status.git.clean'
  | 'status.git.dirty'
  | 'sidebar.noPinned'
  | 'composer.placeholder'
  | 'composer.disabledPlaceholder'
  | 'composer.model.ceoAgent'
  | 'thread.empty.title'
  | 'thread.empty.body'
  | 'thread.empty.authAction'
  | 'thread.empty.cloudAction'
  | 'thread.loading.bootstrap'
  | 'thread.running.approvedCapability'
  | 'chat.conversations.title'
  | 'chat.conversations.refresh'
  | 'chat.conversations.empty'
  | 'chat.conversations.new'
  | 'chat.conversations.delete'
  | 'chat.conversations.confirmDelete'
  | 'chat.conversations.pin'
  | 'chat.conversations.unpin'
  | 'chat.conversations.untitled'
  | 'chat.conversations.messageCount'
  | 'chat.sidebar.resize'
  | 'chat.channel.all'
  | 'chat.channel.web'
  | 'chat.channel.dingtalk'
  | 'chat.channel.dingtalk-direct'
  | 'chat.channel.dingtalk-group'
  | 'chat.channel.roundtable'
  | 'chat.channel.automation'
  | 'chat.channel.share'
  | 'chat.channelEvidence.title'
  | 'chat.channelEvidence.runtime'
  | 'chat.channelEvidence.source'
  | 'chat.channelEvidence.dingtalk'
  | 'chat.channelEvidence.roundtable'
  | 'chat.channelEvidence.callbacks'
  | 'chat.channelEvidence.rawMetadata'
  | 'chat.channelEvidence.participant'
  | 'chat.channelEvidence.boundary'
  | 'chat.channelEvidence.empty'
  | 'chat.thread.newTitle'
  | 'chat.thread.stop'
  | 'chat.thread.empty'
  | 'chat.thread.loading'
  | 'chat.empty.title'
  | 'chat.empty.placeholder'
  | 'chat.empty.suggestionsLabel'
  | 'chat.empty.suggestion.focus'
  | 'chat.empty.suggestion.todo'
  | 'chat.empty.suggestion.minutes'
  | 'chat.message.streaming'
  | 'chat.message.timeline'
  | 'chat.message.timelineThinking'
  | 'chat.message.timelineDone'
  | 'chat.message.confirmRegenerate'
  | 'chat.message.confirmShare'
  | 'chat.message.confirmBranch'
  | 'share.title'
  | 'share.description'
  | 'share.modeFull'
  | 'share.modeFullDesc'
  | 'share.modeSelect'
  | 'share.modeSelectDesc'
  | 'share.modeSelectDisabled'
  | 'share.sectionMode'
  | 'share.sectionAccess'
  | 'share.accessPublic'
  | 'share.accessPublicDesc'
  | 'share.accessAcl'
  | 'share.accessAclDesc'
  | 'share.aclWhitelist'
  | 'share.aclPlaceholder'
  | 'share.cancel'
  | 'share.confirm'
  | 'share.creating'
  | 'share.copied'
  | 'share.aclPreparing'
  | 'share.selectionHint'
  | 'share.confirmSelection'
  | 'chat.message.confirmationPending'
  | 'chat.message.images'
  | 'chat.message.references'
  | 'chat.message.data'
  | 'chat.message.action.copy'
  | 'chat.message.action.copied'
  | 'chat.message.action.regenerate'
  | 'chat.message.action.branch'
  | 'chat.message.action.share'
  | 'chat.message.action.truncate'
  | 'chat.message.action.delete'
  | 'chat.message.action.unsupported'
  | 'chat.message.confirmDelete'
  | 'chat.message.confirmTruncate'
  | 'chat.message.shareCreated'
  | 'chat.message.inspector'
  | 'chat.message.inspectorDetail'
  | 'chat.message.inspectorTrace'
  | 'chat.message.inspectorToolCalls'
  | 'chat.message.inspectorThinking'
  | 'chat.message.inspectorContext'
  | 'chat.message.inspectorEmpty'
  | 'chat.timeline.iteration'
  | 'chat.timeline.toolCount'
  | 'chat.timeline.noContent'
  | 'chat.timeline.toolStdout'
  | 'chat.timeline.toolStderr'
  | 'chat.timeline.toolInput'
  | 'chat.timeline.hydrating'
  | 'chat.tool.localShellExec'
  | 'chat.tool.localShellStop'
  | 'chat.skill.using'
  | 'chat.skill.used'
  | 'chat.context.title'
  | 'chat.context.refresh'
  | 'chat.context.memory'
  | 'chat.context.memoryEmpty'
  | 'chat.context.wiki'
  | 'chat.context.wikiEmpty'
  | 'chat.context.wikiPageCount'
  | 'chat.context.wikiInitialize'
  | 'chat.context.wikiPagesEmpty'
  | 'chat.context.billing'
  | 'chat.context.billingEmpty'
  | 'chat.context.shareTitle'
  | 'chat.context.share'
  | 'chat.context.shareCreated'
  | 'chat.context.shareCreateFailed'
  | 'chat.context.shareEmpty'
  | 'chat.context.shareContinue'
  | 'chat.context.shareRevoke'
  | 'chat.localProxy.title'
  | 'chat.localProxy.start'
  | 'chat.localProxy.stop'
  | 'chat.localProxy.poll'
  | 'chat.localProxy.idle'
  | 'chat.localProxy.projection'
  | 'chat.localProxy.probeContracts'
  | 'chat.localProxy.contractsPassed'
  | 'chat.localProxy.contractsBlocked'
  | 'chat.localProxy.contractsUnavailable'
  | 'chat.execution.title'
  | 'chat.execution.refresh'
  | 'chat.execution.empty'
  | 'chat.execution.loadingEvidence'
  | 'chat.execution.detail'
  | 'chat.execution.result'
  | 'chat.execution.sourceTrace'
  | 'chat.execution.relatedShadow'
  | 'chat.execution.recent'
  | 'chat.execution.control'
  | 'chat.execution.cancel'
  | 'chat.execution.confirmCancel'
  | 'chat.execution.cancelResult'
  | 'chat.governance.title'
  | 'chat.governance.refresh'
  | 'chat.governance.access'
  | 'chat.governance.spectatorEnable'
  | 'chat.governance.spectatorDisable'
  | 'chat.governance.createAuth'
  | 'chat.governance.authDetail'
  | 'chat.governance.automations'
  | 'chat.governance.automationEmpty'
  | 'chat.governance.pause'
  | 'chat.governance.resume'
  | 'chat.governance.complete'
  | 'chat.governance.recover'
  | 'chat.governance.roundtable'
  | 'chat.governance.roundtablePlaceholder'
  | 'chat.governance.inject'
  | 'chat.governance.evolution'
  | 'chat.governance.evolutionEmpty'
  | 'chat.governance.activatePatch'
  | 'chat.governance.rejectPatch'
  | 'chat.governance.reviewPatch'
  | 'chat.dispatch.title'
  | 'chat.dispatch.refresh'
  | 'chat.dispatch.pending'
  | 'chat.dispatch.subtasks'
  | 'chat.dispatch.decision'
  | 'chat.dispatch.empty'
  | 'chat.dispatch.reason'
  | 'chat.dispatch.sender'
  | 'chat.dispatch.feedbackPlaceholder'
  | 'chat.dispatch.approve'
  | 'chat.dispatch.reject'
  | 'chat.dispatch.approved'
  | 'chat.dispatch.rejected'
  | 'chat.statistics.title'
  | 'chat.statistics.refresh'
  | 'chat.statistics.startDate'
  | 'chat.statistics.endDate'
  | 'chat.statistics.overview'
  | 'chat.statistics.trends'
  | 'chat.statistics.toolRanking'
  | 'chat.statistics.userRanking'
  | 'chat.statistics.realtime'
  | 'chat.statistics.export'
  | 'chat.statistics.exportFormat'
  | 'chat.statistics.exportJson'
  | 'chat.statistics.exportCsv'
  | 'chat.statistics.exportSaved'
  | 'chat.statistics.exportCloudReady'
  | 'chat.statistics.exportCloudFallback'
  | 'chat.statistics.exportCloudEmpty'
  | 'chat.statistics.exportCloudFailed'
  | 'chat.statistics.exportCancelled'
  | 'chat.statistics.empty'
  | 'chat.studio.title'
  | 'chat.studio.refresh'
  | 'chat.studio.enterChat'
  | 'chat.studio.channelPlaceholder'
  | 'chat.studio.scene'
  | 'chat.studio.events'
  | 'chat.studio.channels'
  | 'chat.studio.sessions'
  | 'chat.studio.enterSession'
  | 'chat.studio.enterResult'
  | 'chat.studio.empty'
  | 'chat.openclawGovernance.title'
  | 'chat.openclawGovernance.refresh'
  | 'chat.openclawGovernance.identityPlaceholder'
  | 'chat.openclawGovernance.catalog'
  | 'chat.openclawGovernance.identityProfiles'
  | 'chat.openclawGovernance.rolePostures'
  | 'chat.openclawGovernance.unifiedServiceRefs'
  | 'chat.openclawGovernance.capabilityProfiles'
  | 'chat.openclawGovernance.memoryPacks'
  | 'chat.openclawGovernance.seedMemoryPacks'
  | 'chat.openclawGovernance.memoryBindingPolicies'
  | 'chat.openclawGovernance.memoryWorkspaces'
  | 'chat.openclawGovernance.memorySnapshots'
  | 'chat.openclawGovernance.memoryTrainingRuns'
  | 'chat.openclawGovernance.trainingScorecards'
  | 'chat.openclawGovernance.learningSamples'
  | 'chat.openclawGovernance.memoryCandidates'
  | 'chat.openclawGovernance.peer-agentBackflowExports'
  | 'chat.openclawGovernance.modelPolicies'
  | 'chat.openclawGovernance.credentialProfiles'
  | 'chat.openclawGovernance.evalSuites'
  | 'chat.openclawGovernance.simulationEvals'
  | 'chat.openclawGovernance.certifications'
  | 'chat.openclawGovernance.agentReleases'
  | 'chat.openclawGovernance.releaseChannels'
  | 'chat.openclawGovernance.onDutyPolicies'
  | 'chat.openclawGovernance.schedulePolicies'
  | 'chat.openclawGovernance.alertPolicies'
  | 'chat.openclawGovernance.alertIncidents'
  | 'chat.openclawGovernance.remediationPolicies'
  | 'chat.openclawGovernance.remediationActions'
  | 'chat.openclawGovernance.humanTakeovers'
  | 'chat.openclawGovernance.upgradeJobs'
  | 'chat.openclawGovernance.effectiveConfig'
  | 'chat.openclawGovernance.conversationConfig'
  | 'chat.openclawGovernance.empty'
  | 'chat.openclawWriteGate.title'
  | 'chat.openclawWriteGate.boundary'
  | 'chat.openclawWriteGate.governance'
  | 'chat.openclawWriteGate.studio'
  | 'chat.openclawWriteGate.risk'
  | 'chat.openclawWriteGate.gates'
  | 'chat.openclawWriteGate.evidence'
  | 'chat.openclawWriteGate.blocked'
  | 'chat.memoryReview.title'
  | 'chat.memoryReview.refresh'
  | 'chat.memoryReview.boundaryTitle'
  | 'chat.memoryReview.boundary'
  | 'chat.memoryReview.patches'
  | 'chat.memoryReview.patchReviewOnly'
  | 'chat.memoryReview.candidates'
  | 'chat.memoryReview.simulationEvals'
  | 'chat.memoryReview.trainingRuns'
  | 'chat.memoryReview.peer-agentBackflow'
  | 'chat.memoryReview.relatedShadow'
  | 'chat.memoryReview.empty'
  | 'chat.memoryWriteGate.title'
  | 'chat.memoryWriteGate.boundary'
  | 'chat.memoryWriteGate.risk'
  | 'chat.memoryWriteGate.gates'
  | 'chat.memoryWriteGate.evidence'
  | 'chat.memoryWriteGate.blocked'
  | 'chat.observability.title'
  | 'chat.observability.refresh'
  | 'chat.observability.trace'
  | 'chat.observability.latestMessageTrace'
  | 'chat.observability.toolCalls'
  | 'chat.observability.memoryCompile'
  | 'chat.observability.retryCompile'
  | 'chat.observability.billingTrend'
  | 'chat.observability.thinking'
  | 'chat.observability.empty'
  | 'chat.confirm.approve'
  | 'chat.confirm.reject'
  | 'chat.agent.default'
  | 'chat.agent.refresh'
  | 'chat.composer.placeholder'
  | 'chat.composer.suggest'
  | 'chat.composer.complete'
  | 'chat.composer.applyCompletion'
  | 'chat.composer.send'
  | 'chat.role.user'
  | 'chat.role.assistant'
  | 'chat.role.system'
  | 'chat.role.tool'
  | 'runtime.auth'
  | 'runtime.cloud'
  | 'runtime.session'
  | 'runtime.workspace'
  | 'runtime.capabilities'
  | 'runtime.projects'
  | 'runtime.clientId'
  | 'runtime.endpoint'
  | 'runtime.mode'
  | 'runtime.mode.prod'
  | 'runtime.mode.pre'
  | 'runtime.mode.custom'
  | 'runtime.noEndpoint'
  | 'runtime.noRuntimeGateway'
  | 'runtime.sessionId'
  | 'runtime.gitBranch'
  | 'runtime.gitChanges'
  | 'runtime.noCapabilities'
  | 'runtime.noProjects'
  | 'runtime.projection.publish'
  | 'runtime.projection.publishing'
  | 'runtime.projection.published'
  | 'runtime.projection.failed'
  | 'message.assistantWorkSummary'
  | 'message.evidenceSummary'
  | 'message.returnedToCloud'
  | 'message.localOnly'
  | 'review.single'
  | 'review.multiple'
  | 'review.badge'
  | 'review.allow'
  | 'review.allowAlways'
  | 'review.deny'
  | 'review.morePending'
  | 'review.returnEvidence'
  | 'tool.waitingReview'
  | 'access.cloud_only'
  | 'access.ask_before_local'
  | 'access.session_local'
  | 'access.restricted_local'
  | 'access.full_local'
  | 'artifact.evidence.local'
  | 'artifact.evidence.returned'
  | 'task.pinned.minimalLoop'
  | 'task.pinned.reviewDesign'
  | 'updater.badge.upToDate'
  | 'updater.badge.checking'
  | 'updater.badge.updateAvailable'
  | 'updater.badge.ariaHasUpdate'
  | 'updater.badge.downloading'
  | 'updater.badge.newVersion'
  | 'updater.badge.install'
  | 'updater.badge.ready'
  | 'updater.modal.title'
  | 'updater.modal.checking'
  | 'updater.modal.newUpdatePill'
  | 'updater.modal.fromVersion'
  | 'updater.modal.backgroundDownloadHint'
  | 'updater.modal.currentVersion'
  | 'updater.modal.newVersion'
  | 'updater.modal.releaseNotes'
  | 'updater.modal.noReleaseNotes'
  | 'updater.modal.update'
  | 'updater.modal.later'
  | 'updater.modal.close'
  | 'updater.modal.installing'
  | 'updater.modal.installHint'
  | 'updater.modal.downloading'
  | 'updater.transfer.connecting'
  | 'updater.transfer.preparing'
  | 'updater.transfer.verifying'
  | 'updater.transfer.verifyingDetail'
  | 'updater.transfer.verifyingHint'
  | 'updater.transfer.downloadingVersion'
  | 'updater.transfer.transferred'
  | 'updater.transfer.subtitleTransferred'
  | 'updater.transfer.packageSize'
  | 'updater.transfer.hoverHint'
  | 'updater.transfer.hoverHintOnly'
  | 'updater.transfer.etaSeconds'
  | 'updater.transfer.etaMinutes'
  | 'updater.transfer.etaMinutesSeconds'
  | 'updater.transfer.backgroundHint'
  | 'updater.transfer.fallbackFull'
  | 'updater.modal.restartNow'
  | 'updater.modal.openReleasePage'
  | 'updater.modal.upToDate'
  | 'updater.modal.checkAgain'
  | 'updater.modal.error'
  | 'updater.settings.title'
  | 'updater.settings.description'
  | 'updater.settings.channel'
  | 'updater.settings.channel.description'
  | 'updater.settings.channel.auto'
  | 'updater.settings.channel.beta'
  | 'updater.settings.channel.stable'
  | 'updater.badge.channel.auto'
  | 'updater.badge.channel.beta'
  | 'updater.badge.channel.stable'
  | 'updater.settings.currentVersion'
  | 'updater.settings.checkNow'
  | 'updater.settings.checking'
  | 'updater.settings.disabledHint'
  | 'updater.settings.help.title'
  | 'updater.settings.help.description'
  | 'updater.settings.help.github'
  | 'updater.settings.help.feedback'
  | 'updater.settings.help.releaseNotes'
  | 'header.capabilities.label'
  | 'header.capabilities.title'
  | 'header.capabilities.group.skill'
  | 'header.capabilities.group.mcp'
  | 'header.capabilities.group.plugin'
  | 'header.capabilities.group.builtin'
  | 'header.capabilities.builtin.localExecution'
  | 'header.capabilities.builtin.browserControl'
  | 'header.capabilities.builtin.webAccess'
  | 'header.capabilities.empty'
  | 'header.capabilities.manage'
  | 'header.capabilities.toolCount'
  | 'header.capabilities.aria'
  | 'header.capabilities.status.available'
  | 'header.capabilities.status.needsAuth'
  | 'header.capabilities.status.disabled'
  | 'header.capabilities.status.unavailable';

type TranslationValues = Record<string, string | number>;

const resources: Record<LocaleCode, Record<TranslationKey, string>> = {
  'zh-CN': {
    'shortcuts.title': '快捷键',
    'shortcuts.description': "管理窗口内的快捷键与发送方式。",
    'shortcuts.filter': "筛选操作或按键",
    'shortcuts.resetAll': "全部恢复默认",
    'shortcuts.reset': "恢复默认",
    'shortcuts.windowGroup': "常用与窗口",
    'shortcuts.inputGroup': "对话与输入",
    'shortcuts.navigationGroup': "导航与快速切换",
    'shortcuts.globalSearch': "全局搜索",
    'shortcuts.globalSearch.description': "搜索机器人、对话、任务和记忆。",
    'shortcuts.toggleSidebar': "收起或展开侧栏",
    'shortcuts.toggleSidebar.description': "显示或隐藏机器人侧栏。",
    'shortcuts.newConversation': "新建对话",
    'shortcuts.newConversation.description': "在 Peer 新开对话，或聚焦项目机器人的输入框。",
    'shortcuts.newBot': "新建机器人",
    'shortcuts.newBot.description': "打开新建机器人面板。",
    'shortcuts.toggleDrawer': "工作现场",
    'shortcuts.toggleDrawer.description': "打开或关闭当前机器人的工作现场。",
    'shortcuts.filterBots': "筛选侧栏机器人",
    'shortcuts.filterBots.description': "聚焦侧栏筛选。",
    'shortcuts.send': "发送消息",
    'shortcuts.newline': "当前换行快捷键：{key}",
    'shortcuts.composerHint': "{send} 发送，{newline} 换行",
    'shortcuts.stop': "停止当前回复",
    'shortcuts.switchBots': "切换列表前 9 个机器人",
    'shortcuts.history': "后退或前进",
    'shortcuts.openSettings': "打开设置",
    'shortcuts.closeLayer': "关闭当前抽屉或浮层",
    'shortcuts.back': "后退",
    'shortcuts.forward': "前进",
    'shortcuts.expandSidebar': "展开侧栏",
    'shortcuts.collapseSidebar': "收起侧栏",
    'shortcuts.record': "录制{action}的快捷键",
    'shortcuts.recording': "按下快捷键…",
    'shortcuts.recordingHelp': "按下新的快捷键组合，Esc 取消。",
    'shortcuts.conflict': "冲突",
    'shortcuts.available': "可用",
    'shortcuts.loading': "读取中…",
    'shortcuts.conflictDetail': "此组合与其他操作冲突。请选择另一组按键。",
    'shortcuts.reserved': "此组合已由系统或固定操作使用。",
    'shortcuts.invalid': "请按下有效的修饰键和按键组合。",
    'shortcuts.saveFailed': "快捷键未保存，请重试。",
    'shortcuts.retry': "快捷键读取失败，重试",
    'shortcuts.noMatches': "没有匹配的快捷键。",
    "projectAgent.chat.taskFallback": "这个任务",
    "projectAgent.chat.inputTooLong": "消息太长。请缩短后再发送（最多 100000 个 UTF-16 单元，部分字符占两个单元）。",
    "projectAgent.background.title": "后台运行",
    "projectAgent.background.device": "本机",
    "projectAgent.background.close": "关闭",
    "projectAgent.background.readFailed": "暂时无法读取后台运行",
    "projectAgent.background.previous": " · 显示上次结果",
    "projectAgent.background.retry": "重试",
    "projectAgent.background.loading": "正在读取…",
    "projectAgent.background.unavailable": "此运行记录已不可用",
    "projectAgent.background.empty": "暂无后台运行",
    "projectAgent.background.history": "最近结束",
    "projectAgent.background.more": "显示更多",
    "projectAgent.background.refresh": "刷新状态",
    "projectAgent.settings.quietStart": "免打扰开始时间",
    "projectAgent.settings.quietEnd": "免打扰结束时间",
    "projectAgent.settings.hour": "{label}：小时",
    "projectAgent.settings.minute": "{label}：分钟",

    ...remoteAccessZh,
    ...trayZh,
    ...securityConnectivityZh,
    ...resourcesZh,
    ...workPanelZh,
    ...persistentWorkspaceZh,
    'workspace.pages': '产出与文档',
    'workspace.routines': '自动化',
    'workspace.scheduleDetails': '计划与守望详情',
    'workspace.vault': '规则与授权',
    'workspace.approval.allow_always': '始终允许',
    'workspace.approval.openRule': '查看授权',
    ...globalBotZh,
    ...botBusZh,
    ...skillMarketZh,
    ...mcpZh,
    ...formsZh,
    ...recoveryZh,
    'interaction.selected': '已选',
    'interaction.waiting': '请选择一项，或在下方输入框回复。',
    'interaction.working': '处理中…',
    'capabilities.type': '能力类型',
    'capabilities.countUnknown': '数量待确认',
    'capabilities.connectionNotReady': '连接尚未就绪',
    'capabilities.noDescription': '暂无描述',
    'app.newTask': '新任务',
    'searchChats.open': '搜索任务',
    'searchChats.placeholder': '搜索任务',
    'searchChats.section.chats': '任务',
    'searchChats.section.suggested': '建议',
    'searchChats.workspace.current': '当前工作区',
    'searchChats.workspace.unassigned': '未关联工作区',
    'searchChats.empty': '未找到相关任务',
    'searchChats.untitled': '未命名任务',
    'app.search': '搜索',
    'app.plugins': '插件',
    'app.agents': '助手',
    'app.automations': '自动化',
    'app.pinned': '置顶',
    'app.projects': '项目',
    'app.settings': '设置',
    'app.run': '运行',
    'app.open': '打开',
    'app.workspaceFallback': '当前工作区',
    'account.personal': '个人账户',
    'account.usageRemaining': '剩余额度',
    'appearance.title': '外观',
    'appearance.subtitle': '调整工作台主题、字体和对比度。',
    'appearance.mode': '主题模式',
    'appearance.mode.light': '浅色',
    'appearance.mode.dark': '深色',
    'appearance.mode.system': '跟随系统',
    'appearance.palette': '配色',
    'appearance.quick': '快速切换外观',
    'appearance.quick.black': '黑',
    'appearance.quick.white': '白',
    'appearance.swatches': '色板',
    'appearance.codePreview': '代码预览',
    'appearance.editTheme': '编辑主题',
    'appearance.scheme.light': '浅色主题',
    'appearance.scheme.dark': '深色主题',
    'appearance.import': '导入',
    'appearance.copy': '复制',
    'appearance.copied': '已复制',
    'appearance.copyFallback': '复制这份主题配置：',
    'appearance.importPrompt': '粘贴主题配置 JSON',
    'appearance.importFailed': '主题配置无效。',
    'appearance.preset': '预设',
    'appearance.custom': '自定义',
    'appearance.accent': '重点色',
    'appearance.background': '背景',
    'appearance.foreground': '文字',
    'appearance.uiFont': '界面字体',
    'appearance.codeFont': '代码字体',
    'appearance.windowMaterial': '窗口材质',
    'appearance.windowMaterial.glass': '毛玻璃',
    'appearance.windowMaterial.solid': '实色',
    'appearance.diffMarker': '差异标记',
    'appearance.diffMarker.color': '颜色',
    'appearance.diffMarker.sign': '+/- 符号',
    'appearance.translucentSidebar': '半透明侧栏',
    'appearance.contrast': '对比度',
    'appearance.fontScale': '界面字体大小',
    'appearance.fontScale.small': '小',
    'appearance.fontScale.medium': '中',
    'appearance.fontScale.large': '大',
    'appearance.preview': '实时预览',
    'appearance.diffPreview': '差异预览',
    'appearance.deriveCustom': '基于此自定义',
    'appearance.settingsList': '界面与代码',
    'appearance.reset': '重置外观',
    'appearance.language': '语言',
    'settings.search': '搜索设置…',
    'settings.searchEmpty': '无匹配的设置项',
    'settings.group.personal': '个人',
    'settings.group.security': '安全与连接',
    'settings.group.app': '应用',
    'settings.nav': '设置导航',
    'settings.personalization': '个性化',
    'settings.remote': '远程访问',
    'settings.clearSearch': '清空搜索',
    'settings.runtimes': '执行引擎',
    'settings.providers': '模型提供商',
    'settings.permissions': '授权与权限',
    'settings.updates': '更新与关于',
    'settings.permissions.description': '查看和撤销你此前授予机器人的长期授权。',
    'settings.permissions.guidance': '单个机器人的权限档位和浏览器管理位于对应机器人的「机器人设置 → 权限与授权」。全局偏好与用户记忆位于「个人 → 个性化」。',
    'settings.permissions.personalize': '前往个性化',
    'settings.runtimes.description': '查看本机执行引擎的可用状态，检测版本与连接。',
    'settings.runtimes.instances': '本机运行时实例',
    'settings.runtimes.providersHint': 'Peer Core 使用你连接的模型服务。外部 CLI 与 ACP 引擎使用各自的本机登录和配置。',
    'settings.runtimes.openProviders': '查看模型提供商',
    'settings.legacyRules.title': '旧版全局规则',
    'settings.legacyRules.description': '此设备上已有全局规则，仍会应用于本机项目机器人。你可以在这里编辑或清空。',
    'settings.legacyRules.edit': '编辑规则',
    'settings.legacyRules.clear': '清空草稿',
    'settings.memory.title': '用户长期记忆',
    'settings.memory.effectiveOn': '当前已生效',
    'settings.memory.effectiveOff': '当前未生效',
    'settings.memory.description': '管理跨会话生效的个人记忆。',
    'settings.memory.manage': '管理记忆条目',
    'settings.memory.hide': '收起记忆条目',
    'settings.memory.unavailable': '全局 Peer 的记忆暂不可用。',
    'settings.memory.globalEnabled': '启用个人长期记忆',
    'settings.memory.globalEnabled.hint': '在会话之间记住稳定的个人偏好与背景。',
    'settings.memory.autoCurate': '自动整理与去重',
    'settings.memory.autoCurate.hint': '整理重复条目，保留相关记忆。',
    'settings.memory.learnPreferences': '从对话中学习表达偏好',
    'settings.memory.learnPreferences.hint': '将表达偏好整理为待确认候选。',
    'settings.diagnostics.title': '导出脱敏诊断报告',
    'settings.diagnostics.description': '保存运行快照，用于反馈问题。报告不含密钥、项目绝对路径或对话原文。',
    'settings.diagnostics.export': '导出 JSON',
    'settings.diagnostics.busy': '正在导出诊断…',
    'settings.diagnostics.saved': '诊断已导出',
    'settings.diagnostics.cancelled': '已取消导出',
    'settings.diagnostics.failed': '导出失败，请重试。',
    'settings.general': '通用',
    'settings.backToChat': '返回对话',
    'settings.appearance.description': '选择界面的浅色、深色模式或跟随系统偏好。',
    'settings.language.description': '菜单、按钮和设置使用的语言。',
    'settings.general.description': '让 Peer 按照你的习惯工作。',
    'settings.general.loadFailed': '无法读取当前设置，请重新打开设置页面。',
    'settings.general.interfaceAndLanguage': '界面与语言',
    'settings.general.interfaceAndLanguage.description': '选择熟悉的入口和表达方式。',
    'settings.replyLanguage': '回复语言',
    'settings.bots.title': '通知与节奏',
    'settings.bots.description': '需要你时提醒，其他时候安静推进。',
    'settings.bots.proactivity': '主动性',
    'settings.bots.proactivity.description': '设置机器人主动汇报与跟进的频率。',
    'settings.bots.proactivity.quiet': '安静',
    'settings.bots.proactivity.low': '少',
    'settings.bots.proactivity.standard': '标准',
    'settings.bots.proactivity.high': '多',
    'settings.bots.quietHours': '安静时段',
    'settings.bots.quietHours.description': '普通通知收为未读，需要你处理的事项仍会提醒。',
    'settings.bots.quietFrom': '开始',
    'settings.bots.quietUntil': '结束',
    'settings.bots.digestTime': '今日小结',
    'settings.bots.digestTime.description': '到这个时间，把暂存的消息收成一条。',
    'settings.bots.interactiveResults': '预览交互式结果',
    'settings.bots.interactiveResults.description': '允许工作会话在桌面端发布可筛选、可试算的本地交互卡片（终端仍以文本摘要展示）。',
    'settings.replyLanguage.description': '机器人与你交流时使用的语言。',
    'settings.replyLanguage.followInterface': '跟随界面语言',
    'settings.replyLanguage.auto': '自动（跟随提问语言）',
    'settings.replyLanguage.autoShort': '跟随提问语言',
    'settings.git': 'Git',
    'settings.git.branchNaming': '分支命名',
    'settings.git.branchPrefix': '分支前缀',
    'settings.git.branchPrefix.description': 'Peer 新建 Git 分支时会在名称前加上这段文字，例如 PeerAgent/。',
    'settings.fallbackVision': '图像识别设置',
    'settings.fallbackVision.description': '主模型无法识别图片时使用。',
    'settings.fallbackVision.none': '不使用备用模型',
    'settings.fallbackVision.strippedHint': '当前模型不支持图片，本次仅发送文字。可在服务商设置中选择图像识别备用模型。',
    'settings.config': '配置管理',
    'settings.config.description': '导出技能、授权规则与界面设置，便于在其它设备恢复；登录态与设备身份不会被导出。',
    'settings.config.export': '导出配置',
    'settings.config.import': '导入配置',
    'settings.config.exported': '已导出 {count} 项到 {dir}',
    'settings.config.imported': '已导入 {count} 项，重启后生效',
    'settings.config.canceled': '已取消',
    'settings.config.failed': '操作失败',
    'settings.usage': '使用统计',
    'settings.usage.description': '查看对话的用量和估算费用。费用按当前模型单价计算，趋势从开始记录请求之日算起。',
    'settings.usage.loading': '加载中…',
    'settings.usage.refresh': '刷新',
    'settings.usage.loadFailed': '加载使用统计失败',
    'settings.usage.totalTokens': '总 Token',
    'settings.usage.estimatedCost': '估算成本',
    'settings.usage.conversations': '会话数',
    'settings.usage.inputTokens': '输入 Token',
    'settings.usage.outputTokens': '输出 Token',
    'settings.usage.cacheTokens': '缓存 Token',
    'settings.usage.cacheSplit': '读 {read} · 写 {write}',
    'settings.usage.note': '成本按会话当前绑定模型的单价估算（USD / 1M tokens）。会话切换模型后，历史用量也会按当前单价重算。',
    'settings.usage.unpricedNote': '有 {count} 个会话缺少有效单价，其成本未计入总计。',
    'settings.usage.byProvider': '按服务商',
    'settings.usage.byModel': '按模型',
    'settings.usage.byRole': '按角色',
    'settings.usage.showByRole': '按角色查看',
    'settings.usage.breakdown': '用量明细',
    'settings.usage.breakdown.currentRate': '当前单价 ${rate} / 1M tokens',
    'settings.usage.breakdown.averageRate': '平均每百万 tokens · {rate}',
    'settings.usage.col.role': '角色',
    'modelRouting.nav': '引擎与模型分工',
    'modelRouting.title': '引擎与模型分工',
    'modelRouting.description': '为不同工作选择档位或具体模型。普通对话仍使用会话里选中的模型。',
    'modelRouting.singleModel': '只有一个模型时，各角色使用同一模型，仍可分别设置思考强度。',
    'modelRouting.noModel': '没有可用的模型',
    'modelRouting.tiers': '档位',
    'modelRouting.roles': '角色',
    'modelRouting.primary': '主模型',
    'modelRouting.modeLabel': '选择方式',
    'modelRouting.targetLabel': '档位 / 模型',
    'modelRouting.chooseModel': '请选择模型',
    'modelRouting.modelUnavailable': '原模型已不可用，请重新选择',
    'modelRouting.followingTier': '跟随“{tier}”档位',
    'modelRouting.checkTier': '该档位暂无符合要求的模型，请检查上方档位配置',
    'modelRouting.checkFixed': '所选模型不可用或不满足角色要求，请重新选择',
    'modelRouting.parameters': '思考强度 / 通道',
    'modelRouting.channel': '请求通道',
    'modelRouting.channelFast': '快速',
    'modelRouting.channelNormal': '正常',
    'modelRouting.channelUnavailable': '不可用',
    'modelRouting.inheritedValue': '跟随档位 · {value}',
    'modelRouting.chooseCandidates': '请先选择可用模型。',
    'modelRouting.noSharedEffort': '所选模型未声明思考强度，或候选之间没有共同支持的强度。',
    'modelRouting.fastUnsupported': '只有部分 ChatGPT 或 Grok 订阅连接支持快速模式。当前选择中包含不支持的连接。',
    'modelRouting.fallbacks': '备选',
    'modelRouting.addFallback': '添加备选',
    'modelRouting.moveUp': '上移',
    'modelRouting.moveDown': '下移',
    'modelRouting.remove': '移除',
    'modelRouting.mode.tier': '跟随档位',
    'modelRouting.mode.fixed': '固定模型',
    'modelRouting.mode.auto': '自动',
    'modelRouting.pool': '模型池',
    'modelRouting.poolInvalid': '自动池里需要至少一个满足该角色能力的模型',
    'modelRouting.resolved': '当前解析',
    'modelRouting.reasoning': '思考强度',
    'modelRouting.reasoningDefault': '跟随模型默认',
    'modelRouting.reasoningInvalid': '当前候选不支持',
    'modelRouting.reasoningNoCommon': '候选模型没有共同支持的强度，可固定模型后设置。',
    'modelRouting.unresolved': '没有可用的模型',
    'modelRouting.preferDifferentFamily': '复核优先不同源',
    'modelRouting.spendCap': '日花费上限（美元）',
    'modelRouting.spendExceeded': '该角色已达到今日花费上限',
    'modelRouting.essentialSpend': '已超过今日上限。这是必达工作，仍会继续，并在需要你时提示',
    'modelRouting.tier.strong': '强',
    'modelRouting.tier.fast': '快',
    'modelRouting.tier.economy': '省',
    'modelRouting.tier.vision': '视觉',
    'modelRouting.role.project_agent': '项目代理',
    'modelRouting.role.session_worker': '任务执行',
    'modelRouting.role.explorer': '探索',
    'modelRouting.role.verifier': '复核',
    'modelRouting.role.visual_verifier': '视觉复核',
    'modelRouting.role.memory_curator': '记忆整理',
    'modelRouting.role.objective_probe': '了解目标',
    'modelRouting.role.compactor': '压缩',
    'modelRouting.role.input_predictor': '输入建议',
    'inputPrediction.statusReady': '输入建议已就绪；符合输入条件时显示。',
    'inputPrediction.statusDisabled': '输入建议已关闭。',
    'inputPrediction.statusBudget': '今日预测已达到请求或 Token 上限。',
    'inputPrediction.statusUsage': '用量记录暂不可用，输入建议已暂停。',
    'inputPrediction.statusProvider': '上次预测未成功，请检查模型连接；正常输入不受影响。',
    'inputPrediction.usage': '今日请求 / Token',
    'inputPrediction.estimated': '包含保守估算',
    'inputPrediction.title': '智能输入建议',
    'inputPrediction.description': '根据当前对话准备一句表达，按 Tab 或右方向键填入草稿。',
    'inputPrediction.enabled': '开启智能输入建议',
    'inputPrediction.nextDisclosure': '预测下一句，也补全正在输入的内容。建议不会自动发送。',
    'inputPrediction.model': '输入建议模型',
    'inputPrediction.modelHelp': '当前对话和未发送的草稿会交给所选模型。建议选择响应快的模型。',
    'inputPrediction.noModels': '先在「服务商」中添加模型，再选择用于输入建议的模型。',
    'inputPrediction.chooseModel': '请选择输入建议模型',
    'inputPrediction.routing': '使用模型分工中的配置',
    'inputPrediction.continuation': '续写未发送的草稿',
    'inputPrediction.draftDisclosure': '开启后，当前未发送的草稿也会交给输入建议模型。可随时关闭。',
    'inputPrediction.requestLimit': '每日预测请求上限',
    'inputPrediction.tokenLimit': '每日 Token 上限',
    'inputPrediction.limitHelp': '跨本机项目合计；0 表示暂停预测。取消的请求也可能产生用量。',
    'inputPrediction.project': '在此项目提供输入建议',
    'inputPrediction.accept': '采纳建议',
    'inputPrediction.available': '有输入建议，可采纳或忽略：',
    'modelRouting.reason.vision': '不能看图',
    'modelRouting.reason.tools': '不能使用工具',
    'modelRouting.reason.structured': '不能输出结构化结果',
    'modelRouting.reason.context': '模型能读取的上下文长度不足',
    'modelRouting.loadFailed': '模型分工加载失败',
    'modelRouting.saveFailed': '模型分工保存失败',
    'settings.usage.emptyGroup': '暂无分组数据',
    'settings.usage.col.provider': '服务商',
    'settings.usage.col.model': '模型',
    'settings.usage.col.conversations': '会话',
    'settings.usage.col.input': '输入',
    'settings.usage.col.output': '输出',
    'settings.usage.col.cacheRead': '缓存读',
    'settings.usage.col.cacheWrite': '缓存写',
    'settings.usage.col.total': '合计',
    'settings.usage.col.cost': '估算成本',
    'settings.usage.range': '时间段',
    'settings.usage.range.7d': '7 天',
    'settings.usage.range.1m': '1 个月',
    'settings.usage.range.3m': '3 个月',
    'settings.usage.range.6m': '6 个月',
    'settings.usage.range.1y': '1 年',
    'settings.usage.heatmap': 'Token 热力图',
    'settings.usage.heatmap.note': '按天查看用量，仅包含开始记录后的请求。',
    'settings.usage.heatmap.empty': '当前还没有请求日志。发送消息后会开始按天累积。',
    'settings.usage.heatmap.less': '少',
    'settings.usage.heatmap.more': '多',
    'settings.usage.trend': '使用趋势',
    'settings.usage.daily.totalTokens': '区间 Token',
    'settings.usage.daily.requests': '请求数',
    'settings.usage.daily.activeDays': '有用量天数',
    'settings.usage.dayDetail': '当天详情',
    'settings.usage.dayDetail.close': '关闭详情',
    'settings.usage.dayDetail.hint': '点击热力图或趋势图中的某一天，查看当天按模型的用量明细与小时分布。',
    'settings.usage.dayDetail.models': '按模型',
    'settings.usage.dayDetail.hours': '24 小时分布',
    'settings.usage.dayDetail.hour': '点',
    'settings.usage.dayDetail.empty': '这一天没有记录到用量（请求日志自接入后开始记录）。',
    'settings.usage.col.requests': '请求数',
    'auth.login': '登录',
    'auth.logout': '退出',
    'auth.not_configured': '登录未配置',
    'auth.signed_out': '未登录',
    'auth.signing_in': '登录中',
    'auth.authenticated': '已登录',
    'auth.error': '登录异常',
    'auth.loginFailed': '登录失败：{message}',
    'auth.cancelLogin': '取消登录',
    'auth.permissionHint': '已在浏览器打开登录页。若提示无权限，请按页面指引申请权限，完成后回到这里重试。',
    'developer.title': '开发者模式',
    'developer.subtitle': '切换请求环境并查看登录态诊断',
    'developer.currentMode': '当前环境',
    'developer.enable': '开启开发者模式',
    'developer.cloudMode': '服务环境',
    'developer.gatewayUrl': 'HTTP API 地址',
    'developer.streamUrl': '事件流地址（SSE）',
    'developer.runtimeGatewayUrl': '运行服务的 WebSocket 地址',
    'developer.auth': '登录态',
    'developer.bucEnv': 'BUC 环境',
    'developer.lastRequest': '最近请求',
    'developer.probe': '检查连接',
    'developer.apply': '应用',
    'developer.reset': '重置',
    'developer.saving': '保存中',
    'developer.probing': '正在检查连接',
    'developer.loadFailed': '开发者配置加载失败',
    'developer.saveFailed': '开发者配置保存失败',
    'developer.probeFailed': '无法确认云端接口是否可用',
    'developer.ipcUnavailable': '开发者设置暂时无法连接桌面服务。请完全退出，更新桌面应用后重新打开。',
    'projectAgent.host.title': "由哪一端执行任务",
    'projectAgent.host.notOwnerAction': '当前桌面未持有这个机器人的执行权。请在机器人设置的「运行与全局设置」中接管，再继续尝试。',
    'projectAgent.host.hint': "桌面和终端共用这个机器人。接手后，原来的一端会先停下，再由桌面继续。",
    'projectAgent.host.action': "在桌面接管",
    'projectAgent.host.requested': "已请求接手。原来的一端停下后，桌面会继续任务。",
    'projectAgent.host.ready': "桌面已可承载这个机器人。",
    'projectAgent.host.failed': "未能接手。请查看机器人状态，以及原来的一端是否仍在运行。",
    'developer.diagnostics.saved': '诊断已导出',
    'developer.diagnostics.cancelled': '已取消导出',
    'developer.diagnostics.failed': '诊断读取或导出失败，请重试。',
    'projectAgent.list.brand': 'Peer',
    'projectAgent.list.newBot': '新建机器人',
    'projectAgent.list.searchPlaceholder': '搜索机器人、消息、任务',
    'projectAgent.attention.title': '需要你处理',
    'projectAgent.attention.subtitle': '只显示当前需要你回答、授权或确认的事项。',
    'projectAgent.attention.close': '关闭待处理事项',
    'projectAgent.attention.failed': '暂时无法读取待处理事项，请重试。',
    'projectAgent.attention.retry': '重新读取',
    'projectAgent.attention.empty': '暂时没有需要你处理的事项',
    'projectAgent.attention.emptyHint': '机器人会继续跟进正在处理的任务。',
    'projectAgent.attention.question': '等待你的回答',
    'projectAgent.attention.approval': '等待你的授权',
    'projectAgent.attention.confirmation': '等待你的确认',
    'projectAgent.attention.openSource': '查看原文并处理',
    'projectAgent.attention.closed': '这个问题已被回答或后续流程取代，已刷新待处理事项。',
    'projectAgent.list.needsYou': '待你处理 {count} 项',
    'projectAgent.list.empty': '还没有机器人',
    'projectAgent.list.emptyHint': '用左上角 + 给机器人起名，或绑定一个已有文件夹。',
    'projectAgent.list.emptyNeedsYou': '现在没有需要你处理的事。',
    'projectAgent.list.emptySearch': '没有匹配的机器人。',
    'projectAgent.list.me': '我',
    'projectAgent.list.automations': '自动化',
    'projectAgent.list.capabilities': '能力',
    'projectAgent.list.history': '历史对话',
    'projectAgent.history.hint': '找回之前的讨论，继续推进。',
    'projectAgent.history.search': '搜索对话标题',
    'projectAgent.history.clear': '清除搜索',
    'projectAgent.history.loading': '正在读取历史对话…',
    'projectAgent.history.unavailable': '暂时无法读取历史对话。',
    'projectAgent.history.retry': '重试',
    'projectAgent.history.noMatch': '没有匹配的对话标题。',
    'projectAgent.history.untitled': '未命名对话',
    'projectAgent.history.group.today': '今天',
    'projectAgent.history.group.yesterday': '昨天',
    'projectAgent.history.group.week': '最近 7 天',
    'projectAgent.history.group.earlier': '更早',
    'projectAgent.history.group.other': '其他日期',
    'projectAgent.history.more': '显示更多对话',
    'projectAgent.history.count': '显示 {shown} / {count} 条对话',
    'projectAgent.history.back': '返回历史列表',
    'projectAgent.history.loadingPreview': '正在读取对话…',
    'projectAgent.history.previewUnavailable': '暂时无法读取这段对话。',
    'projectAgent.history.noPreview': '没有可预览的对话消息。',
    'projectAgent.history.user': '你',
    'projectAgent.history.assistant': '机器人',
    'projectAgent.history.attachmentOnly': '附件消息',
    'projectAgent.history.continueFailed': '暂时无法继续这段对话，请重试。',
    'projectAgent.history.continueTargetUnavailable': '目标机器人或历史会话已不存在，无法继续这段对话。',
    'projectAgent.history.continueHostOffline': '当前窗口未持有该机器人的执行权，请先接管后再继续。',
    'projectAgent.history.continueBusy': '机器人正在处理当前回复，请稍后再继续这段历史对话。',
    'projectAgent.history.continueReadonly': '当前目标会话已为只读状态，请先切换到可写会话后再试。',
    'projectAgent.history.submitting': '正在提交…',
    'projectAgent.onboarding.connectTitle': '先接入模型',
    'projectAgent.onboarding.connectBody': '接入之后才能新建机器人。',
    'projectAgent.onboarding.connectAction': '接入模型',
    'projectAgent.onboarding.createTitle': '新建机器人',
    'projectAgent.onboarding.createBody': '先给机器人起名，或绑定一个已有文件夹。',
    'projectAgent.onboarding.createAction': '新建机器人',
    'projectAgent.search.placeholder': '搜索机器人、消息、任务、记忆',
    'projectAgent.search.empty': '没有匹配',
    'projectAgent.search.section.bots': '机器人',
    'projectAgent.search.section.messages': '消息',
    'projectAgent.search.section.tasks': '任务',
    'projectAgent.search.section.memory': '记忆',
    'projectAgent.list.loading': '正在读取机器人',
    'projectAgent.list.unavailable': '项目代理没有打开',
    'projectAgent.list.loadFailed': '机器人列表没有读出来',
    'projectAgent.list.noPreview': '还没有消息',
    'projectAgent.list.mainEmptyTitle': '从一个项目开始',
    'projectAgent.list.mainEmptyBody': '选择机器人，继续对话或交代新的任务。',
    'projectAgent.list.recentBots': '最近的机器人',
    'projectAgent.list.openBot': '打开对话',
    'projectAgent.list.mainPlaceholder': '和这个机器人的对话会显示在这里。',
    'projectAgent.list.profile': '机器人设置',
    'projectAgent.list.unread': '未读',
    'projectAgent.list.running': '进行中',
    'projectAgent.list.needsYouBadge': '待你处理 {count} 项',
    'projectAgent.list.subtasks.awaiting': '{count} 项待你决定',
    'projectAgent.list.subtasks.activeOne': '1 个子任务运行中',
    'projectAgent.list.subtasks.active': '{count} 个子任务运行中',
    'projectAgent.list.subtasks.header': '进行中的子任务 ({count})',
    'projectAgent.list.subtasks.ownerOne': '{name} · 1 个子任务',
    'projectAgent.list.subtasks.owner': '{name} · {count} 个子任务',
    'projectAgent.list.subtasks.expand': '展开子任务',
    'projectAgent.list.subtasks.collapse': '收起子任务',
    'projectAgent.list.subtasks.close': '收起',
    'projectAgent.list.subtasks.summaryOne': '置顶机器人共有 1 个子任务进行中',
    'projectAgent.list.subtasks.summary': '置顶机器人共有 {count} 个子任务进行中',
    'projectAgent.list.newSheetTitle': '新建机器人',
    'projectAgent.list.bindFolder': '选择文件夹',
    'projectAgent.list.bindFolderHint': '绑定已有项目。机器人会先只读熟悉这个文件夹。',
    'projectAgent.list.blankBot': '机器人名称',
    'projectAgent.list.blankBotHint': '用这个名字新建空项目，文件夹由 Peer 在本机管理。',
    'projectAgent.list.namePlaceholder': '机器人名称',
    'projectAgent.list.nameInvalid': '这个名字不能用',
    'projectAgent.list.nameWillUse': '将使用「{name}」',
    'projectAgent.list.create': '建立',
    'projectAgent.list.creating': '正在建立',
    'projectAgent.list.createFailed': '没有建成',
    'projectAgent.list.nameExhausted': '这个名字已经用得太多了',
    'projectAgent.usageQuota.title': '额度与用量',
    'projectAgent.usageQuota.period': '统计周期',
    'projectAgent.usageQuota.days30': '近 30 天',
    'projectAgent.usageQuota.days7': '近 7 天',
    'projectAgent.usageQuota.today': '今天',
    'projectAgent.usageQuota.overview': '总览',
    'projectAgent.usageQuota.overviewTitle': '额度与预算总览',
    'projectAgent.usageQuota.limited': '余量有限',
    'projectAgent.usageQuota.quotaPending': '暂无配额数据',
    'projectAgent.usageQuota.budgetEstimate': '本月估算',
    'projectAgent.usageQuota.budgetRemaining': '余 {amount} / {limit}',
    'projectAgent.usageQuota.budgetSpend': '已用 {amount}',
    'projectAgent.usageQuota.noBudget': '尚未设置月度预算',
    'projectAgent.usageQuota.setBudget': '设置月度预算',
    'projectAgent.usageQuota.cacheRate': 'Prompt 缓存命中率',
    'projectAgent.usageQuota.cacheSummary': '缓存命中 {percent}%',
    'projectAgent.usageQuota.noCacheData': '暂无输入用量',
    'projectAgent.usageQuota.methodology': '口径说明',
    'projectAgent.usageQuota.diagnosticsHint': '完整明细与诊断见设置 → 使用统计',
    'projectAgent.usageQuota.missingPriceNote': '{count} 条用量暂无价格',
    'projectAgent.usageQuota.inspectDay': '悬停或用方向键查看每日明细',
    'projectAgent.usageQuota.engines': '运行引擎',
    'projectAgent.usageQuota.peer': 'Peer Core',
    'projectAgent.usageQuota.vendor': 'API 余额服务商',
    'projectAgent.usageQuota.peerTitle': 'Peer Core · 渠道预算与余额',
    'projectAgent.usageQuota.cliTitle': '{name} · 官方订阅窗口与活动',
    'projectAgent.usageQuota.vendorTitle': 'API 渠道 · 余额与预算',
    'projectAgent.usageQuota.logsOff': '本机统计未启用',
    'projectAgent.usageQuota.logsTitle': '尚未开启 {name} 本机日志读取',
    'projectAgent.usageQuota.logsBeforePath': '开启后仅在本机增量只读扫描',
    'projectAgent.usageQuota.logsAfterPath': '，对话与凭据均不上传。',
    'projectAgent.usageQuota.enableLogs': '开启本机统计',
    'projectAgent.usageQuota.saveFailed': '无法保存本机日志设置',
    'projectAgent.usageQuota.total': '合计 · {period}',
    'projectAgent.usageQuota.totalsNote': '{tokens} Tokens · {sessions} 个会话',
    'projectAgent.usageQuota.sessions': '{count} 个会话',
    'projectAgent.usageQuota.settings': '完整统计与预算',
    'projectAgent.usageQuota.refresh': '刷新配额',
    'projectAgent.usageQuota.resetRemaining': '距离额度重置剩余时间',
    'projectAgent.usageQuota.refreshing': '正在读取…',
    'projectAgent.usageQuota.stale': '上次读取的数据，请刷新',
    'projectAgent.usageQuota.close': '关闭',
    'projectAgent.usageQuota.unavailable': '用量暂不可读，请刷新重试。',
    'projectAgent.usageQuota.monthly': '每月窗口',
    'projectAgent.usageQuota.readingActivity': '正在读取{period}用量…',
    'projectAgent.usageQuota.observedEarlier': '上次读取 {at}',
    'projectAgent.usageQuota.channelFailures': '{count} 个渠道暂不可用（查看详情）',
    'projectAgent.usageQuota.retryChannel': '重试',
    'projectAgent.usageQuota.directoryFailed': '无法读取渠道列表',
    'projectAgent.usageQuota.status.ok': '已读取',
    'projectAgent.usageQuota.status.unsupported': '无官方额度接口',
    'projectAgent.usageQuota.status.auth_expired': '凭据已失效，请检查渠道连接',
    'projectAgent.usageQuota.status.oauth_refresh_pending': '授权刷新未完成，请重新登录',
    'projectAgent.usageQuota.status.timeout': '服务商响应超时',
    'projectAgent.usageQuota.status.lock_busy': '渠道资料正在更新',
    'projectAgent.usageQuota.status.network_error': '暂时无法读取官方额度',
    'projectAgent.usageQuota.status.identity_changed': '渠道账号或凭据已变更',
    'projectAgent.usageQuota.status.rate_limited': '服务商限制了查询频率',
    'projectAgent.usageQuota.interruptions': '{count} 次额度中断待复核',
    'projectAgent.usageQuota.budget': '月度预算',
    'projectAgent.usageQuota.balance': '官方余额',
    'projectAgent.usageQuota.spend': '官方消费',
    'projectAgent.usageQuota.window': '订阅窗口',
    'projectAgent.usageQuota.weekly': '每周窗口',
    'projectAgent.usageQuota.fiveHours': '5h 窗口',
    'projectAgent.usageQuota.session': '会话窗口',
    'projectAgent.usageQuota.steady': '节奏平稳',
    'projectAgent.usageQuota.available': '额度充足',
    'projectAgent.usageQuota.fast': '消耗较快',
    'projectAgent.usageQuota.low': '剩余额度较低',
    'projectAgent.usageQuota.partial': '部分覆盖',
    'projectAgent.usageQuota.cost': '费用',
    'projectAgent.usageQuota.currency': '图表币种',
    'projectAgent.usageQuota.catalog': '定价目录 {version} · models.dev + genai-prices',
    'projectAgent.usageQuota.subscriptionNote': '按统一模型目录 API 标价折算（订阅制参考）',
    'projectAgent.usageQuota.subscriptionTotal': '订阅参考 ≈ {amount}',
    'projectAgent.usageQuota.subscriptionEquivalent': '订阅折算参考',
    'projectAgent.usageQuota.apiActual': 'API 实耗',
    'projectAgent.usageQuota.metric': '活动指标',
    'projectAgent.usageQuota.activity': '每日活动',
    'projectAgent.usageQuota.noActivity': '此周期暂无活动',
    'projectAgent.usageQuota.noDailyCost': '此周期暂无已定价活动',
    'projectAgent.usageQuota.unknownPrice': '未定价',
    'projectAgent.usageQuota.dayTotal': '当日合计',
    'projectAgent.usageQuota.localOnly': '用量统计仅本机留存',
    'projectAgent.usageQuota.channelOverview': '渠道额度总览',
    'projectAgent.usageQuota.channelHint': '一渠道一卡 · {count} 个活跃渠道{engines}· 短板优先排序',
    'projectAgent.usageQuota.channelSection': '渠道与引擎',
    'projectAgent.usageQuota.backOverview': '返回总览',
    'projectAgent.usageQuota.effectiveAvailability': '综合可用',
    'projectAgent.usageQuota.availableBalance': '可用余额',
    'projectAgent.usageQuota.remainingBudget': '剩余预算',
    'projectAgent.usageQuota.summaryLimited': '受限于 {label} · {reset}',
    'projectAgent.usageQuota.summaryExhausted': '受限于 {label} · 额度已耗尽',
    'projectAgent.usageQuota.summaryTight': '{label}偏紧 · 剩余 {percent}%',
    'projectAgent.usageQuota.summaryHealthyWindows': '额度充足 · {count} 个窗口均健康',
    'projectAgent.usageQuota.summaryFullWindows': '额度充足 · {count} 个周期窗口满额',
    'projectAgent.usageQuota.summaryHealthyPools': '额度充足 · {count} 个子池均健康',
    'projectAgent.usageQuota.summaryBalance': '余额充足 · 剩余 {amount}',
    'projectAgent.usageQuota.summaryBudgetHealthy': '额度充足 · 月度预算健康',
    'projectAgent.usageQuota.moreWindows': '+{count} 更多窗口',
    'projectAgent.usageQuota.noChannelLedger': '该渠道暂无独立费用流水',
    'projectAgent.usageQuota.noChannelLedgerHint': '费用与 Token 趋势仍可在左侧「总览」按执行引擎查看。',
    'projectAgent.usageQuota.offlineHint': '当前未能读取该渠道实时配额，请确认网络或本机登录状态后重试。',
    'projectAgent.usageQuota.checkAgain': '重新检测',
    'projectAgent.usageQuota.checkingAgain': '正在检测…',
    'projectAgent.usageQuota.localEngines': '本机引擎',
    'projectAgent.usageQuota.drillHint': '单渠道明细 · 全部时间窗与子池统一计量',
    'projectAgent.usageQuota.loadingQuotas': '正在读取配额…',
    'projectAgent.usageQuota.emptyQuotas': '暂无渠道配额',
    'projectAgent.usageQuota.balanceMark': '余额',
    'projectAgent.usageQuota.budgetMark': '本月',
    'projectAgent.usageQuota.dailyWindow': '每日窗口',
    'projectAgent.list.columnResize': '调整列表宽度',
    'projectAgent.list.backToBots': '返回机器人',
    'projectAgent.list.close': '关闭',
    'projectAgent.quiet.handled': '已静默处理',
    'projectAgent.quiet.worked': '工作了 {time}',
    'projectAgent.quiet.commands': '已运行 {count} 条命令',
    'projectAgent.quiet.checks': '已完成 {count} 项检查',
    'projectAgent.quiet.updates': '{count} 条更新',
    'projectAgent.quiet.middle': '展开中间 {count} 条记录',
    'projectAgent.quiet.waitFailed': '守望失败',
    'projectAgent.quiet.waiting': '等待中',
    'projectAgent.quiet.until': '截至 {time}',
    'projectAgent.quiet.back': '返回工作现场',
    'projectAgent.quiet.close': '关闭',
    'projectAgent.quiet.missing': '该记录不存在或已归档',
    'projectAgent.quiet.failed': '读取失败',
    'projectAgent.quiet.github': '在 GitHub 查看',
    'projectAgent.quiet.created': '创建于',
    'projectAgent.quiet.deadline': '截止时间',
    'projectAgent.quiet.triggerMail': '跨 Bot 协同来信',
    'projectAgent.quiet.triggerReport': '协作助手回执',
    'projectAgent.quiet.triggerWait': '外部守望触发',
    'projectAgent.quiet.triggerRoutine': '定时例行任务',
    'projectAgent.quiet.triggerCoordination': '后台协调唤醒',
    'projectAgent.quiet.triggerUser': '用户对话',
    'projectAgent.quiet.waitType': '守望类型',
    'projectAgent.quiet.workflow': 'GitHub Actions 工作流',
    'projectAgent.quiet.pullRequest': 'GitHub Pull Request',
    'projectAgent.quiet.timer': '一次性定时提醒',
    'projectAgent.quiet.webhook': 'Webhook 事件',
    'projectAgent.quiet.process': '进程退出监听',
    'projectAgent.quiet.received': '已送达',
    'projectAgent.quiet.confirmed': '已确认',
    'projectAgent.quiet.pendingMail': '待投递',
    'projectAgent.quiet.complete': '已完成',
    'projectAgent.quiet.failure': '失败',
    'projectAgent.quiet.pending': '待处理',
    'projectAgent.quiet.inProgress': '进行中',
    'projectAgent.quiet.waitingTask': '等待中',
    'projectAgent.quiet.delivered': '已交付',
    'projectAgent.quiet.unknown': '暂无信息',
    'projectAgent.quiet.activity': '执行情况',
    'projectAgent.quiet.trigger': '触发来源',
    'projectAgent.quiet.tools': '工具调用 {count} 次',
    'projectAgent.quiet.task': '打开任务',
    'projectAgent.quiet.trace': '追踪引用',
    'projectAgent.quiet.correlation': '关联号',
    'projectAgent.quiet.status': '状态',
    'projectAgent.quiet.fired': '已触发',
    'projectAgent.quiet.expired': '已过期',
    'projectAgent.quiet.cancelled': '已取消',
    'projectAgent.chat.empty': '还没有对话。说一句，机器人会接着做。',
    'projectAgent.chat.loading': '正在读取对话',
    'projectAgent.chat.loadFailed': '对话没有加载出来',
    'projectAgent.handoff.mismatch': '主目录分支与任务基线不一致。可单独合回基线或推送任务分支提 PR。',
    'projectAgent.handoff.occupied': '另一工作树上的基线分支有未提交改动。请先处理改动或推送任务分支提 PR。',
    'projectAgent.handoff.missing': '未找到可合回的基线分支，请核对基线或推送任务分支。',
    'projectAgent.handoff.landed': '检测到改动已合入，可结清卡片并选择是否清理任务工作树。',
    'projectAgent.handoff.remoteMissing': '未找到可用的 origin 远端，请检查远端配置。',
    'projectAgent.handoff.pushFailed': '推送失败，请检查网络、远端权限和分支状态后重试。',
    'projectAgent.handoff.unsaved': '任务工作树有未提交改动，已保留全部文件。可选择仅结清卡片。',
    'projectAgent.handoff.occupiedClean': '基线分支或工作树正被占用，请稍后重新检查。',
    'projectAgent.handoff.merge_to_base_branch': '合回 {branch}',
    'projectAgent.handoff.publish_branch_for_pr': '推送分支提 PR',
    'projectAgent.handoff.mark_already_landed': '仅结清卡片',
    'projectAgent.handoff.clean': '结清并清理工作树',
    'projectAgent.handoff.publishedClean': '清理工作树并结清',
    'projectAgent.handoff.externalClean': '已另行合入 · 结清并清理工作树',
    'projectAgent.handoff.externalClose': '已另行合入 · 仅结清卡片',
    'projectAgent.handoff.published_branch': '已推送分支',
    'projectAgent.handoff.closed_external': '已另行合入并结清',
    'projectAgent.handoff.already_landed': '改动已合入基线',
    'projectAgent.handoff.landedElsewhere': '改动已另行合入',
    'projectAgent.handoff.delivered': '已合回',
    'projectAgent.handoff.repairing': '修复中',
    'projectAgent.handoff.discarded': '已放弃',
    'projectAgent.handoff.failure': '交付失败',
    'projectAgent.handoff.current': '主目录当前',
    'projectAgent.handoff.different': '与基线不一致',
    'projectAgent.handoff.summary': '{modified} 处修改、{untracked} 个未跟踪文件',
    'projectAgent.handoff.overflow': '更多操作',
    'projectAgent.handoff.open': '打开提 PR 链接',
    'projectAgent.handoff.copy': '复制分支名',
    'projectAgent.handoff.copied': '已复制分支名',
    'projectAgent.handoff.ancestor': '包含原提交',
    'projectAgent.handoff.equivalent': '补丁等价',
    'projectAgent.handoff.cleaned': '工作树已清理',
    'projectAgent.handoff.retained': '工作树已保留',
    'projectAgent.handoff.published': '已推送分支',
    'projectAgent.handoff.landedOn': '合入分支',
    'projectAgent.handoff.ready': '待合回改动',
    'projectAgent.handoff.paused': '合回已暂停',
    'projectAgent.handoff.conflict': '存在合并冲突',
    'projectAgent.handoff.target': '目标分支',
    'projectAgent.handoff.base': '任务基线',
    'projectAgent.handoff.unknownTarget': '未确认目标分支',
    'projectAgent.handoff.merge_now': '合回改动',
    'projectAgent.handoff.defer': '暂不合回',
    'projectAgent.handoff.later': '稍后处理',
    'projectAgent.handoff.recheck_target': '重新检查',
    'projectAgent.handoff.resolve_conflict_in_task': '让任务解决冲突',
    'projectAgent.handoff.ask_lead_bot': '让主 Bot 解冲突并合回',
    'projectAgent.handoff.leadBotDrafted': '已将解冲突合回请求填入下方输入框，可直接发送给主 Bot。',
    'projectAgent.handoff.handle_manually': '我自己处理',
    'projectAgent.handoff.discard_changes': '放弃这次改动',
    'projectAgent.handoff.confirm': '确认放弃未合回改动？',
    'projectAgent.handoff.discard': '确认放弃',
    'projectAgent.handoff.view': '查看任务',
    'projectAgent.handoff.dirty': '目标工作区有未提交改动或未完成的 Git 操作，尚未开始合并。',
    'projectAgent.handoff.counts': '目标工作区有未提交改动（{modified} 处修改、{untracked} 个未跟踪文件），尚未开始合并。',
    'projectAgent.handoff.operation': '目标工作区有未完成的 Git 操作（{operation}），尚未开始合并。',
    'projectAgent.handoff.both': '目标工作区有 {modified} 处修改、{untracked} 个未跟踪文件和未完成的 Git 操作（{operation}），尚未开始合并。',
    'projectAgent.handoff.files': '以下文件存在合并冲突，目标工作区已恢复。',
    'projectAgent.handoff.filesForBranch': '合入 {branch} 时以下文件存在合并冲突，目标工作区已恢复：',
    'projectAgent.handoff.unknownFiles': '目标工作区已恢复，暂时无法获取冲突文件列表。',
    'projectAgent.handoff.unknownFilesForBranch': '合入 {branch} 时存在合并冲突，目标工作区已恢复，暂时无法获取冲突文件列表。',
    'projectAgent.handoff.more': '+{count} 个文件',
    'projectAgent.handoff.changed': '目标或基线分支已有新提交，已为你刷新最新状态，请再试一次。',
    'projectAgent.handoff.stale': '任务合回状态已更新，已为你刷新最新操作。',
    'projectAgent.handoff.matterClosed': '该任务书已交付收口，请交由主 Bot 协助解冲突并合回。',
    'projectAgent.handoff.reconciling': '上一笔合回操作正在核对结果，请稍候重新检查。',
    'projectAgent.handoff.running': '任务仍在收尾中，请稍候再试。',
    'projectAgent.handoff.worktreeMismatch': '任务工作树或分支状态已变化，已保护现场未执行合并；请查看任务详情核对。',
    'projectAgent.handoff.cleanupFailed': '任务工作树清理未完成，文件已保留；请检查工作树状态后重试。',
    'projectAgent.handoff.leaseRequired': '当前窗口暂未持有该项目执行权，请刷新或接管后再试。',
    'projectAgent.handoff.worktree': '任务工作树有未提交改动或未完成的 Git 操作。',
    'projectAgent.handoff.evidence': '缺少候选提交的核验证据，暂时无法合回。',
    'projectAgent.handoff.securityCheck': '合回前安全扫描未通过（新增改动包含疑似敏感凭证、二进制文件或超出扫描上限），请核查改动内容。',
    'projectAgent.handoff.failed': 'Git 合并失败，请核对目标分支和任务状态。',
    'projectAgent.handoff.unknown': '暂时无法合回，请查看任务详情。',
    'projectAgent.handoff.unavailable': '卡片状态已变化或操作不可用，请刷新后重试。',
    'projectAgent.chat.cardsUnavailable': '任务状态暂不可用，已有对话仍可阅读。',
    'projectAgent.chat.recoveryDiagnostics': '诊断详情',
    'projectAgent.chat.recoveryBlocked': '机器人恢复受阻，暂未开始回复；已接收的消息会保留。',
    'projectAgent.chat.recoveryReconcile': '历史记录已恢复读取，执行仍暂停，需先核对已有任务与写入结果。',
    'projectAgent.chat.recoveryConflict': '历史任务记录冲突，已暂停执行；已接收的消息会保留。',
    'projectAgent.chat.refreshFailed': '新消息暂未刷新，已保留当前对话。',
    'projectAgent.chat.thinking': '正在思考中',
    'projectAgent.chat.waiting': '等待回复…',
    'projectAgent.chat.generating': '正在回复',
    'projectAgent.chat.reply.reconnecting': '正在恢复这次回复',
    'projectAgent.chat.reply.unconfirmed': '尚未确认这条消息的回复状态',
    'projectAgent.chat.reply.interrupted': '这次回复已中断',
    'projectAgent.chat.reply.synchronizing': '正在同步回复',
    'projectAgent.chat.reply.received': '消息已收到，等待处理进展',
    'projectAgent.chat.reply.waitingModel': '等待模型响应',
    'projectAgent.chat.recoveryReasoning': '模型设置有误，这次请求还没有发出。请在回复详情中检查模型和思考强度。',
    'projectAgent.chat.reply.refresh': '刷新状态',
    'projectAgent.chat.reply.related': '这次回复的其他过程（{count}）',
    'projectAgent.chat.reply.relatedTurn': '查看过程 {number}',
    'projectAgent.chat.reply.deliveryIssue': '消息已保存，后续处理尚未完成',
    'projectAgent.chat.activity.preparing': '正在准备下一步',
    'projectAgent.chat.activity.thinking': '正在整理思路',
    'projectAgent.chat.activity.thinkingWithOneStep': '正在整理思路 · 已推进 1 步',
    'projectAgent.chat.activity.thinkingWithSteps': '正在整理思路 · 已推进 {count} 步',
    'projectAgent.chat.activity.responding': '正在整理回复',
    'projectAgent.chat.activity.settling': '正在整理结果',
    'projectAgent.chat.activity.advancing': '正在一点一点推进',
    'projectAgent.chat.activity.prepareRead': '准备阅读 {name}',
    'projectAgent.chat.activity.readFile': '正在阅读 {name}',
    'projectAgent.chat.activity.reading': '正在阅读文件',
    'projectAgent.chat.activity.image': '正在查看图片',
    'projectAgent.chat.activity.command': '正在执行命令',
    'projectAgent.chat.activity.search': '正在查找相关内容',
    'projectAgent.chat.activity.edit': '正在调整内容',
    'projectAgent.chat.activity.verification': '正在核对结果',
    'projectAgent.chat.activity.delegating': '正在安排执行',
    'projectAgent.chat.activity.waitingSessions': '等待子任务完成',
    'projectAgent.chat.activity.work': '正在查看工作进展',
    'projectAgent.chat.activity.memory': '正在查阅项目记忆',
    'projectAgent.chat.activity.memoryUpdate': '正在更新项目记忆',
    'projectAgent.chat.activity.directory': '正在查看文件目录',
    'projectAgent.chat.activity.git': '正在查看仓库状态',
    'projectAgent.chat.activity.webSearch': '正在联网搜索',
    'projectAgent.chat.activity.webFetch': '正在查阅网页',
    'projectAgent.chat.toolLabel.read': '读取文件',
    'projectAgent.chat.toolLabel.search': '项目搜索',
    'projectAgent.chat.toolLabel.webSearch': '联网搜索',
    'projectAgent.chat.toolLabel.webFetch': '网页读取',
    'projectAgent.chat.toolLabel.edit': '编辑文件',
    'projectAgent.chat.toolLabel.command': '执行命令',
    'projectAgent.chat.toolRunning': '正在使用{tool}',
    'projectAgent.chat.toolDone': '{tool}已结束',
    'projectAgent.chat.toolFailed': '{tool} 未完成',
    'projectAgent.chat.stop': '停止生成',
    'projectAgent.chat.stopHint': '停止当前回复生成，已派发的任务继续运行',
    'projectAgent.chat.stopping': '正在停止',
    'projectAgent.chat.stopped': '生成已停止，以上内容未完成',
    'projectAgent.chat.stoppedWithRetry': '已停止当前回复；可点击重试继续。',
    'projectAgent.chat.stoppedReply': '已停止当前回复',
    'projectAgent.chat.stopFailed': '停止失败，请再试一次。',
    'projectAgent.chat.latest': '回到最新消息',
    'projectAgent.chat.restoringReading': '正在恢复原阅读位置…',
    'projectAgent.chat.readingUnavailable': '原阅读位置尚未找到或暂不可用；可继续分批查找，或回到最新消息。',
    'projectAgent.chat.restoreReading': '继续恢复阅读位置',
    'projectAgent.chat.received': '已收到',
    'projectAgent.chat.receivedWaiting': '已收到 · 等待处理',
    'projectAgent.delivery.takeover': '在桌面接管',
    'projectAgent.delivery.terminal': '当前由终端持有执行权，新消息正等待处理。',
    'projectAgent.delivery.otherHost': '另一端正在处理这个机器人的任务，新消息已排队。',
    'projectAgent.delivery.model': '当前模型不可用，新消息已安全保存等待恢复。',
    'projectAgent.delivery.blocked': '消息暂时无法送达，已经收到的消息仍会保留，请稍后重试。',
    'projectAgent.delivery.executionFailed': '上一条消息执行时遇到问题，已收到的消息仍会保留，可点击重试继续。',
    'projectAgent.delivery.commitFailed': '消息写入会话记录时受阻，已收到的消息仍会保留，请稍后重试。',
    'projectAgent.delivery.queueCorrupt': '本地消息队列需要修复，已收到的消息仍会保留，可尝试重试或导出诊断。',
    'projectAgent.delivery.storeBusy': '本机存储暂被占用，已收到的消息仍会保留，请稍后重试。',
    'projectAgent.delivery.runtimeDisconnected': '与本机引擎的连接已中断，已收到的消息仍会保留，请检查引擎状态后重试。',
    'projectAgent.delivery.runtimeAuthRequired': '当前引擎或模型尚未完成登录认证，已收到的消息仍会保留，请检查登录后重试。',
    'projectAgent.delivery.runtimeUsageLimit': '当前引擎或模型额度已用尽，已收到的消息仍会保留，请检查额度或切换引擎后重试。',
    'projectAgent.delivery.runtimeRateLimited': '当前引擎或模型触发了频率限制，已收到的消息仍会保留，请稍后重试。',
    'projectAgent.delivery.configLockBusy': '本机模型配置暂被占用。消息已保存，尚未发给模型。请稍后重试。若持续占用，请重启应用。',
    'projectAgent.delivery.accountDbBusy': '本机账户数据库暂被占用。消息已保存，尚未发给模型。请稍后重试。',
    'projectAgent.delivery.accountVersionChanged': '本机模型账户配置已变更。消息已保存，尚未发给模型。请核对当前账户后重试。',
    'projectAgent.delivery.accountUnavailable': '暂时无法读取本机模型账户状态。消息已保存，尚未发给模型。请检查模型设置后重试。',
    'projectAgent.delivery.openModelSettings': '打开模型设置',
    'projectAgent.delivery.exportDiagnostics': '导出诊断',
    'projectAgent.delivery.actionFailed': '操作未完成，请重试。',
    'projectAgent.delivery.queueUnavailable': '等待中的消息暂时无法刷新。',
    'projectAgent.delivery.truncated': '显示最近 {count} 条等待消息，共 {total} 条。',
    'projectAgent.chat.loadOlder': '查看更早消息',
    'projectAgent.chat.loadingOlder': '正在加载更早消息',
    'projectAgent.chat.olderFailed': '加载失败，重试',
    'projectAgent.chat.sending': '发送中',
    'projectAgent.chat.failed': '没有发出去',
    'projectAgent.chat.retry': '重发',
    'projectAgent.chat.continueRetry': '继续尝试',
    'projectAgent.chat.recoveryScheduled': '连接暂时中断，我会接着刚才的进度继续。',
    'projectAgent.chat.agent.open': '查看协作助手的工作',
    'projectAgent.chat.agent.queued': '已排队',
    'projectAgent.chat.agent.started': '开始工作',
    'projectAgent.chat.agent.update': '发来进展',
    'projectAgent.chat.agent.question': '发来问题',
    'projectAgent.chat.agent.answer': '发来答复',
    'projectAgent.chat.agent.reported': '结果已返回',
    'projectAgent.chat.agent.verified': '核验通过',
    'projectAgent.chat.agent.verifying': '正在核对结果',
    'projectAgent.chat.agent.verificationProgress': '正在核对结果，已检查 {count} 项依据',
    'projectAgent.chat.agent.ended': '已结束',
    'projectAgent.chat.agent.cancelled': '已取消',
    'projectAgent.chat.agent.blocked': '执行受阻',
    'projectAgent.chat.recoveryContinuing': '已安排继续主机器人的回复。',
    'projectAgent.chat.recoveryExhausted': '连接还没有恢复，已有进展已保留。你可以继续尝试，也可以先发新消息。',
    'projectAgent.chat.recoveryAuthentication': '连接的身份验证未通过。请重新登录或检查连接配置，再继续尝试。',
    'projectAgent.chat.recoveryConfiguration': '连接配置需要检查。修正后可以继续尝试，已有进展已保留。',
    'projectAgent.chat.recoveryInvalidRequest': '服务未接受这次请求。需要先检查模型或连接配置，已有进展已保留。',
    'projectAgent.chat.recoveryPermission': '继续处理需要的授权已失效。请先确认授权，已有进展已保留。',
    'projectAgent.chat.recoveryUnknownOutcome': '有操作的结果尚未确认，需要先核对，已有进展已保留。',
    'projectAgent.chat.recoveryEnded': '主机器人回复已恢复，新的回复已送达。',
    'projectAgent.chat.recoveryEarlierReply': '此前一次主机器人回复未完成，已保留在历史记录中。',
    'projectAgent.chat.recoveryCancelled': '这项工作的主机器人回复已取消。',
    'projectAgent.chat.recoveryPaused': '这项工作的主机器人回复已暂停。',
    'projectAgent.chat.childWorkContinues': '另有 {count} 项子任务仍在推进，其执行状态单独显示。',
    'projectAgent.chat.recoveryHistory': '先前的中断',
    'projectAgent.chat.recoveryAttemptFailed': '本次继续未完成，具体原因见最新进展。',
    'projectAgent.chat.recoveryEmptyResponse': '模型未返回可用内容，已有进展已保留。你可以继续尝试。',
    'projectAgent.chat.acpPermissionInterrupted': '工具未获权限，这一轮被中断。已完成的步骤已保留，可以继续尝试。',
    'projectAgent.chat.acpManagedWorktreeDenied': '受管工作树的直接写入已被阻止。',
    'projectAgent.chat.acpManagedWorktreeDetail': '本轮已中断，已完成的步骤已保留。请通过任务书与其执行者继续协作。',
    'projectAgent.chat.acpReadOnlyDetail': '当前权限只允许读取。请改用只读操作，或核对该机器人的权限设置后再继续。',
    'projectAgent.chat.acpProtectedTargetDetail': '目标路径属于受保护的位置，调用已被阻止。',
    'projectAgent.chat.acpProtectedPayloadDetail': '写入内容或工具参数疑似包含高置信凭据。',
    'projectAgent.chat.acpProtectedCommandDetail': '命令触发了安全策略拦截。',
    'projectAgent.chat.acpRuntimePolicyDetail': '当前运行时策略禁止此调用。',
    'projectAgent.chat.acpApprovalDeniedDetail': '此工具调用未获批准。',
    'projectAgent.chat.acpDeniedTool': '受阻工具为 {tool}。',
    'projectAgent.chat.acpDeniedTarget': '目标为 {target}。',
    'projectAgent.chat.acpTargetWorkspaceFile': '工作区文件',
    'projectAgent.chat.acpTargetOutsideWorkspace': '工作区外路径',
    'projectAgent.chat.acpTargetProtectedPath': '受保护路径',
    'projectAgent.chat.acpTargetManagedWorktree': '托管工作树',
    'projectAgent.chat.acpTargetGitMetadata': 'Git 元数据',
    'projectAgent.chat.acpTargetCredentialPayload': '凭据内容',
    'projectAgent.chat.acpTargetCommand': '命令',
    'projectAgent.chat.acpTargetRuntimePolicy': '运行时策略',
    'projectAgent.chat.acpEmptyReply': '模型本轮未返回正文。已有进展已保留，可以继续尝试。',
    'projectAgent.chat.acpTurnIncomplete': '外部引擎未能完整结束本轮回复，已有进展已保留，你可以继续尝试。',
    'projectAgent.chat.codexTurnFailed': '外部引擎本轮执行未能完成，已有进展已保留，请检查本机引擎状态或继续重试。',
    'projectAgent.chat.claudeTurnFailed': '外部引擎本轮执行未能完成，已有进展已保留，请检查本机引擎登录与状态后重试。',
    'projectAgent.chat.runtimeSessionMissing': '外部引擎的原生会话已失效，可重新尝试或发送消息以建立新会话继续。',
    'projectAgent.chat.runtimeAuthorityChanged': '本机引擎执行权限或会话归属已变更，已有进展已保留，请重新尝试。',
    'projectAgent.chat.runtimeAuthRequired': '外部引擎尚未完成登录或凭据已失效，请重新登录并检查引擎凭据后再试。',
    'projectAgent.chat.runtimeUsageLimit': '当前引擎的订阅额度或配额已用尽，请检查账户额度或切换引擎后继续。',
    'projectAgent.chat.runtimeRateLimited': '当前引擎触发了频率限制，已有进展已保留，请稍后继续尝试。',
    'projectAgent.chat.continuityUnavailable': '引擎已新建会话，未能带入上一段对话的上下文。',
    'projectAgent.chat.timeoutResume': '外部执行引擎恢复会话超时（{method}，等待 {elapsed} 秒，限时 {budget} 秒）',
    'projectAgent.chat.timeoutNew': '外部执行引擎创建会话超时（{method}，等待 {elapsed} 秒，限时 {budget} 秒）',
    'projectAgent.chat.timeoutWrite': '外部执行引擎写入请求超时（{method}，等待 {elapsed} 秒，限时 {budget} 秒）',
    'projectAgent.chat.timeoutResponse': '外部执行引擎响应超时（{method}，等待 {elapsed} 秒，限时 {budget} 秒）',
    'projectAgent.chat.timeoutUnknown': '外部执行引擎响应超时（阶段未知）',
    'projectAgent.chat.runtimeTurnTimeout': '外部引擎执行超时，已有进展已保留，你可以继续尝试。',
    'projectAgent.chat.runtimeTransportUnavailable': '与本机引擎的连接已中断，已有进展已保留，请检查引擎状态后重试。',
    'projectAgent.chat.runtimeModelUnavailable': '所选引擎或模型当前不可用，你可以在下方切换引擎或模型后继续。',
    'projectAgent.chat.cardActionRevisionConflict': '状态已更新，请刷新后重试。',
    'projectAgent.chat.cardActionApprovalStale': '该审批请求已更新，请以最新状态为准。',
    'projectAgent.chat.cardActionApprovalNotLive': '该审批请求已结束或失效，无需再操作。',
    'projectAgent.chat.cardActionPersistentRuleNotAllowed': '该操作不支持保存为长期规则，仅可单次或本任务放行。',
    'projectAgent.chat.cardActionRetryInFlight': '正在重试中，请稍候完成。',
    'projectAgent.chat.cardActionBrowserUploadRequired': '请先选择要上传的文件，再确认放行。',
    'projectAgent.chat.recoveryModelChanged': '当前模型或连接配置已变化，无法直接续接这次回复。已有进展已保留。',
    'projectAgent.chat.recoveryStale': '这条回复的状态已更新，请查看最新进展。',
    'projectAgent.chat.recoveryMissingCheckpoint': '已有进展缺少完整的恢复记录，需要先核对，无法直接重复执行。',
    'projectAgent.chat.unavailable': '主机器人本次回复未完成。',
    'projectAgent.chat.noProgress': '连续检查没有取得新进展，已停止重复执行。已有结果已保留。',
    'projectAgent.chat.budgetExhausted': '这项工作已达到配置的预算限制，已有进展已保留。调整限制后可继续。',
    'projectAgent.chat.budgetReady': '预算限制已调整，可以接着已有进展继续。',
    'projectAgent.chat.budgetReserved': '预算暂由另一项执行占用，已有进展已保留。',
    'projectAgent.chat.budgetAvailable': '预算占用已释放，可以接着已有进展继续。',
    'projectAgent.chat.recoveryLegacyLimit': '旧版本的执行限制曾中断这次回复，已有进展已保留。',
    'projectAgent.chat.budgetSourceSettings': '按你设置的执行预算计算。',
    'projectAgent.chat.budgetSourceStored': '按先前保存的预算计算。',
    'projectAgent.chat.budgetUnconfirmed': '暂时无法确认能否在配置的预算内继续，已有进展已保留。',
    'projectAgent.chat.budgetCostUnknown': '费用上限为 {limit} 美元。当前用量还无法确认，费用可能已产生。',
    'projectAgent.chat.budgetTokensUnknown': '用量上限为 {limit} 个 Token。当前用量还无法确认，可能已经产生消耗。',
    'projectAgent.chat.budgetUsageUnknown': '当前用量无法准确确认，暂不能在预算内继续；不会把未知用量当作零。',
    'projectAgent.chat.budgetRequests': '模型请求：已用 {used} 次，上限 {limit} 次。',
    'projectAgent.chat.budgetTools': '工具调用：已用 {used} 次，上限 {limit} 次。',
    'projectAgent.chat.budgetTokens': 'Token：已用 {used}，上限 {limit}。',
    'projectAgent.chat.budgetCost': '估算费用：已用 {used} 美元，上限 {limit} 美元。',
    'projectAgent.chat.context.error': '原始报错',
    'projectAgent.chat.replied': '已回复',
    'projectAgent.chat.disposition.answered': '已回答',
    'projectAgent.chat.disposition.merged': '已并入',
    'projectAgent.chat.disposition.stopped': '已停止',
    'projectAgent.chat.disposition.superseded': '已取代',
    'projectAgent.chat.disposition.parallel': '已并行',
    'projectAgent.chat.disposition.queued': '已排队',
    'projectAgent.chat.disposition.outOfScope': '这句话针对的是『{title}』，没有影响其他任务',
    'projectAgent.chat.quote': '引用',
    'projectAgent.chat.replyingTo': '正在回复',
    'projectAgent.chat.copyContent': '复制内容',
    'projectAgent.chat.copied': '已复制',
    'projectAgent.chat.copyFailed': '复制失败',
    'projectAgent.chat.quoteReply': '引用回复',
    'projectAgent.chat.replyThread.replied': '已回复',
    'projectAgent.chat.replyThread.countOne': '{count} 条回复',
    'projectAgent.chat.replyThread.countMany': '{count} 条回复',
    'projectAgent.chat.replyThread.previewQuote': '“{text}”',
    'projectAgent.chat.replyThread.imageFallback': '[图片]',
    'projectAgent.chat.replyThread.attachmentFallback': '[附件]',
    'projectAgent.chat.replyThread.view': '查看',
    'projectAgent.chat.replyThread.barLabel': '已回复，共 {count} 条回复，查看回复列表',
    'projectAgent.chat.replyThread.drawerTitle': '回复列表',
    'projectAgent.chat.replyThread.filterLabel': '显示范围',
    'projectAgent.chat.replyThread.filterPaired': '含 Bot 回应',
    'projectAgent.chat.replyThread.filterUserOnly': '仅我的引用',
    'projectAgent.chat.replyThread.originMeta': '原消息 · {time}',
    'projectAgent.chat.replyThread.originLabel': '原消息',
    'projectAgent.chat.replyThread.jumpOrigin': '定位原文',
    'projectAgent.chat.replyThread.expandOrigin': '展开全文',
    'projectAgent.chat.replyThread.collapseOrigin': '收起原文',
    'projectAgent.chat.replyThread.divider': '全部引用回复（按时间）',
    'projectAgent.chat.replyThread.quoteOrdinal': '第 {index} 条引用',
    'projectAgent.chat.replyThread.jump': '定位',
    'projectAgent.chat.replyThread.botFollowup': '{name} 回应',
    'projectAgent.chat.replyThread.loadedOnlyHint': '仅统计已加载的历史消息',
    'projectAgent.chat.replyThread.loadOlder': '加载更早消息',
    'projectAgent.chat.replyThread.empty': '暂无针对此消息的引用回复，可在下方直接发一条。',
    'projectAgent.chat.replyThread.unavailable': '未找到原消息，可能已被移出当前会话窗口。',
    'projectAgent.chat.replyThread.placeholder': '针对这条消息继续引用回复…',
    'projectAgent.chat.replyThread.send': '发送引用回复',
    'projectAgent.chat.replyThread.composerNote': '发送后将作为引用回复同步写入主会话，并自动更新计数',
    'projectAgent.chat.replyThread.sendFailed': '发送失败，请重试',
    'projectAgent.chat.replyThread.imagesCount': '{count} 张图片',
    'projectAgent.chat.replyThread.attachmentsCount': '{count} 个附件',
    'projectAgent.chat.detailsShort': '详情',
    'projectAgent.chat.quoteRemove': '取消引用',
    'projectAgent.chat.protocolLeakFallback': '该回复仅包含无效的工具调用格式，已自动隐藏。请重试或继续追问。',
    'projectAgent.chat.placeholder': '给 {name} 发消息',
    'projectAgent.chat.readOnlyHistory': '此对话已保留为只读历史，可从上方打开承接对话或从右下角新开对话',
    'projectAgent.chat.attach': '添加文件或图片',
    'projectAgent.chat.previewAttachment': '预览图片',
    'projectAgent.chat.removeAttachment': '移除附件',
    'projectAgent.chat.attachmentMetadataOnly': '仅文件信息 · 正文未读取',
    'projectAgent.chat.readingAttachments': '正在读取附件…',
    'projectAgent.chat.dropAttachments': '松开以添加文件或图片',
    'projectAgent.chat.send': '发送',
    'projectAgent.chat.hint': '回车发送，Shift+回车换行',
    'projectAgent.chat.source': '来源',
    'projectAgent.chat.evidence': '证据',
    'projectAgent.chat.evidenceMore': '还有 {count} 条证据',
    'projectAgent.chat.evidenceCollapse': '收起证据',
    'projectAgent.chat.process': '过程',
    'projectAgent.chat.chooseAnswer': '选择一个回答，也可以直接输入',
    'projectAgent.chat.you': '你',
    'projectAgent.process.reply': '发送回复',
    'projectAgent.process.heading': '回复过程',
    'projectAgent.trace.running': '运行中',
    'projectAgent.trace.issues': '有异常',
    'projectAgent.trace.issuesCount': '{count} 处异常',
    'projectAgent.trace.steps': '{count} 步',
    'projectAgent.trace.contextUsage': '上下文 {usage}',
    'projectAgent.trace.expand': '宽画布展开',
    'projectAgent.trace.wide': '宽画布',
    'projectAgent.trace.wideTitle': '查看完整回复过程',
    'projectAgent.trace.closeWide': '关闭宽画布',
    'projectAgent.trace.facts': '筛选记录',
    'projectAgent.trace.all': '全部 {count}',
    'projectAgent.trace.failed': '{count} 处失败',
    'projectAgent.trace.commands': '{count} 条命令和任务安排',
    'projectAgent.trace.thoughts': '{count} 段思考',
    'projectAgent.trace.search': '搜索命令、文件、报错码…',
    'projectAgent.trace.view': '过程视图',
    'projectAgent.trace.summary': '概要折叠',
    'projectAgent.trace.full': '全部事件',
    'projectAgent.trace.partYielded': '自动续跑 · 第 {n} 段',
    'projectAgent.trace.partRetry': '重试续接 · 第 {n} 段',
    'projectAgent.trace.partContinued': '续接过程 · 第 {n} 段',
    'projectAgent.trace.loadEarlier': '加载更早的续跑过程',
    'projectAgent.trace.burst': '已查看 {count} 处文件或代码定义，未作修改',
    'projectAgent.trace.empty': '没有匹配的步骤',
    'projectAgent.trace.noSteps': '没有可展示的工具步骤',
    'projectAgent.trace.model': '模型',
    'projectAgent.trace.tool': '工具',
    'projectAgent.trace.modelRequest': '模型请求',
    'projectAgent.trace.timing': '本轮用时',
    'projectAgent.trace.unmeasured': '无记录',
    'projectAgent.trace.insight': '{percent}% 耗时在模型请求（{model}）',
    'projectAgent.trace.modelUnknown': '这次回复没有模型分段计时。',
    'projectAgent.trace.engineEventTiming': '模型分段按引擎事件与工具间隙推导',
    'projectAgent.trace.partialTiming': '仅显示已有耗时记录。',
    'projectAgent.trace.error': '报错',
    'projectAgent.trace.matches': '{count} 处命中',
    'projectAgent.trace.open': '查看过程记录',
    'projectAgent.trace.runningCommand': '正在执行 {target}',
    'projectAgent.trace.runningTool': '正在执行 {tool} {target}',
    'projectAgent.process.steps': '{count} 个步骤',
    'projectAgent.process.sessions': '查询工作会话',
    'projectAgent.process.session': '查看工作会话',
    'projectAgent.process.start': '创建工作任务',
    'projectAgent.process.resume': '恢复工作任务',
    'projectAgent.process.cancel': '取消工作任务',
    'projectAgent.process.update': '调整工作安排',
    'projectAgent.process.verification': '检查验证结果',
    'projectAgent.process.memory': '处理项目记忆',
    'projectAgent.process.objective': '处理项目目标',
    'projectAgent.process.tool': '调用工具',
    'projectAgent.process.runningTitle': '正在{tool}',
    'projectAgent.process.preparingTitle': '正在准备{tool}',
    'projectAgent.process.organizing': '正在整理回复',
    'projectAgent.process.preparingReply': '正在准备回复',
    'projectAgent.process.preparing': '准备中',
    'projectAgent.process.running': '进行中',
    'projectAgent.process.stopped': '已停止',
    'projectAgent.process.awaitingContent': '模型尚未返回可展示的内容；执行步骤会出现在这里。',
    'projectAgent.process.receiving': '正在接收工具所需信息（已收到 {count} 个字符）',
    'projectAgent.process.preparingNote': '正在生成调用参数，尚未执行。',
    'projectAgent.process.runningNote': '调用正在进行，返回内容到达后会显示在这里。',
    'projectAgent.process.parameters': '调用参数',
    'projectAgent.process.output': '返回内容',
    'projectAgent.process.truncated': '已截断',
    'projectAgent.process.redacted': '已脱敏',
    'projectAgent.process.previewLimit': '内容超出预览上限。',
    'projectAgent.process.seconds': '{seconds} 秒',
    'projectAgent.process.lessThanSecond': '少于 1 秒',
    'projectAgent.process.minutes': '{minutes} 分 {seconds} 秒',
    'projectAgent.process.hours': '{hours} 小时 {minutes} 分',
    'projectAgent.taskTiming.spawned': '发起：{time}',
    'projectAgent.taskTiming.started': '开始处理：{time}',
    'projectAgent.taskTiming.ended': '结束：{time}',
    'projectAgent.taskTiming.queuedFor': '排队等待：{duration}',
    'projectAgent.process.done': '已结束',
    'projectAgent.process.failed': '未完成',
    'projectAgent.process.cancelled': '已取消',
    'projectAgent.process.noOutput': '没有返回内容。',
    'projectAgent.process.suppressed': '未发送',
    'projectAgent.process.unknown': '状态未记录',
    'projectAgent.process.sent': '已发送',
    'projectAgent.process.count': '返回 {count} 条记录',
    'projectAgent.process.technical': '技术详情',
    'projectAgent.process.input': '调用参数（最多显示 12,000 字符）',
    'projectAgent.process.result': '返回记录（最多显示 12,000 字符）',
    'projectAgent.process.empty': '本轮没有可用的过程记录',
    'projectAgent.chat.openProcess': '查看过程',
    'projectAgent.chat.memoryAutoInjected': '自动载入 {count} 条记忆',
    'projectAgent.chat.memoryUserCorrected': '已纠正 {count} 条记忆',
    'projectAgent.chat.memoryUsed': '参考了 {count} 条记忆',
    'projectAgent.chat.memoryLearned': '新记住 {count} 条',
    'projectAgent.chat.digest': '今日小结',
    'projectAgent.chat.today': '今天 {time}',
    'projectAgent.chat.earlierDay': '{date} {time}',
    'projectAgent.chat.replyTo': '回复',
    'projectAgent.chat.sessionState.stopping': '正在停止',
    'projectAgent.chat.sessionState.awaiting_outcome': '执行结果待核实',
    'projectAgent.task.coordination.heading': '调整记录',
    'projectAgent.task.coordination.replacement': '后续任务：{title}',
    'projectAgent.task.coordination.prior': '查看之前的任务',
    'projectAgent.task.coordination.applied': '调整已应用，任务进度以当前状态为准。',
    'projectAgent.task.coordination.executionQueued': '已安排继续，正在等待任务开始处理的确认。',
    'projectAgent.task.coordination.executionObserved': '任务已确认继续处理。进度和检查结果见任务详情。',
    'projectAgent.task.coordination.pending': '正在调整执行安排，已有工作会保留。',
    'projectAgent.task.coordination.unknown': '停止后有操作尚未确认结果，核实前不会重复执行。',
    'projectAgent.task.coordination.withdrawnUnknown': '委托已撤回。撤回时仍有 {count} 项历史执行结果未知；记录和成果已保留，核实前不会重复执行。',
    'projectAgent.task.coordination.blocked': '本次调整未能应用，原有记录已保留。',
    'projectAgent.task.coordination.handoff': '正在接手',
    'projectAgent.chat.sessionState.paused': '已暂停',
    'projectAgent.chat.sessionState.blocked': '隔离受阻',
    'projectAgent.chat.sessionState.queued': '排队中',
    'projectAgent.chat.sessionState.starting': '正在启动',
    'projectAgent.chat.work.heading': '关联任务',
    'projectAgent.chat.work.more': '另有 {count} 项任务',
    'projectAgent.chat.work.related': '关联任务',
    'projectAgent.chat.work.reportedState': '回复时：{status}',
    'projectAgent.chat.work.unavailable': '状态暂不可用',
    'projectAgent.chat.work.unavailableHint': '暂时无法获取最新任务状态，请打开任务查看。',
    'projectAgent.chat.work.waiting': '等待跟进',
    'projectAgent.chat.work.awaitingReport': '等待主机器人汇报结果',
    'projectAgent.chat.work.reported': '已汇报，待确认',
    'projectAgent.chat.work.awaitingReportCount': '待汇报 {count}',
    'projectAgent.chat.work.verifyingCount': '正在核对 {count} 项结果',
    'projectAgent.chat.work.verificationFailed': '核对未通过',
    'projectAgent.chat.work.resultReady': '结果待确认',
    'projectAgent.chat.work.handoff': '由 {name} 在主对话中跟进，需要你决定时会说明。',
    'projectAgent.chat.work.verifyingHint': '正在核对执行结果，结束后会在对话中告诉你。',
    'projectAgent.chat.work.open': '查看任务详情',
    'projectAgent.matter.viewExecutionTrace': '查看执行轨迹',
    'projectAgent.task.cancel': '取消任务',
    'projectAgent.task.cancelling': '正在取消…',
    'projectAgent.task.cancelFailed': '取消未完成，请重试。已有结果会保留。',
    'projectAgent.task.stopping': '正在停止…',
    'projectAgent.task.withdraw': '撤回',
    'projectAgent.task.withdrawTitle': '撤回任务',
    'projectAgent.task.withdrawing': '正在撤回…',
    'projectAgent.task.withdrawConfirm': '撤回「{title}」会将这项待签收任务移出当前列表。已生成的正文与证据会保留。',
    'projectAgent.task.keep': '保留任务',
    'projectAgent.task.withdrawFailed': '撤回未完成，请重试。已生成的正文与证据会保留。',
    'projectAgent.chat.work.background': '当前任务（{count}）',
    'projectAgent.chat.context.basis': '结果依据 · {count} 条记录',
    'projectAgent.chat.originalMessage': '查看原消息',
    'projectAgent.chat.viewOriginal': '查看原文',
    'projectAgent.chat.context.details': '回复详情',
    'projectAgent.chat.context.title': '回复详情',
    'projectAgent.chat.context.back': '返回回复详情',
    'projectAgent.chat.context.unavailable': '这条回复的详情暂时无法读取。',
    'projectAgent.chat.context.memoryUnavailable': '相关记忆暂不可用。',
    'projectAgent.drawer.inspectBack': '返回机器人资料',
    'projectAgent.drawer.evidenceUnavailable': '这条证据暂时无法读取。',
    'projectAgent.evidence.title': '回复依据',
    'projectAgent.evidence.record': '操作记录',
    'projectAgent.evidence.listHelp': '查看这条回复参考的操作记录。',
    'projectAgent.evidence.historical': '这是当时保存的操作内容。',
    'projectAgent.evidence.bodyMissing': '保留了来源，未保存详细内容',
    'projectAgent.evidence.notFound': '这条来源记录未找到',
    'projectAgent.evidence.readFailed': '暂时无法加载这条记录',
    'projectAgent.evidence.cannotVerify': '这条记录无法用于核对结论。可返回回复详情，查看其他依据。',
    'projectAgent.evidence.tryLater': '可返回回复详情后再打开。持续无法读取时，这条记录不能用于核对结论。',
    'projectAgent.evidence.emptyOutput': '这次操作没有文本输出。',
    'projectAgent.drawer.botDescription': '负责这个项目的工作协调，持续跟进任务并交还结果。',
    'projectAgent.drawer.acceptance.confirm': '由你确认',
    'projectAgent.drawer.memory.details': '记忆详情',
    'projectAgent.chat.sessionState.running': '正在运行中',
    'projectAgent.chat.sessionState.runningAwaitingOutput': '仍在执行，暂无新输出',
    'projectAgent.chat.sessionState.waiting_user': '需要你处理',
    'projectAgent.chat.sessionState.waiting_agent': '由主机器人跟进',
    'projectAgent.chat.sessionState.verifying': '正在核对结果',
    'projectAgent.chat.sessionState.result_ready': '待你确认',
    'projectAgent.chat.sessionState.accepted': '已签收',
    'projectAgent.chat.sessionState.failed': '任务失败',
    'projectAgent.chat.sessionState.cancelled': '已取消',
    'projectAgent.chat.sessionState.superseded': '已取代',
    'projectAgent.chat.verdict.passed': '结论：已验证',
    'projectAgent.chat.verdict.failed': '结论：没通过',
    'projectAgent.chat.verdict.partial': '结论：部分验证',
    'projectAgent.chat.verdict.unverifiable': '结论：无法验证',
    'projectAgent.chat.surfacingLabel': '通知方式：',
    'projectAgent.chat.surfacing.interrupt': '即时提醒',
    'projectAgent.chat.surfacing.message': '出现在对话里',
    'projectAgent.chat.surfacing.digest': '收进小结',
    'projectAgent.chat.surfacing.silent': '不打扰',
    'projectAgent.chat.approve': '批准',
    'projectAgent.chat.approvePlan': '批准计划',
    'projectAgent.chat.planApprovalPending': '待批准计划',
    'projectAgent.chat.allowOnce': '仅允许这一次',
    'projectAgent.direct.readFile': '读取文件',
    'projectAgent.direct.writeFile': '写入文件',
    'projectAgent.direct.editFile': '编辑文件',
    'projectAgent.direct.listFiles': '列出文件',
    'projectAgent.direct.searchFiles': '搜索文件',
    'projectAgent.direct.readResult': '读取工具结果',
    'projectAgent.direct.queryGit': '查询 Git',
    'projectAgent.direct.runCommand': '执行命令',
    'projectAgent.direct.stopCommand': '停止命令',
    'projectAgent.direct.webFetch': '网络读取',
    'projectAgent.direct.webSearch': '网络搜索',
    'projectAgent.direct.readSkill': '读取技能',
    'projectAgent.direct.runTool': '调用工具',
    'projectAgent.direct.awaitingApproval': '等待批准',
    'projectAgent.direct.allowOnce': '仅允许这一次',
    'projectAgent.direct.noOsSandbox': '这条命令没有系统级文件隔离保护，每次运行都需要你确认。',
    'projectAgent.direct.hookAsk': '执行前检查要求你先确认这项操作。',
    'projectAgent.direct.askAccess': '按当前权限设置，这项本机操作需要你确认。',
    'projectAgent.direct.missingReview': '缺少可审核命令详情。请拒绝此请求，再从原任务重新发起操作。',
    'projectAgent.direct.onceOnlyReason': '这次允许只对当前操作有效。',
    'projectAgent.direct.risk': '风险 {value}',
    'access.full_local_hint': '自动允许符合规则的本机操作，包括工作目录内的命令。超出范围或具有破坏性的命令仍会被拒绝。执行前检查、重新签署后的复核和后台操作的特殊规则仍然有效。目录内命令没有操作系统级的文件隔离保护。',
    'access.full_local_menu_hint': '自动允许合规本机及目录内命令（无系统级隔离，越界仍拦截）',
    'projectAgent.direct.path': '目标路径：{value}',
    'projectAgent.direct.writePreview': '写入预览：{value}',
    'projectAgent.direct.editBefore': '原片段：{value}',
    'projectAgent.direct.editAfter': '修改为：{value}',
    'projectAgent.direct.command': '命令：{value}',
    'projectAgent.direct.directory': '工作目录：{value}',
    'projectAgent.direct.defaultDirectory': '当前会话目录',
    'projectAgent.direct.target': '目标：{value}',
    'projectAgent.direct.tool': '工具：{value}',
    'projectAgent.direct.showRaw': '查看完整参数',
    'projectAgent.direct.hideRaw': '收起完整参数',
    'projectAgent.direct.oneStep': '已记录 {count} 步',
    'projectAgent.direct.steps': '已记录 {count} 步',
    'projectAgent.direct.actionCount': '{action} {count} 项',
    'projectAgent.direct.duration': '{seconds} 秒',
    'projectAgent.direct.succeeded': '已完成',
    'projectAgent.direct.legacyClaimBlocked': '此前任务的停止尚未得到确认，工具调用被工作区保护拦截。宿主会尝试自行收口已死占用；此按钮仅作诊断兜底。',
    'projectAgent.direct.legacyClaimReview': '核查工作区保护',
    'projectAgent.direct.legacyClaimRequested': '已提交宿主核查。若仍有无法证明死亡的占用，请在授权卡上确认；已死占用由宿主直接释放。',
    'projectAgent.direct.legacyClaimReleased': '这条保护已解除，可以重试原操作。',
    'projectAgent.direct.legacyClaimUnavailable': '当前宿主无法安全解除这条保护。请在原任务所属的工作区核查执行状态。',
    'projectAgent.direct.failed': '失败',
    'projectAgent.direct.skipped': '未执行',
    'projectAgent.chat.allowTask': '本任务重复此操作',
    'projectAgent.chat.allowImage': '本轮允许此图片',
    'projectAgent.chat.activity.permission': '等待你的授权',
    'projectAgent.process.awaiting_permission': '等待授权',
    'projectAgent.process.permissionTitle': '等待授权 · {tool}',
    'projectAgent.process.permissionNote': '这一步需要你的授权，尚未读取图片。请在对话中的权限卡选择允许、拒绝或取消。',
    'projectAgent.process.image': '查看图片',
    'projectAgent.chat.cancelImageRead': '取消本次读取',
    'projectAgent.chat.imageWaitLimit': '等待授权最多 5 分钟；允许后会继续这次读取。',
    'projectAgent.chat.imageTimeout': '等待授权已超时，本次没有读取图片。需要查看时可以重新发起。',
    'projectAgent.chat.imageCancelled': '本次图片读取已取消。',
    'projectAgent.chat.imageDenied': '已拒绝本次图片读取。',
    'projectAgent.chat.imageApproved': '已授权，继续本次图片读取。',
    'projectAgent.chat.approvalReceipt.title': '操作授权记录',
    'projectAgent.chat.approvalReceipt.approved': '已授权',
    'projectAgent.chat.approvalReceipt.denied': '已拒绝',
    'projectAgent.chat.approvalReceipt.cancelled': '已取消',
    'projectAgent.chat.approvalReceipt.expired': '已失效',
    'projectAgent.chat.approvalReceipt.closed': '已结束',
    'projectAgent.chat.imageUnavailable': '本次授权请求已结束，没有读取图片。需要查看时可以重新发起。',
    'projectAgent.chat.imageReadNotice': '读取这张图片并交给当前模型。选择“本轮允许”后，仅此图片可供当前机器人及其任务使用，30 分钟内有效。',
    'projectAgent.chat.approveContinue': '批准并继续',
    'projectAgent.chat.reject': '拒绝',
    'projectAgent.chat.answer': '回答',
    'projectAgent.policy.planApproval': '开工前批准计划',
    'projectAgent.policy.planApproval.never': '直接开工',
    'projectAgent.policy.planApproval.writes': '修改文件前先批准计划',
    'projectAgent.policy.planApproval.always': '所有任务先批准',
    'projectAgent.policy.acceptance.auto': '符合条件时自动签收',
    'projectAgent.policy.acceptance.confirm': '由我确认结果',
    'projectAgent.policy.models': '机器人模型',
    'projectAgent.model.defaults': '默认与档位',
    'projectAgent.model.botOnly': '本机器人',
    'projectAgent.model.nextReply': '修改用于后续回复或新任务',
    'projectAgent.model.replyLock': '回复进行中，暂不能切换模型',
    'projectAgent.model.runningReply': '本轮正在使用的模型',
    'projectAgent.model.unavailable': '选择模型',
    'projectAgent.model.select': '选择机器人模型',
    'projectAgent.model.noEffort': '无可调推理强度',
    'projectAgent.access.changed': '主机器人的权限已更改，刚才的请求已关闭。后续操作会使用新权限。',
    'projectAgent.access.label': '机器人及子任务权限',
    'projectAgent.access.scope': '适用于这个机器人及其所有子任务接下来的操作。角色限制和已明确禁止的操作仍然有效。',
    'projectAgent.access.loading': '读取权限…',
    'projectAgent.access.failed': '权限未保存或无法读取，保留原权限。请重试。',
    'projectAgent.access.retry': '重试权限',
    'projectAgent.model.saveFailed': '模型设置未保存，请重试。',
    'projectAgent.policy.modelsHint': '直接选择这个机器人的模型和推理强度。对话配置用于后续回复，任务配置用于新任务。',
    'projectAgent.policy.inherit': '跟随全局',
    'projectAgent.policy.autoPool': '已配置自动池',
    'projectAgent.policy.moreRoles': '更多角色',
    'projectAgent.policy.fewerRoles': '收起角色',
    'projectAgent.policy.scope': '可用模型范围',
    'projectAgent.policy.scope.all': '全部已配置模型',
    'projectAgent.policy.scope.restricted': '仅所选模型',
    'projectAgent.policy.localOnly': '只使用本地模型',
    'projectAgent.chat.confirmResult': '确认结果',
    'projectAgent.chat.confirmCompletion': '确认已达成',
    'projectAgent.chat.reviewReport': '查看报告',
    'projectAgent.chat.completionHint': '报告已生成，请核对以下内容。确认后继续检查；需要调整可以直接告诉我。',
    'projectAgent.chat.retryCompletion': '重试检查',
    'projectAgent.chat.completionRetryHint': '已保存你的核对结果，后续检查未能启动。可以重试检查。',
    'projectAgent.chat.resultChanged': '任务状态已变化，暂时不能确认。已刷新，请查看最新进展。',
    'projectAgent.chat.acceptReadme': '写 README',
    'projectAgent.chat.actionFailed': '操作失败，请重试',
    'projectAgent.chat.draftLoading': '正在恢复草稿…',
    'projectAgent.chat.draftSaveFailed': '草稿暂未保存，内容仍保留在此窗口。请重试；未保存的输入不会发出。',
    'projectAgent.chat.draftConflict': '另一个窗口更新了这份草稿。当前内容仍在此窗口，请复制保留后重新打开，避免覆盖另一份编辑。',
    'projectAgent.chat.inputUnconfirmed': '发送结果尚未确认，原消息已保留。',
    'projectAgent.chat.retrySameInput': '重试同一消息',
    'projectAgent.chat.restoreToDraft': '放回输入框',
    'projectAgent.chat.removePending': '移除',
    'projectAgent.chat.deletePending': '删除',
    'projectAgent.chat.confirmDiscardPending': '确认移除',
    'projectAgent.chat.cancelDiscardPending': '取消',
    'projectAgent.chat.discardUnconfirmedHint': '仅移除本地提示，若后台已收到仍会正常处理。',
    'projectAgent.chat.restoreDraftOccupied': '输入框已有草稿，请先清空或发送后再放回。',
    'projectAgent.chat.restoredUnconfirmedNotice': '已放回输入框；若原消息已送达后台，不会被撤回。',
    'projectAgent.composer.runtimeOverride.label': '本轮执行引擎',
    'projectAgent.composer.runtimeOverride.active': '本轮：{engine}',
    'projectAgent.composer.runtimeOverride.clear': '清除本轮引擎，使用默认值',
    'projectAgent.composer.runtimeOverride.checking': '正在读取引擎准入状态…',
    'projectAgent.composer.runtimeOverride.unavailable': '尚未确认此引擎可以运行。',
    'projectAgent.composer.runtimeOverride.refresh': '重新检测引擎',
    'projectAgent.chat.restoredClosedQuestionNotice': '原问题已关闭，内容已放回输入框，可直接作为新消息发送。',
    'projectAgent.chat.inputRejected': '消息未被接收，请修改后重发。',
    'projectAgent.chat.inputRejectedQuestionClosed': '原问题已关闭，未发送。',
    'projectAgent.chat.inputRejectedResourceFeedback': '引用的资源已失效，未发送。',
    'projectAgent.chat.inputRejectedTargetUnavailable': '目标会话不可用，未发送。',
    'projectAgent.chat.inputRejectedImageUnsupported': '当前引擎不支持图片附件，可切换至支持图片的引擎或移除图片后重发。',
    'projectAgent.chat.inputRejectedAttachmentMimeUnsupported': '当前引擎仅支持 PNG / JPG / WebP / GIF 图片，请转换格式或切换至 Peer Core 后重发。',
    'projectAgent.chat.inputRejectedAttachmentTooLarge': '图片体积或数量超出当前引擎限制，请压缩图片或减少张数后重发。',
    'projectAgent.chat.inputRejectedAttachmentUnsupported': '当前引擎暂不支持此类附件，请移除后重发或切换至 Peer Core。',
    'projectAgent.chat.inputRejectedRuntimeUnavailable': '当前所选引擎或模型暂不可用，请切换引擎或检查设置后重发。',
    'projectAgent.chat.inputRejectedReadonly': '当前会话已变为只读或已交接，无法继续发送，请在新会话中继续。',
    'projectAgent.chat.inputRejectedConflict': '当前会话的线程或引擎状态已变化，消息未发送，请重新发送。',
    'projectAgent.chat.inputRejectedEmpty': '消息内容为空，未发送。',
    'projectAgent.chat.inputRejectedTooLarge': '消息内容超出长度限制，请精简后再发送。',
    'projectAgent.chat.inputRejectedAttachmentInvalid': '附件数量超出限制或格式无效，请检查附件后重发。',
    'projectAgent.chat.inputRejectedMatterUnavailable': '该任务书或对应运行实例当前不可用，消息未发送。',
    'projectAgent.chat.inputRejectedBrowserSelection': '关联的浏览器页面或选区已失效，请重新选择后再发送。',
    'projectAgent.chat.composerImageUnsupportedHint': '当前引擎不支持图片附件，可在底部切换至支持图片的引擎，或移除图片后再发送。',
    'projectAgent.chat.inputDeliveryIssue': '输入已收到，后续交接未完成。请回原任务处理。',
    'projectAgent.chat.planDecisionRecord': '计划决定记录',
    'projectAgent.chat.decisionUpdating': '决定已提交，正在读取当前状态…',
    'projectAgent.chat.verificationPending': '核验尚未得出结论',
    'projectAgent.drawer.title': '机器人设置',
    'projectAgent.drawer.close': '关闭',
    'projectAgent.drawer.back': '任务列表',
    'projectAgent.drawer.sceneBack': '返回详情',
    'projectAgent.drawer.missing': '还没有',
    'projectAgent.drawer.tab.general': "通用",
    'projectAgent.drawer.tab.brain': "大脑与能力",
    'projectAgent.drawer.tab.permissions': "权限与授权",
    'projectAgent.drawer.watchDetail': "计划与守望详情",
    'projectAgent.drawer.leaseTimeline': '跨 Bot 租约时间线',
    'projectAgent.access.default': "默认执行权限（与聊天底栏同步）",
    'projectAgent.drawer.settings.proactivityHint': '调整进展与风险的提醒频率。',
    'projectAgent.drawer.settings.planApprovalHint': '设置开工前需要确认的任务范围。',
    'projectAgent.drawer.settings.acceptanceHint': '选择完成任务后的签收方式。',
    'projectAgent.drawer.settings.communicationStyleSummary': '调整回复的详略程度与表达口吻。',
    'projectAgent.drawer.settings.unknownOutcomeSummary': '执行端核对证据后决定是否释放资源。',
    'projectAgent.drawer.settings.customizeAvatar': "更换形象",
    'projectAgent.drawer.settings.workshopTitle': "小猫形象工坊",
    'projectAgent.drawer.settings.workshopDone': "完成",
    'projectAgent.drawer.settings.peerIdentity': "全局机器人",
    'projectAgent.drawer.settings.projectIdentity': "项目机器人",
    'projectAgent.drawer.settings.openGlobal': "打开全局设置",
    'projectAgent.drawer.settings.removeHint': "从工作空间移除此机器人",
    'projectAgent.drawer.settings.confirmRemove': "确认删除",
    'projectAgent.drawer.settings.cancelDelete': "取消",
    'projectAgent.drawer.settings.builtinsPermissions': "权限与授权",
    'projectAgent.capabilities.connected': "已连接",
    'projectAgent.drawer.tab.overview': '概况',
    'projectAgent.drawer.tab.tasks': '任务',
    'projectAgent.drawer.tab.objectives': '目标',
    'projectAgent.drawer.tab.capabilities': '能力',
    'projectAgent.drawer.tab.memory': '记忆',
    'projectAgent.drawer.tab.settings': '设置',
    'projectAgent.capabilities.trigger': '查看机器人可用的能力',
    'projectAgent.capabilities.triggerCount': '已配置 {count} 项能力',
    'projectAgent.capabilities.inheritedTrigger': '查看从「{bot}」继承的共享能力',
    'projectAgent.capabilities.title': '已配置的能力',
    'projectAgent.capabilities.subtitle': '该机器人派生的所有子任务自动共用这套能力。',
    'projectAgent.capabilities.inheritedTitle': '继承自「{bot}」',
    'projectAgent.capabilities.inheritedSubtitle': '子任务使用所属机器人的能力设置，无需单独添加。',
    'projectAgent.capabilities.inheritedReadOnlyHint': '这个任务只能读取内容，因此只列出可读取内容的 MCP 工具。',
    'projectAgent.capabilities.adjustOnBot': '前往机器人调整',
    'projectAgent.capabilities.resetGlobal': '恢复跟随全局',
    'projectAgent.capabilities.manageGlobal': '管理全局插件库',
    'projectAgent.capabilities.openInDrawer': '在抽屉中展开',
    'projectAgent.capabilities.group.skills': '技能',
    'projectAgent.capabilities.group.mcp': 'MCP 服务',
    'projectAgent.capabilities.group.builtin': '内置基础能力（只读）',
    'projectAgent.capabilities.builtinHint': '可用的内置操作取决于机器人的权限，以及任务能否修改内容。',
    'projectAgent.capabilities.builtin.files': '文件与代码读写',
    'projectAgent.capabilities.builtin.shell': '本地终端执行',
    'projectAgent.capabilities.builtin.web': '联网检索与抓取',
    'projectAgent.capabilities.empty.skills': '还没有安装技能，可到全局插件库安装。',
    'projectAgent.capabilities.empty.mcp': '暂未配置 MCP 服务，可前往全局插件库添加。',
    'projectAgent.capabilities.empty.inherited': '所属机器人尚未添加技能或 MCP 服务，子任务只能使用内置能力。',
    'projectAgent.capabilities.badge.workspace': '项目',
    'projectAgent.capabilities.badge.overrideOn': '单独开启',
    'projectAgent.capabilities.badge.overrideOff': '单独关闭',
    'projectAgent.capabilities.badge.globalOff': '全局关闭',
    'projectAgent.capabilities.badge.unhealthy': '连接异常',
    'projectAgent.capabilities.badge.untrusted': '未信任',
    'projectAgent.capabilities.toolsCount': '{count} 个工具',
    'projectAgent.capabilities.overviewLabel': '已配置的能力',
    'projectAgent.capabilities.overviewSummary': '{skills} 项技能 · {mcps} 个 MCP 服务',
    'projectAgent.capabilities.overviewEmpty': '仅内置基础能力',
    'projectAgent.capabilities.saveFailed': '能力配置保存失败，请稍后重试。',
    'projectAgent.capabilities.loading': '正在读取能力列表…',
    'projectAgent.drawer.folder': '绑定文件夹',
    'projectAgent.drawer.folderMissing': '文件夹不存在或已移动，重新绑定后会保留当前对话与记忆。',
    'projectAgent.drawer.rebindFolder': '重新绑定文件夹',
    'projectAgent.drawer.changeFolder': '更换文件夹',
    'projectAgent.drawer.rebinding': '正在绑定…',
    'projectAgent.drawer.rebindSuccess': '已绑定到新文件夹',
    'projectAgent.drawer.rebindError.pathTaken': '这个文件夹已经绑定给另一个机器人了。',
    'projectAgent.drawer.rebindError.notFound': '所选文件夹不存在或无法访问。',
    'projectAgent.drawer.rebindError.failed': '重新绑定失败，请稍后重试。',
    'projectAgent.drawer.noPath': '还没有文件夹',
    'projectAgent.drawer.reveal': '在访达中显示',
    'projectAgent.drawer.brief': '项目简报',
    'projectAgent.drawer.briefEmpty': '还没有项目简报',
    'projectAgent.drawer.running': '在推进的任务',
    'projectAgent.drawer.runningEmpty': '现在没有在推进的任务',
    'projectAgent.drawer.acceptance': '如何签收结果',
    'projectAgent.drawer.acceptance.auto': '自动',
    'projectAgent.drawer.acceptance.pending': '目前会自动处理签收，暂时无法为这个机器人单独设置。',
    'projectAgent.drawer.model': '对话模型',
    'projectAgent.drawer.modelEmpty': '跟随全局分工',
    'projectAgent.drawer.model.pending': '项目级模型范围还没有单独的保存接口，这里显示全局对话模型。',
    'projectAgent.drawer.tasksEmpty': '还没有任务',
    'projectAgent.drawer.showAll': '查看全部',
    'projectAgent.drawer.collapse': '收起',
    'projectAgent.drawer.group.needsYou': '需要你',
    'projectAgent.drawer.group.running': '进行中',
    'projectAgent.drawer.group.queued': '排队',
    'projectAgent.drawer.group.done': '已结束',
    'projectAgent.drawer.group.paused': '已暂停',
    'projectAgent.drawer.supersededBy': '被「{task}」取代',
    'projectAgent.drawer.resume': '恢复',
    'projectAgent.drawer.resumeFailed': '恢复失败，请稍后重试。',
    'projectAgent.drawer.replacement': '后续任务',
    'projectAgent.drawer.group.history': '历史对话',
    'projectAgent.drawer.group.classic': '历史任务',
    'projectAgent.drawer.historyEmpty': '没有可继续的历史对话',
    'projectAgent.drawer.continueHistory': '交给这个机器人继续',
    'projectAgent.drawer.historyPartial': '这段对话里有工具或附件材料，继续时不会带上。仍然交给机器人吗？',
    'projectAgent.drawer.historyPartialConfirm': '仍然继续',
    'projectAgent.drawer.historyPickBot': '选择机器人',
    'projectAgent.drawer.classicOpen': '打开原来的会话',
    'projectAgent.drawer.legacyAutomations': '自动化（旧）',
    'projectAgent.drawer.legacyAutomationsEmpty': '这个项目没有旧的自动化',
    'projectAgent.drawer.anchor': '原消息编号',
    'projectAgent.drawer.frozenModel': '执行模型',
    'projectAgent.task.frozenModel': '这项子任务已固定使用 {name}',
    'projectAgent.task.frozenModelWithEffort': '这项子任务已固定使用 {name}（思考强度：{effort}）',
    'projectAgent.task.roleDispatchedTask': '{name} · 派发任务',
    'projectAgent.task.roleGuidance': '{name} · 补充指引',
    'projectAgent.task.roleUser': '你',
    'projectAgent.task.subagent': '子 Agent',
    'projectAgent.task.subagentWithModel': '子 Agent · {model}',
    'projectAgent.task.briefMatterSummary': '按当前事项规格执行并交付结果',
    'projectAgent.task.briefSuccessCriteria': '验收标准',
    'projectAgent.task.briefTurnBudget': '轮次预算：{count} 轮',
    'projectAgent.task.briefExpand': '展开完整指令',
    'projectAgent.task.briefCollapse': '收起',
    'projectAgent.drawer.conclusion': '结论',
    'projectAgent.drawer.evidence': '证据',
    'projectAgent.drawer.progress': '最近进展',
    'projectAgent.drawer.openScene': '查看工作会话',
    'projectAgent.drawer.scene': '工作会话',
    'projectAgent.drawer.sceneMissing': '尚无工作会话',
    'projectAgent.drawer.task.created': '创建于 {time}',
    'projectAgent.drawer.task.conversation': '回到对话',
    'projectAgent.drawer.task.question': "需要你回答的问题",
    'projectAgent.drawer.task.followUp': "下一步由 {name} 跟进",
    'projectAgent.drawer.task.followUpEnded': "继续追问",
    'projectAgent.drawer.task.endedQuestion': "可以在主对话中询问结果，或补充新的要求。",
    'projectAgent.drawer.task.askEnded': "向 {name} 追问",
    'projectAgent.drawer.task.askEndedDraft': "关于「{title}」，请说明结果和判断依据。",
    'projectAgent.drawer.task.noQuestion': "需要你的决定时，{name} 会在对话中提出具体问题。这里可以查看情况，也可以询问进展。",
    'projectAgent.drawer.task.answer': "在对话中回答",
    'projectAgent.drawer.task.ask': "询问 {name} 进展",
    'projectAgent.drawer.task.askDraft': "「{title}」现在进展如何？请说明卡住的原因和下一步；如果需要我决定，请提出具体问题。",
    'projectAgent.drawer.task.draftHint': "点击后准备消息，由你确认发送。",
    'projectAgent.drawer.task.update': "{name} 最近的说明",
    'projectAgent.drawer.task.viewUpdate': "查看对话中的完整说明",
    'projectAgent.drawer.task.instructions': "内部任务指令",
    'projectAgent.drawer.task.description': '任务说明',
    'projectAgent.drawer.task.descriptionMissing': '暂未读取到任务说明，可回到对话查看原始要求。',
    'projectAgent.drawer.task.openConversation': '打开完整会话',
    'projectAgent.drawer.task.conversationUnavailable': '完整会话暂不可用',
    'projectAgent.drawer.task.openFull': '任务详情',
    'projectAgent.drawer.task.closeFull': '收起详情',
    'projectAgent.drawer.task.progressNote': '最近说明：{content}',
    'projectAgent.drawer.task.progressPending': '暂无新的进度说明。',
    'projectAgent.drawer.task.information': '任务信息',
    'projectAgent.drawer.task.readingReport': '正在读取任务资料…',
    'projectAgent.drawer.task.reportUnavailable': '任务资料暂时无法读取，请重试。',
    'projectAgent.drawer.task.reportStale': '任务资料暂时无法更新，以下为上次读取的内容。',
    'projectAgent.drawer.task.noReport': '暂无补充任务资料。',
    'projectAgent.drawer.task.id': '任务标识',
    'projectAgent.drawer.task.records': '执行记录 · {count} 条',
    'projectAgent.drawer.task.verification': '核验结果',
    'projectAgent.drawer.task.verificationScope': '这里显示对现有证据的检查结果。是否签收，请查看任务的签收状态。',
    'projectAgent.drawer.task.verificationChecks': '检查项',
    'projectAgent.drawer.task.verificationEvidence': '任务结果与证据',
    'projectAgent.drawer.task.verificationIndependent': '独立复核',
    'projectAgent.drawer.task.verificationHistory': '历史核验记录',
    'projectAgent.drawer.task.verificationHistorical': '历史记录仅供调查，不代表当前结论。',
    'projectAgent.drawer.task.verificationPassed': '通过',
    'projectAgent.drawer.task.verificationFailed': '未通过',
    'projectAgent.drawer.task.verificationMissing': '尚未核验',
    'projectAgent.drawer.task.verificationNotRequired': '无需独立核验',
    'projectAgent.drawer.task.verificationNotReviewed': '未经独立核验',
    'projectAgent.drawer.task.verificationQualityCriteria': '质量标准',
    'projectAgent.drawer.task.verificationOther': '其他检查',
    'projectAgent.drawer.task.hint.confirm': '{name} 在主对话中跟进这项工作。',
    'projectAgent.drawer.task.hint.failed': '任务未能完成。后续安排由 {name} 在主对话中说明。',
    'projectAgent.drawer.task.hint.ended': '可查看 {name} 的交付说明，或在主对话中继续追问。',
    'projectAgent.drawer.task.hint.working': '进展和结果由 {name} 在主对话中汇报。',
    'projectAgent.drawer.objective.source': '所属目标',
    'projectAgent.drawer.objective.empty': '还没有持续目标',
    'projectAgent.drawer.objective.hint': '告诉机器人你想持续推进或关注什么。',
    'projectAgent.drawer.objective.active': '进行中',
    'projectAgent.drawer.objective.paused': '已暂停',
    'projectAgent.drawer.objective.achieved': '已达成',
    'projectAgent.drawer.objective.abandoned': '已放弃',
    'projectAgent.drawer.objective.pending': '等待你确认',
    'projectAgent.drawer.objective.report_only': '只报告',
    'projectAgent.drawer.objective.propose': '先提议',
    'projectAgent.drawer.objective.act': '直接处理',
    'projectAgent.drawer.objective.autonomy': '自主档位',
    'projectAgent.drawer.objective.budget': '每日自动任务',
    'projectAgent.drawer.objective.probes': '每日检查预算',
    'projectAgent.drawer.objective.autoAccept': '允许自动签收',
    'projectAgent.drawer.objective.autoUsage': '今日自动任务 {used}/{limit}',
    'projectAgent.drawer.objective.usage': '今日检查 {used}/{limit}',
    'projectAgent.drawer.objective.watch.unavailable': '暂时无法检查',
    'projectAgent.drawer.objective.watch.auth': '登录 GitHub 后可检查 CI',
    'projectAgent.drawer.objective.watch.cli': '需要 GitHub CLI 才能检查 CI',
    'projectAgent.drawer.objective.watch.daily': '今日检查次数已达上限',
    'projectAgent.drawer.objective.watch.hourly': '本小时检查次数已达上限',
    'projectAgent.drawer.objective.watch.scope': '路径超出项目范围',
    'projectAgent.drawer.objective.watch.range': '观察范围过大，请缩小路径范围',
    'projectAgent.drawer.objective.watch.model': '未配置可用的观察模型',
    'projectAgent.drawer.objective.watch.cancelled': '检查已停止',
    'projectAgent.drawer.objective.last': '最近检查',
    'projectAgent.drawer.objective.next': '下次检查',
    'projectAgent.drawer.objective.unchecked': '尚未检查',
    'projectAgent.drawer.objective.event': '事件变化时检查',
    'projectAgent.drawer.objective.edit': '调整计划',
    'projectAgent.drawer.objective.save': '保存',
    'projectAgent.drawer.objective.cancel': '取消',
    'projectAgent.drawer.objective.pause': '暂停',
    'projectAgent.drawer.objective.resume': '恢复',
    'projectAgent.drawer.objective.reopen': '重新打开',
    'projectAgent.drawer.objective.abandon': '放弃',
    'projectAgent.drawer.objective.failed': '操作失败，请刷新后重试。',
    'projectAgent.drawer.objective.loading': '正在读取目标',
    'projectAgent.drawer.objective.title': '目标名称',
    'projectAgent.drawer.objective.outcome': '达成的样子',
    'projectAgent.drawer.objective.tasks': '关联任务',
    'projectAgent.drawer.objective.noTasks': '还没有关联任务',
    'projectAgent.drawer.objectives.body': '目标将在后续版本开放',
    'projectAgent.drawer.objectives.hint': '现在可以先通过对话交代具体任务。',
    'projectAgent.drawer.memory.empty': '还没有记忆',
    'projectAgent.drawer.memory.emptyHint': '机器人记下的项目事实、偏好和决定会显示在这里。',
    'projectAgent.drawer.memory.filterEmpty': '没有符合筛选条件的记忆',
    'projectAgent.drawer.memory.controls': '记忆设置',
    'projectAgent.drawer.memory.review.stale': '长期未使用，建议复核：{ids}',
    'projectAgent.drawer.memory.review.merge': '内容相近，建议合并：{ids}',
    'projectAgent.drawer.memory.health': '活跃 {active} · 待确认 {pending} · 冲突 {conflicts}',
    'projectAgent.drawer.memory.consolidate': '一键整理',
    'projectAgent.drawer.memory.purge': '彻底删除',
    'projectAgent.drawer.memory.purgePrompt': '彻底删除这条记忆和受管副本？此操作无法撤销。',
    'projectAgent.drawer.memory.purgeConfirm': '确认彻底删除',
    'projectAgent.drawer.memory.saved': '已保存的记忆',
    'projectAgent.drawer.memory.page': '{start}–{end} / {total}',
    'projectAgent.drawer.memory.previous': '上一页',
    'projectAgent.drawer.memory.next': '下一页',
    'projectAgent.drawer.memory.scope.project': '当前项目',
    'projectAgent.drawer.memory.scope.global': '所有项目',
    'projectAgent.drawer.memory.readonly': '可以固定、撤销、恢复和导出这些记忆',
    'projectAgent.drawer.memory.filter.kind': '种类',
    'projectAgent.drawer.memory.filter.trust': '信任',
    'projectAgent.drawer.memory.filter.status': '状态',
    'projectAgent.drawer.memory.filter.all': '全部',
    'projectAgent.drawer.memory.kind.fact': '事实',
    'projectAgent.drawer.memory.kind.preference': '偏好',
    'projectAgent.drawer.memory.review.pending': '待你确认',
    'projectAgent.drawer.memory.review.project': '仅本项目',
    'projectAgent.drawer.memory.review.global': '全局生效',
    'projectAgent.drawer.memory.review.ignore': '30 天忽略',
    'projectAgent.drawer.memory.review.learned': '刚记住',
    'projectAgent.drawer.memory.review.undo': '撤销',
    'projectAgent.drawer.memory.kind.project_preference': '项目偏好',
    'projectAgent.drawer.memory.kind.user_profile': '用户背景',
    'projectAgent.drawer.memory.kind.user_preference': '用户偏好',
    'projectAgent.drawer.memory.kind.cross_project_rule': '跨项目约定',
    'projectAgent.drawer.memory.kind.decision': '决定',
    'projectAgent.drawer.memory.kind.procedure': '流程',
    'projectAgent.drawer.memory.kind.responsibility': '职责',
    'projectAgent.drawer.memory.trust.stated': '用户说明',
    'projectAgent.drawer.memory.trust.verified': '已验证',
    'projectAgent.drawer.memory.status.active': '生效中',
    'projectAgent.drawer.memory.status.forgotten': '已撤销',
    'projectAgent.drawer.memory.sources': '来源',
    'projectAgent.drawer.memory.status.expired': '已过期',
    'projectAgent.drawer.memory.status.conflicted': '有冲突',
    'projectAgent.drawer.memory.needsReverify': '可能已过时 · 待核实',
    'projectAgent.drawer.memory.keepThis': '保留这条',
    'projectAgent.drawer.memory.pin': '固定',
    'projectAgent.drawer.memory.unpin': '取消固定',
    'projectAgent.drawer.memory.revoke': '撤销',
    'projectAgent.drawer.memory.restore': '恢复',
    'projectAgent.drawer.memory.edit': '编辑',
    'projectAgent.drawer.memory.save': '保存',
    'projectAgent.drawer.memory.exportJson': '导出 JSON',
    'projectAgent.drawer.memory.exportMarkdown': '导出 Markdown',
    'projectAgent.drawer.memory.projectSwitch': '当前项目记忆',
    'projectAgent.drawer.memory.useMemory': '全局记忆',
    'projectAgent.drawer.memory.learnPreferences': '跨项目偏好学习',
    'projectAgent.drawer.memory.autoCurate': '自动整理提炼',
    'projectAgent.drawer.memory.coveredGlobal': '全局记忆关闭，本项目中暂不生效。',
    'projectAgent.drawer.memory.coveredProject': '当前项目记忆关闭，本项目中暂不生效。',
    'projectAgent.drawer.memory.coveredCurator': '自动整理关闭，偏好学习暂不生效。',
    'projectAgent.drawer.memory.effectiveOn': '在此项目中生效',
    'projectAgent.drawer.memory.effectiveOff': '在此项目中未生效',
    'projectAgent.drawer.memory.unknown': '无法读取开关状态',
    'projectAgent.drawer.memory.applying': '正在应用设置…',
    'projectAgent.drawer.memory.appliedVersion': '当前生效版本 {version}',
    'projectAgent.drawer.memory.partial': '仅部分设置已应用。上方显示磁盘上的生效状态。',
    'projectAgent.drawer.memory.conflict': '设置已在别处修改。已刷新，请核对后重试。',
    'projectAgent.drawer.memory.commitFailed': '无法确认新设置是否已生效。请先查看当前设置，再决定是否重试。',
    'projectAgent.drawer.memory.invalidSettings': '无法读取全局记忆设置。诊断位置：settings.json → memory。',
    'projectAgent.drawer.memory.invalidProfile': '无法读取项目记忆设置。诊断位置：项目的 profile.json → memoryEnabled。',
    'projectAgent.drawer.memory.invalidScope': '无法识别当前项目。',
    'projectAgent.drawer.memory.policyUnavailable': '暂时无法确认当前生效的记忆设置。',
    'projectAgent.drawer.memory.rootPublished': '记忆已迁移。当前版本可以查看已有记忆。',
    'projectAgent.drawer.memory.rootIncomplete': '记忆仍在迁移，暂时只能查看。',
    'projectAgent.drawer.memory.rootUnsupported': '记忆档案需要更新版本的 Peer，现已设为只读。',
    'projectAgent.drawer.memory.rootInvalid': '无法读取记忆档案格式。请检查迁移状态。',
    'projectAgent.drawer.memory.rootDrift': '迁移后检测到旧格式的修改，已暂停写入以保护记忆。',
    'projectAgent.drawer.memory.disabledNotice': '常规记忆已关闭，既有档案仍保留。',
    'projectAgent.drawer.settings.name': '名字',
    'projectAgent.drawer.settings.appearance': '外观',
    'projectAgent.drawer.settings.workflow': '工作方式',
    'projectAgent.drawer.settings.runtime': '运行与全局设置',
    'projectAgent.drawer.settings.globalScope': '影响所有机器人',
    'projectAgent.drawer.settings.advancedModels': '更多角色与模型限制',
    'projectAgent.drawer.settings.save': '保存',
    'projectAgent.drawer.settings.avatar': '头像',
    'projectAgent.drawer.settings.avatarWorkshop': '小猫形象工坊',
    'projectAgent.drawer.settings.avatarAutoSaved': '已自动保存',
    'projectAgent.drawer.settings.avatarBareCoat': '素颜原色 · 点下方挑件小配饰',
    'projectAgent.drawer.settings.avatarPhoto': '自定义头像',
    'projectAgent.drawer.settings.avatarTryOn': '试穿 · {name}',
    'projectAgent.drawer.settings.avatarRemove': '卸下{name}',
    'projectAgent.drawer.settings.avatarBubbleSync': '{color} · 同步气泡',
    'projectAgent.drawer.settings.avatarColorSync': '{color} · 同步头像底色与聊天气泡',
    'projectAgent.drawer.settings.avatarHint.coat': '悬停实时预览毛色，背景随主题色联动',
    'projectAgent.drawer.settings.avatarHint.head': '悬停在上方小猫试戴，再点已选可卸下',
    'projectAgent.drawer.settings.avatarHint.neck': '悬停在上方小猫试穿，再点已选可卸下',
    'projectAgent.drawer.settings.avatarCount.coat': '{count} 款毛色',
    'projectAgent.drawer.settings.avatarCount.head': '{count} 款头饰',
    'projectAgent.drawer.settings.avatarCount.neck': '{count} 款颈饰',
    'projectAgent.drawer.settings.avatarNew': '随机搭配',
    'projectAgent.drawer.settings.avatarClearAccessories': '全部卸下',
    'projectAgent.drawer.settings.avatarTab.head': '头饰',
    'projectAgent.drawer.settings.avatarTab.neck': '颈饰',
    'projectAgent.drawer.settings.avatarHead.none': '无头饰',
    'projectAgent.drawer.settings.avatarHead.beret': '贝雷帽',
    'projectAgent.drawer.settings.avatarHead.glasses': '圆眼镜',
    'projectAgent.drawer.settings.avatarHead.beanie': '毛线帽',
    'projectAgent.drawer.settings.avatarHead.vermeer': '珍珠耳饰',
    'projectAgent.drawer.settings.avatarHead.straw': '草帽',
    'projectAgent.drawer.settings.avatarHead.headphones': '耳机',
    'projectAgent.drawer.settings.avatarHead.crown': '小皇冠',
    'projectAgent.drawer.settings.avatarNeck.none': '无颈饰',
    'projectAgent.drawer.settings.avatarNeck.bowtie': '蝴蝶结',
    'projectAgent.drawer.settings.avatarNeck.scarf': '小围巾',
    'projectAgent.drawer.settings.avatarNeck.sweater': '针织领',
    'projectAgent.drawer.settings.avatarNeck.moon': '月亮铃铛',
    'projectAgent.drawer.settings.avatarNeck.sailor': '水手领',
    'projectAgent.drawer.settings.avatarNeck.cape': '小披风',
    'projectAgent.drawer.settings.avatarColor': '主题色',
    'projectAgent.drawer.settings.avatarTab.coat': '毛色',
    'projectAgent.drawer.settings.avatarCoat.circle': '黑猫',
    'projectAgent.drawer.settings.avatarCoat.square': '三花猫',
    'projectAgent.drawer.settings.avatarCoat.pill': '暖橘猫',
    'projectAgent.drawer.settings.avatarCoat.arch': '拿铁暹罗',
    'projectAgent.drawer.settings.avatarCoat.hex': '英短蓝猫',
    'projectAgent.drawer.settings.avatarCoat.diamond': '奶牛猫',
    'projectAgent.drawer.settings.avatarCoat.triangle': '奶油布偶',
    'projectAgent.drawer.settings.avatarCoat.star': '银渐层',
    'projectAgent.drawer.settings.avatarColorImageHint': '选毛色、主题色或随机搭配可换回小猫。',
    'projectAgent.drawer.settings.avatarColor.0': '钴蓝',
    'projectAgent.drawer.settings.avatarColor.1': '珊瑚红',
    'projectAgent.drawer.settings.avatarColor.2': '琥珀橘',
    'projectAgent.drawer.settings.avatarColor.3': '薄荷绿',
    'projectAgent.drawer.settings.avatarColor.4': '薰衣草',
    'projectAgent.drawer.settings.avatarColor.5': '樱花粉',
    'projectAgent.drawer.settings.avatarColor.6': '松石青',
    'projectAgent.drawer.settings.avatarColor.7': '暖石炭',
    'projectAgent.drawer.settings.delete': '删除机器人',
    'projectAgent.drawer.settings.deleteManaged': '删除由 Peer 管理的项目文件夹',
    'projectAgent.drawer.settings.deleteConfirm': '再点一次，确认删除',
    'projectAgent.drawer.settings.concurrency': '同时处理的轮数',
    'projectAgent.drawer.settings.concurrencyHint': '所有机器人合计可同时处理 1–8 轮。每个项目最多同时运行 1 项直接修改项目的任务和 2 项只读任务。',
    'projectAgent.drawer.queuedBehind': '等待 {tasks}',
    'projectAgent.drawer.dependencyFailed': '前置任务需要处理：{tasks}',
    'projectAgent.drawer.dependencyMissing': '前置任务已缺失，请重新安排',
    'projectAgent.drawer.resourceReleaseAction': '已核对，请求解除目录写入占用',
    'projectAgent.drawer.resourceReleaseRequested': '已生成授权卡。请在卡片中确认是否解除占用。',
    'projectAgent.drawer.resourceReleaseFailed': '暂时不能请求释放：',
    'projectAgent.drawer.claimClosed': '已解除写入占用',
    'projectAgent.drawer.claimClosedUnknown': '此前调用的结果仍未确认：{calls}',
    'projectAgent.drawer.claimClosedHint': '之前的结果仍记为未知。该操作不会再次执行，也不会标为成功。',
    'projectAgent.drawer.resourceOutcomeUnknown': '暂不能写入：此前操作结果未确认',
    'projectAgent.drawer.resourceStopUnconfirmed': '排队中：正在确认此前执行已停止',
    'projectAgent.drawer.resourceRecovery': '排队中：正在核对本机资源状态',
    'projectAgent.drawer.resourceBusy': '排队中：另一任务正在使用所需目录',
    'projectAgent.drawer.resourceScope': '涉及目录',
    'projectAgent.drawer.resourceScopeFile': '涉及文件',
    'projectAgent.drawer.resourceSource': '查看此前任务',
    'projectAgent.drawer.diskSpace': '排队中：可用磁盘不足 2 GB',
    'projectAgent.drawer.isolationFailed': '排队中：隔离工作区暂不可用',
    'projectAgent.drawer.settings.autoHandoff': '通过验证并按规则签收后，自动合回项目',
    'projectAgent.drawer.settings.unknownOutcomePolicy': '如何解除结果未明的任务占用',
    'projectAgent.drawer.settings.unknownOutcomePolicy.ask': '每次询问我',
    'projectAgent.drawer.settings.unknownOutcomePolicy.botVerified': '由主机器人核对后解除占用',
    'projectAgent.drawer.settings.unknownOutcomePolicyHint': '开启后，只有本机核对得到完整证据，主机器人才可以直接解除占用，无需每次询问。任务结果仍为未知。关闭后会恢复逐次询问，已解除的占用不会重新打开。',
    'projectAgent.drawer.settings.autoHandoffHint': '默认关闭。开启后，已验证并签收的改动可自动合回本项目。',
    'projectAgent.drawer.settings.proactivity': '主动性',
    'projectAgent.drawer.settings.proactivity.inherit': '跟随全局',
    'projectAgent.drawer.settings.proactivity.quiet': '安静',
    'projectAgent.drawer.settings.proactivity.low': '少',
    'projectAgent.drawer.settings.proactivity.standard': '标准',
    'projectAgent.drawer.settings.proactivity.high': '多',
    'projectAgent.drawer.settings.proactivity.muted': '静音',
    'projectAgent.drawer.settings.communicationStyle': '沟通风格',
    'projectAgent.drawer.settings.communicationStyle.inherit': '跟随全局默认',
    'projectAgent.drawer.settings.communicationStyle.natural': '自然搭档',
    'projectAgent.drawer.settings.communicationStyle.concise': '干练直给',
    'projectAgent.drawer.settings.communicationStyle.detailed': '温和详尽',
    'projectAgent.drawer.settings.communicationStyle.technical': '专业深度',
    'projectAgent.drawer.settings.communicationStyleHint': '覆盖此机器人的默认沟通风格；选「跟随全局默认」时自动沿用设置 → 个性化中的配置。',
    'header.subtitle': 'Peer 桌面工作区',
    'status.connecting': '连接中',
    'session.cloud_only': '仅云端',
    'session.local_ready': '本地就绪',
    'session.hybrid_ready': '本机和云端均已就绪',
    'session.permission_required': '需要授权',
    'session.degraded': '部分功能受限',
    'session.offline': '离线',
    'status.cloud.not_configured': '尚未设置云端服务',
    'status.cloud.configured': '已设置云端服务',
    'status.cloud.connected': '模型服务已连接',
    'status.cloud.degraded': '云端服务的部分功能暂不可用',
    'status.localCapabilityRegistered': '已登记 {count} 项本机能力',
    'status.accessMode': '访问模式：{mode}',
    'status.git.clean': 'Git 工作区没有待提交的改动',
    'status.git.dirty': '{count} 项本地变更',
    'sidebar.noPinned': '暂无置顶任务',
    'composer.placeholder': '描述要托付的任务...',
    'composer.disabledPlaceholder': '请先配置模型，再发出第一条任务...',
    'composer.model.ceoAgent': 'Peer Agent',
    'thread.empty.title': '还没有任务',
    'thread.empty.body':
      '告诉 Peer 你想完成什么。需要本机授权时会请你确认，做完后可查看结果和依据。',
    'thread.empty.authAction': '需要先完成登录',
    'thread.empty.cloudAction': '请先连接可用的模型服务',
    'thread.loading.bootstrap': '正在准备对话并读取本机可用工具…',
    'thread.running.approvedCapability': '正在本机执行你已允许的操作…',
    'chat.conversations.title': '任务',
    'chat.conversations.refresh': '刷新',
    'chat.conversations.empty': '还没有任务。',
    'chat.conversations.new': '新任务',
    'chat.conversations.delete': '删除任务',
    'chat.conversations.confirmDelete': '确认删除这个任务？',
    'chat.conversations.pin': '固定任务',
    'chat.conversations.unpin': '取消固定',
    'chat.conversations.untitled': '未命名任务',
    'chat.conversations.messageCount': '{count}条',
    'chat.sidebar.resize': '调整侧栏宽度',
    'chat.channel.all': '全部',
    'chat.channel.web': '单人',
    'chat.channel.dingtalk': '钉钉',
    'chat.channel.dingtalk-direct': '单聊',
    'chat.channel.dingtalk-group': '群聊',
    'chat.channel.roundtable': '圆桌',
    'chat.channel.automation': '自动化',
    'chat.channel.share': '分享',
    'chat.channelEvidence.title': '消息渠道记录',
    'chat.channelEvidence.runtime': '当前运行状态',
    'chat.channelEvidence.source': '来源',
    'chat.channelEvidence.dingtalk': '钉钉消息详情',
    'chat.channelEvidence.roundtable': '圆桌消息详情',
    'chat.channelEvidence.callbacks': '外部服务的回调记录',
    'chat.channelEvidence.rawMetadata': '原始记录详情',
    'chat.channelEvidence.participant': '参与者',
    'chat.channelEvidence.boundary': '这里可以查看渠道记录。外部回调或修改仍须通过已有授权流程。',
    'chat.channelEvidence.empty': '暂无渠道记录。',
    'chat.thread.newTitle': '新任务',
    'chat.thread.stop': '停止',
    'chat.thread.empty': '选择一个任务，或直接发送消息创建新任务。',
    'chat.thread.loading': '正在载入这段会话',
    'chat.empty.title': '今天要我先处理什么？',
    'chat.empty.placeholder': '把工作交给 Peer，只在真正需要你的时候回来。',
    'chat.empty.suggestionsLabel': '常用任务',
    'chat.empty.suggestion.focus': '帮我定位这个报错并给出可验证的修复',
    'chat.empty.suggestion.todo': '规划一次跨文件改造，并标出回归风险',
    'chat.empty.suggestion.minutes': '把这次调研收成带引用的文档',
    'chat.message.streaming': '生成中...',
    'chat.message.timeline': '思考过程',
    'chat.message.timelineThinking': '正在思考',
    'chat.message.timelineDone': '思考完成',
    'chat.message.confirmRegenerate': '确定重新生成回复吗？当前回复将被替换。',
    'chat.message.confirmShare': '将创建完整会话分享，链接可被他人访问。确定分享吗？',
    'share.title': '分享设置',
    'share.description': '选择分享模式，配置后确认分享。分享链接将自动复制到剪贴板。',
    'share.modeFull': '分享整段对话',
    'share.modeFullDesc': '包含当前会话的所有消息',
    'share.modeSelect': '选择消息分享',
    'share.modeSelectDesc': '勾选要分享的消息',
    'share.modeSelectDisabled': '选择消息分享将在后续版本支持',
    'share.sectionMode': '分享范围',
    'share.sectionAccess': '访问权限',
    'share.accessPublic': '公开访问',
    'share.accessPublicDesc': '任何人通过链接即可查看',
    'share.accessAcl': '仅指定人员可访问',
    'share.accessAclDesc': '仅白名单中的工号可访问',
    'share.aclWhitelist': '允许访问的工号（逗号分隔）',
    'share.aclPlaceholder': '输入工号，多个用逗号分隔，如 246944,351282',
    'share.cancel': '取消',
    'share.confirm': '确认分享',
    'share.creating': '分享中...',
    'share.copied': '分享链接已复制到剪贴板',
    'share.aclPreparing': '正在设置访问权限…',
    'share.selectionHint': '勾选要分享的消息（已选 {count} 条）',
    'share.confirmSelection': '完成选择',
    'chat.message.confirmBranch': '从此处创建新对话分支？',
    'chat.message.confirmationPending': '等待确认：{title}',
    'chat.message.images': '图片',
    'chat.message.references': '引用',
    'chat.message.data': '结构化数据',
    'chat.message.action.copy': '复制',
    'chat.message.action.copied': '已复制',
    'chat.message.action.regenerate': '重新生成',
    'chat.message.action.branch': '分支',
    'chat.message.action.share': '分享',
    'chat.message.action.truncate': '删除后续消息',
    'chat.message.action.delete': '删除',
    'chat.message.action.unsupported': '目前只能将文字提示填入输入框。',
    'chat.message.confirmDelete': '确认删除这条消息？',
    'chat.message.confirmTruncate': '确认删除这条消息之后的所有消息？',
    'chat.message.shareCreated': '已分享：{shareUuid}',
    'chat.message.inspector': '云端消息检查',
    'chat.message.inspectorDetail': '消息详情',
    'chat.message.inspectorTrace': '处理过程',
    'chat.message.inspectorToolCalls': '工具调用',
    'chat.message.inspectorThinking': '思考过程',
    'chat.message.inspectorContext': '上下文',
    'chat.message.inspectorEmpty': '暂无数据。',
    'chat.timeline.iteration': '第 {iteration} 轮',
    'chat.timeline.toolCount': '{count} 个工具调用',
    'chat.timeline.noContent': '暂无可展开的思考记录或工具调用。',
    'chat.timeline.toolStdout': '标准输出',
    'chat.timeline.toolStderr': '错误输出',
    'chat.timeline.toolInput': '调用参数',
    'chat.timeline.hydrating': '正在加载思考记录…',
    'chat.tool.localShellExec': '本地 Bash 执行',
    'chat.tool.localShellStop': '停止本地 Bash 任务',
    'chat.skill.using': '正在使用技能',
    'chat.skill.used': '已使用技能',
    'chat.context.title': '当前会话上下文',
    'chat.context.refresh': '刷新上下文',
    'chat.context.memory': '当前工作记忆',
    'chat.context.memoryEmpty': '暂无工作记忆。',
    'chat.context.wiki': '记忆资料库',
    'chat.context.wikiEmpty': '暂无记忆资料库状态。',
    'chat.context.wikiPageCount': '{count} 页',
    'chat.context.wikiInitialize': '初始化',
    'chat.context.wikiPagesEmpty': '资料库还没有页面。',
    'chat.context.billing': '费用',
    'chat.context.billingEmpty': '暂无费用汇总。',
    'chat.context.shareTitle': '分享',
    'chat.context.share': '创建分享',
    'chat.context.shareCreated': '分享已创建：{shareUuid}',
    'chat.context.shareCreateFailed': '创建分享失败：{message}',
    'chat.context.shareEmpty': '暂无分享。',
    'chat.context.shareContinue': '继续',
    'chat.context.shareRevoke': '撤销',
    'chat.localProxy.title': '本地工具执行',
    'chat.localProxy.start': '开启本机执行连接',
    'chat.localProxy.stop': '关闭本机执行连接',
    'chat.localProxy.poll': '获取待处理任务',
    'chat.localProxy.idle': '未启动',
    'chat.localProxy.projection': '本机工具已连接',
    'chat.localProxy.probeContracts': '检查云端接口',
    'chat.localProxy.contractsPassed': '云端接口可用',
    'chat.localProxy.contractsBlocked': '有 {count} 项云端接口检查未通过',
    'chat.localProxy.contractsUnavailable': '未能完成云端接口检查',
    'chat.execution.title': '执行记录',
    'chat.execution.refresh': '刷新执行记录',
    'chat.execution.empty': '暂无执行事件。',
    'chat.execution.loadingEvidence': '正在加载执行证据...',
    'chat.execution.detail': '执行详情',
    'chat.execution.result': '最终结果',
    'chat.execution.sourceTrace': '查看来源记录',
    'chat.execution.relatedShadow': '相关影子记录（Shadow）',
    'chat.execution.recent': '最近执行',
    'chat.execution.control': '执行控制',
    'chat.execution.cancel': '取消执行',
    'chat.execution.confirmCancel': '确认取消当前云端执行？',
    'chat.execution.cancelResult': '已请求取消。是否已发出停止信号：{signalSent}',
    'chat.governance.title': '云端管理',
    'chat.governance.refresh': '刷新管理信息',
    'chat.governance.access': '访问',
    'chat.governance.spectatorEnable': '开启旁观',
    'chat.governance.spectatorDisable': '关闭旁观',
    'chat.governance.createAuth': '创建权限',
    'chat.governance.authDetail': '权限详情',
    'chat.governance.automations': '自动化',
    'chat.governance.automationEmpty': '暂无自动化对话。',
    'chat.governance.pause': '暂停',
    'chat.governance.resume': '恢复',
    'chat.governance.complete': '完成',
    'chat.governance.recover': '恢复运行',
    'chat.governance.roundtable': '圆桌',
    'chat.governance.roundtablePlaceholder': '向当前圆桌插话...',
    'chat.governance.inject': '插话',
    'chat.governance.evolution': '待审核的改进',
    'chat.governance.evolutionEmpty': '当前消息没有改进提案。',
    'chat.governance.activatePatch': '激活',
    'chat.governance.rejectPatch': '拒绝',
    'chat.governance.reviewPatch': '送交审核',
    'chat.dispatch.title': '确认任务分派',
    'chat.dispatch.refresh': '刷新分派记录',
    'chat.dispatch.pending': '待确认',
    'chat.dispatch.subtasks': '子任务',
    'chat.dispatch.decision': '确认',
    'chat.dispatch.empty': '暂无需要确认的任务安排。',
    'chat.dispatch.reason': '原因',
    'chat.dispatch.sender': '发起方',
    'chat.dispatch.feedbackPlaceholder': '填写你对这次任务安排的意见…',
    'chat.dispatch.approve': '同意派发',
    'chat.dispatch.reject': '拒绝派发',
    'chat.dispatch.approved': '已同意派发。',
    'chat.dispatch.rejected': '已拒绝派发。',
    'chat.statistics.title': '聊天统计',
    'chat.statistics.refresh': '刷新统计',
    'chat.statistics.startDate': '开始',
    'chat.statistics.endDate': '结束',
    'chat.statistics.overview': '概览',
    'chat.statistics.trends': '趋势',
    'chat.statistics.toolRanking': '工具排行',
    'chat.statistics.userRanking': '用户排行',
    'chat.statistics.realtime': '实时',
    'chat.statistics.export': '导出当前统计',
    'chat.statistics.exportFormat': '格式',
    'chat.statistics.exportJson': 'JSON',
    'chat.statistics.exportCsv': 'CSV',
    'chat.statistics.exportSaved': '已保存：{filePath}',
    'chat.statistics.exportCloudReady': '云端导出已生成：{artifact}',
    'chat.statistics.exportCloudFallback': '云端导出暂不可用，已改用本机统计。原因：{reason}',
    'chat.statistics.exportCloudEmpty': '云端返回为空。',
    'chat.statistics.exportCloudFailed': '云端导出失败。',
    'chat.statistics.exportCancelled': '已取消导出。',
    'chat.statistics.empty': '暂无统计数据。',
    'chat.studio.title': '助手工作室',
    'chat.studio.refresh': '刷新工作室',
    'chat.studio.enterChat': '打开对话',
    'chat.studio.channelPlaceholder': '选择渠道',
    'chat.studio.scene': '场景',
    'chat.studio.events': '事件',
    'chat.studio.channels': '渠道',
    'chat.studio.sessions': '对话',
    'chat.studio.enterSession': '打开对话',
    'chat.studio.enterResult': '进入结果',
    'chat.studio.empty': '工作室暂无数据。',
    'chat.openclawGovernance.title': 'OpenClaw 管理目录',
    'chat.openclawGovernance.refresh': '刷新目录',
    'chat.openclawGovernance.identityPlaceholder': '选择身份配置',
    'chat.openclawGovernance.catalog': '目录摘要',
    'chat.openclawGovernance.identityProfiles': '身份配置',
    'chat.openclawGovernance.rolePostures': '角色行为设置',
    'chat.openclawGovernance.unifiedServiceRefs': '关联服务',
    'chat.openclawGovernance.capabilityProfiles': '能力配置',
    'chat.openclawGovernance.memoryPacks': '记忆包',
    'chat.openclawGovernance.seedMemoryPacks': '初始记忆包',
    'chat.openclawGovernance.memoryBindingPolicies': '记忆关联规则',
    'chat.openclawGovernance.memoryWorkspaces': '记忆工作区',
    'chat.openclawGovernance.memorySnapshots': '记忆备份版本',
    'chat.openclawGovernance.memoryTrainingRuns': '训练记录',
    'chat.openclawGovernance.trainingScorecards': '训练评分',
    'chat.openclawGovernance.learningSamples': '学习样本',
    'chat.openclawGovernance.memoryCandidates': '待审核的记忆',
    'chat.openclawGovernance.peer-agentBackflowExports': 'Peer Agent 回流记录',
    'chat.openclawGovernance.modelPolicies': '模型使用规则',
    'chat.openclawGovernance.credentialProfiles': '凭据配置',
    'chat.openclawGovernance.evalSuites': '评估套件',
    'chat.openclawGovernance.simulationEvals': '模拟评估',
    'chat.openclawGovernance.certifications': '认证记录',
    'chat.openclawGovernance.agentReleases': '助手发布版本',
    'chat.openclawGovernance.releaseChannels': '发布渠道',
    'chat.openclawGovernance.onDutyPolicies': '值班规则',
    'chat.openclawGovernance.schedulePolicies': '排期规则',
    'chat.openclawGovernance.alertPolicies': '提醒规则',
    'chat.openclawGovernance.alertIncidents': '告警事件',
    'chat.openclawGovernance.remediationPolicies': '修复规则',
    'chat.openclawGovernance.remediationActions': '修复操作',
    'chat.openclawGovernance.humanTakeovers': '人工接手记录',
    'chat.openclawGovernance.upgradeJobs': '升级任务',
    'chat.openclawGovernance.effectiveConfig': '当前生效的配置',
    'chat.openclawGovernance.conversationConfig': '对话管理设置',
    'chat.openclawGovernance.empty': '暂无管理记录。',
    'chat.openclawWriteGate.title': 'OpenClaw 修改权限',
    'chat.openclawWriteGate.boundary': '这里可以查看各项云端操作需要的权限。目前只能查看。开放修改前，还需核对组织规则和生效配置、取得操作者确认，并记录操作原因和执行证据。',
    'chat.openclawWriteGate.governance': '管理设置的修改权限',
    'chat.openclawWriteGate.studio': '工作室的修改权限',
    'chat.openclawWriteGate.risk': '风险',
    'chat.openclawWriteGate.gates': '所需条件',
    'chat.openclawWriteGate.evidence': '执行证据',
    'chat.openclawWriteGate.blocked': '已禁用',
    'chat.memoryReview.title': '助手记忆审核',
    'chat.memoryReview.refresh': '刷新审核记录',
    'chat.memoryReview.boundaryTitle': '经验的使用范围',
    'chat.memoryReview.boundary': '个人经验默认保存在本机，不会自动成为系统指令或供其他人使用。',
    'chat.memoryReview.patches': '当前改进提案',
    'chat.memoryReview.patchReviewOnly': '这里只能查看待审核记录。将改进写入云端需要单独授权。',
    'chat.memoryReview.candidates': '待审核的记忆',
    'chat.memoryReview.simulationEvals': '模拟评估',
    'chat.memoryReview.trainingRuns': '训练记录',
    'chat.memoryReview.peer-agentBackflow': 'Peer Agent 回流记录',
    'chat.memoryReview.relatedShadow': '相关影子记录（Shadow）',
    'chat.memoryReview.empty': '暂无审核数据。',
    'chat.memoryWriteGate.title': '记忆修改权限',
    'chat.memoryWriteGate.boundary': '迁移和模拟仅限预发或本机环境。这里只列出所需权限，不会执行这些操作，也不会把个人经验自动加入云端改进提案。',
    'chat.memoryWriteGate.risk': '风险',
    'chat.memoryWriteGate.gates': '所需条件',
    'chat.memoryWriteGate.evidence': '执行证据',
    'chat.memoryWriteGate.blocked': '已禁用',
    'chat.observability.title': '云端运行记录',
    'chat.observability.refresh': '刷新运行记录',
    'chat.observability.trace': '对话处理过程',
    'chat.observability.latestMessageTrace': '最近一条消息的处理过程',
    'chat.observability.toolCalls': '工具调用',
    'chat.observability.memoryCompile': '记忆整理记录',
    'chat.observability.retryCompile': '重新整理记忆',
    'chat.observability.billingTrend': '助手费用',
    'chat.observability.thinking': '思考过程',
    'chat.observability.empty': '暂无数据。',
    'chat.confirm.approve': '允许',
    'chat.confirm.reject': '拒绝',
    'chat.agent.default': '默认模型',
    'chat.agent.refresh': '刷新助手',
    'chat.composer.placeholder': '继续交代任务或补充信息...',
    'chat.composer.suggest': '建议',
    'chat.composer.complete': '补全',
    'chat.composer.applyCompletion': '应用补全：{text}',
    'chat.composer.send': '发送',
    'chat.role.user': '用户',
    'chat.role.assistant': '助手',
    'chat.role.system': '系统',
    'chat.role.tool': '工具',
    'runtime.auth': '认证',
    'runtime.cloud': '云端服务',
    'runtime.session': '本地会话',
    'runtime.workspace': '当前工作区',
    'runtime.capabilities': '本机能力清单',
    'runtime.projects': '已登记的项目',
    'runtime.clientId': '客户端编号',
    'runtime.endpoint': '服务地址',
    'runtime.mode': '模式',
    'runtime.mode.prod': '生产',
    'runtime.mode.pre': '预发',
    'runtime.mode.custom': '自定义',
    'runtime.noEndpoint': '尚未设置服务地址',
    'runtime.noRuntimeGateway': '尚未设置运行服务的网关地址',
    'runtime.sessionId': '对话编号',
    'runtime.gitBranch': '分支 {branch}',
    'runtime.gitChanges': '{count} 项变更',
    'runtime.noCapabilities': '没有找到本机能力清单。',
    'runtime.noProjects': '没有发现本地项目。',
    'runtime.projection.publish': '接入本地工具',
    'runtime.projection.publishing': '正在接入',
    'runtime.projection.published': '本地工具已接入',
    'runtime.projection.failed': '本地工具接入失败：{message}',
    'message.assistantWorkSummary': '助手工作小结',
    'message.evidenceSummary': '证据摘要',
    'message.returnedToCloud': '已返回云端',
    'message.localOnly': '仅本地',
    'review.single': '1 个本地动作需要确认',
    'review.multiple': '{count} 个本地动作需要确认',
    'review.badge': '待确认',
    'review.allow': '允许',
    'review.allowAlways': '始终允许',
    'review.deny': '拒绝',
    'review.morePending': '还有 {count} 项',
    'review.returnEvidence': '将证据发回云端',
    'tool.waitingReview': '等待确认',
    'access.cloud_only': '仅云端',
    'access.ask_before_local': '本地执行前询问',
    'access.session_local': '本会话允许本地',
    'access.restricted_local': '受限本地',
    'access.full_local': '完全本地',
    'artifact.evidence.local': '证据摘要保存在本机。只有你明确允许，才会发回云端。',
    'artifact.evidence.returned': '证据摘要已发回云端。',
    'task.pinned.minimalLoop': '本机与云端协作',
    'task.pinned.reviewDesign': '设计确认卡片',
    'updater.badge.upToDate': '已是最新',
    'updater.badge.checking': '检查更新中…',
    'updater.badge.updateAvailable': '有新版本',
    'updater.badge.ariaHasUpdate': '有可用更新，点击查看',
    'updater.badge.downloading': '正在后台下载更新…{percent}%',
    'updater.badge.newVersion': '新版本',
    'updater.badge.install': '安装',
    'updater.badge.ready': '新版本 v{version} 已就绪',
    'updater.modal.title': '发现新版本',
    'updater.modal.checking': '正在检查更新…',
    'updater.modal.newUpdatePill': '新版本',
    'updater.modal.fromVersion': '来自 v{version}',
    'updater.modal.backgroundDownloadHint': '下载会在后台继续。完成后，可在侧边栏安装更新。',
    'updater.modal.currentVersion': '当前版本',
    'updater.modal.newVersion': '新版本',
    'updater.modal.releaseNotes': '更新内容',
    'updater.modal.noReleaseNotes': '本次更新暂无详细说明。',
    'updater.modal.update': '更新',
    'updater.modal.later': '稍后',
    'updater.modal.close': '关闭',
    'updater.modal.installing': '正在安装 {version}',
    'updater.modal.installHint': '当前工作已保存。安装完成后将自动重启，通常需要 10–30 秒。',
    'updater.modal.downloading': '正在下载更新…',
    'updater.transfer.connecting': '正在连接下载源…',
    'updater.transfer.preparing': '准备下载 · {size}',
    'updater.transfer.verifying': '正在校验安装包…',
    'updater.transfer.verifyingDetail': '正在校验完整性并准备安装…',
    'updater.transfer.verifyingHint': '即将准备就绪，完成后点击安装',
    'updater.transfer.downloadingVersion': '正在下载 v{version}',
    'updater.transfer.transferred': '已下载 {size}',
    'updater.transfer.subtitleTransferred': '已下载 {size}',
    'updater.transfer.packageSize': '约 {size}',
    'updater.transfer.hoverHint': '点击查看详情',
    'updater.transfer.hoverHintOnly': '点击查看下载详情',
    'updater.transfer.etaSeconds': '剩余约 {seconds} 秒',
    'updater.transfer.etaMinutes': '剩余约 {minutes} 分',
    'updater.transfer.etaMinutesSeconds': '剩余约 {minutes} 分 {seconds} 秒',
    'updater.transfer.backgroundHint': '下载在后台继续，关闭窗口不会中断。',
    'updater.transfer.fallbackFull': '差分包不可用，已切换为完整安装包下载',
    'updater.modal.restartNow': '立即重启安装',
    'updater.modal.openReleasePage': '打开下载页面',
    'updater.modal.upToDate': '当前已是最新版本。',
    'updater.modal.checkAgain': '重新检查',
    'updater.modal.error': '更新出错：{message}',
    'updater.settings.title': '更新',
    'updater.settings.description': '管理 Peer Agent 的更新通道与版本检查。',
    'updater.settings.channel': '更新通道',
    'updater.settings.channel.description': '选择尝鲜版（Beta）体验新功能，或选择正式版使用稳定版本。手动选择会覆盖自动判断。',
    'updater.settings.channel.auto': '自动（跟随当前版本）',
    'updater.settings.channel.beta': 'Beta（尝鲜版）',
    'updater.settings.channel.stable': '正式（稳定版）',
    'updater.badge.channel.auto': '自动',
    'updater.badge.channel.beta': 'Beta',
    'updater.badge.channel.stable': '正式',
    'updater.settings.currentVersion': '当前版本',
    'updater.settings.checkNow': '检查更新',
    'updater.settings.checking': '检查中…',
    'updater.settings.disabledHint': '开发环境下自动更新已禁用。',
    'updater.settings.help.title': '帮助与链接',
    'updater.settings.help.description': 'GitHub 仓库、反馈入口与发布说明',
    'updater.settings.help.github': 'GitHub',
    'updater.settings.help.feedback': '提交反馈',
    'updater.settings.help.releaseNotes': '发布说明',
    'header.capabilities.label': '能力',
    'header.capabilities.title': '已配置的能力',
    'header.capabilities.group.skill': '技能',
    'header.capabilities.group.mcp': 'MCP',
    'header.capabilities.group.plugin': '插件',
    'header.capabilities.group.builtin': '内置',
    'header.capabilities.builtin.localExecution': '本地执行',
    'header.capabilities.builtin.browserControl': '浏览器操作',
    'header.capabilities.builtin.webAccess': '网页访问',
    'header.capabilities.empty': '暂无已配置的能力',
    'header.capabilities.manage': '管理',
    'header.capabilities.toolCount': '{count} 个工具',
    'header.capabilities.aria': '已配置 {count} 项能力',
    'header.capabilities.status.available': '可用',
    'header.capabilities.status.needsAuth': '调用前询问',
    'header.capabilities.status.disabled': '已停用',
    'header.capabilities.status.unavailable': '不可用',
  },
  'en-US': {
    'shortcuts.title': 'Keyboard shortcuts',
    'shortcuts.description': "Manage window shortcuts and message sending.",
    'shortcuts.filter': "Filter by action or key",
    'shortcuts.resetAll': "Reset all",
    'shortcuts.reset': "Reset",
    'shortcuts.windowGroup': "General and window",
    'shortcuts.inputGroup': "Conversation and input",
    'shortcuts.navigationGroup': "Navigation and switching",
    'shortcuts.globalSearch': "Global search",
    'shortcuts.globalSearch.description': "Find bots, conversations, tasks, and memories.",
    'shortcuts.toggleSidebar': "Toggle sidebar",
    'shortcuts.toggleSidebar.description': "Show or hide the bot sidebar.",
    'shortcuts.newConversation': "New conversation",
    'shortcuts.newConversation.description': "Start a new conversation in Peer or focus the project bot composer.",
    'shortcuts.newBot': "New bot",
    'shortcuts.newBot.description': "Open the new bot panel.",
    'shortcuts.toggleDrawer': "Work panel",
    'shortcuts.toggleDrawer.description': "Open or close the current bot’s work panel.",
    'shortcuts.filterBots': "Filter sidebar bots",
    'shortcuts.filterBots.description': "Focus the sidebar filter.",
    'shortcuts.send': "Send message",
    'shortcuts.newline': "New line shortcut: {key}",
    'shortcuts.composerHint': "{send} to send, {newline} for a new line",
    'shortcuts.stop': "Stop current reply",
    'shortcuts.switchBots': "Switch to one of the first 9 bots",
    'shortcuts.history': "Back or forward",
    'shortcuts.openSettings': "Open settings",
    'shortcuts.closeLayer': "Close the current drawer or popover",
    'shortcuts.back': "Back",
    'shortcuts.forward': "Forward",
    'shortcuts.expandSidebar': "Expand sidebar",
    'shortcuts.collapseSidebar': "Collapse sidebar",
    'shortcuts.record': "Record shortcut for {action}",
    'shortcuts.recording': "Press shortcut…",
    'shortcuts.recordingHelp': "Press a shortcut combination or press Esc to cancel.",
    'shortcuts.conflict': "Conflict",
    'shortcuts.available': "Available",
    'shortcuts.loading': "Loading…",
    'shortcuts.conflictDetail': "This combination conflicts with another action. Choose different keys.",
    'shortcuts.reserved': "This combination is used by the system or a fixed action.",
    'shortcuts.invalid': "Press a supported modifier and key combination.",
    'shortcuts.saveFailed': "The shortcut could not be saved. Try again.",
    'shortcuts.retry': "Could not load shortcuts. Retry",
    'shortcuts.noMatches': "No matching shortcuts.",
    "projectAgent.chat.taskFallback": "that task",
    "projectAgent.chat.inputTooLong": "Messages support up to 100000 UTF-16 units. Shorten the draft before sending.",
    "projectAgent.background.title": "Background runs",
    "projectAgent.background.device": "This device",
    "projectAgent.background.close": "Close",
    "projectAgent.background.readFailed": "Unable to read background runs",
    "projectAgent.background.previous": " · Previous snapshot",
    "projectAgent.background.retry": "Retry",
    "projectAgent.background.loading": "Loading…",
    "projectAgent.background.unavailable": "Run record unavailable",
    "projectAgent.background.empty": "No background runs",
    "projectAgent.background.history": "Recently ended",
    "projectAgent.background.more": "Show more",
    "projectAgent.background.refresh": "Refresh status",
    "projectAgent.settings.quietStart": "Quiet hours start",
    "projectAgent.settings.quietEnd": "Quiet hours end",
    "projectAgent.settings.hour": "{label}: hour",
    "projectAgent.settings.minute": "{label}: minute",

    ...remoteAccessEn,
    ...trayEn,
    ...securityConnectivityEn,
    ...resourcesEn,
    ...workPanelEn,
    ...persistentWorkspaceEn,
    'workspace.pages': 'Outputs and documents',
    'workspace.routines': 'Automations',
    'workspace.scheduleDetails': 'Schedules and watch details',
    'workspace.vault': 'Rules & Permissions',
    'workspace.approval.allow_always': 'Always allow',
    'workspace.approval.openRule': 'View permission',
    ...globalBotEn,
    ...botBusEn,
    ...skillMarketEn,
    ...mcpEn,
    ...formsEn,
    ...recoveryEn,
    'interaction.selected': 'Selected',
    'interaction.waiting': 'Choose an option or type your reply below.',
    'interaction.working': 'Working…',
    'capabilities.type': 'Capability type',
    'capabilities.countUnknown': 'Count unavailable',
    'capabilities.connectionNotReady': 'Connection not ready',
    'capabilities.noDescription': 'No description',
    'app.newTask': 'New task',
    'searchChats.open': 'Search tasks',
    'searchChats.placeholder': 'Search tasks',
    'searchChats.section.chats': 'Tasks',
    'searchChats.section.suggested': 'Suggested',
    'searchChats.workspace.current': 'Current workspace',
    'searchChats.workspace.unassigned': 'Unassigned workspace',
    'searchChats.empty': 'No tasks found',
    'searchChats.untitled': 'Untitled',
    'app.search': 'Search',
    'app.plugins': 'Plugins',
    'app.agents': 'Agents',
    'app.automations': 'Automations',
    'app.pinned': 'Pinned',
    'app.projects': 'Projects',
    'app.settings': 'Settings',
    'app.run': 'Run',
    'app.open': 'Open',
    'app.workspaceFallback': 'current workspace',
    'account.personal': 'Personal account',
    'account.usageRemaining': 'Usage remaining',
    'appearance.title': 'Appearance',
    'appearance.subtitle': 'Adjust workspace themes, fonts, and contrast.',
    'appearance.mode': 'Theme mode',
    'appearance.mode.light': 'Light',
    'appearance.mode.dark': 'Dark',
    'appearance.mode.system': 'System',
    'appearance.palette': 'Palette',
    'appearance.quick': 'Quick appearance switch',
    'appearance.quick.black': 'Black',
    'appearance.quick.white': 'White',
    'appearance.swatches': 'Palette colors',
    'appearance.codePreview': 'Code preview',
    'appearance.editTheme': 'Edit theme',
    'appearance.scheme.light': 'Light theme',
    'appearance.scheme.dark': 'Dark theme',
    'appearance.import': 'Import',
    'appearance.copy': 'Copy',
    'appearance.copied': 'Copied',
    'appearance.copyFallback': 'Copy this theme configuration:',
    'appearance.importPrompt': 'Paste theme configuration JSON',
    'appearance.importFailed': 'Invalid theme configuration.',
    'appearance.preset': 'Preset',
    'appearance.custom': 'Custom',
    'appearance.accent': 'Accent',
    'appearance.background': 'Background',
    'appearance.foreground': 'Foreground',
    'appearance.uiFont': 'UI font',
    'appearance.codeFont': 'Code font',
    'appearance.windowMaterial': 'Window material',
    'appearance.windowMaterial.glass': 'Frosted glass',
    'appearance.windowMaterial.solid': 'Solid',
    'appearance.diffMarker': 'Diff markers',
    'appearance.diffMarker.color': 'Color',
    'appearance.diffMarker.sign': '+/- signs',
    'appearance.translucentSidebar': 'Translucent sidebar',
    'appearance.contrast': 'Contrast',
    'appearance.fontScale': 'Interface font size',
    'appearance.fontScale.small': 'Small',
    'appearance.fontScale.medium': 'Medium',
    'appearance.fontScale.large': 'Large',
    'appearance.preview': 'Live preview',
    'appearance.diffPreview': 'Diff preview',
    'appearance.deriveCustom': 'Customize from this',
    'appearance.settingsList': 'Interface & code',
    'appearance.reset': 'Reset appearance',
    'appearance.language': 'Language',
    'settings.search': 'Search settings…',
    'settings.searchEmpty': 'No matching settings',
    'settings.group.personal': 'Personal',
    'settings.group.security': 'Security & Connectivity',
    'settings.group.app': 'Application',
    'settings.nav': 'Settings navigation',
    'settings.personalization': 'Personalization',
    'settings.remote': 'Remote access',
    'settings.clearSearch': 'Clear search',
    'settings.runtimes': 'Execution Engines',
    'settings.providers': 'Model Providers',
    'settings.permissions': 'Permissions & Approvals',
    'settings.updates': 'Updates & About',
    'settings.permissions.description': 'Review and revoke standing approvals you granted to bots.',
    'settings.permissions.guidance': 'Manage access levels and browser sessions in Bot Settings → Permissions & Approvals. Find global preferences and user memory under Personal → Personalization.',
    'settings.permissions.personalize': 'Open Personalization',
    'settings.runtimes.description': 'Check the availability, version, and connection of local execution engines.',
    'settings.runtimes.instances': 'Local runtime instances',
    'settings.runtimes.providersHint': 'Peer Core uses your connected model services. External CLI and ACP engines use their own local sign-in and configuration.',
    'settings.runtimes.openProviders': 'View Model Providers',
    'settings.legacyRules.title': 'Legacy global rules',
    'settings.legacyRules.description': 'Existing global rules on this device still apply to local project bots. Edit or clear them here.',
    'settings.legacyRules.edit': 'Edit rules',
    'settings.legacyRules.clear': 'Clear draft',
    'settings.memory.title': 'Personal long-term memory',
    'settings.memory.effectiveOn': 'Currently active',
    'settings.memory.effectiveOff': 'Currently inactive',
    'settings.memory.description': 'Manage personal memory across conversations.',
    'settings.memory.manage': 'Manage memory entries',
    'settings.memory.hide': 'Hide memory entries',
    'settings.memory.unavailable': 'Global Peer memory is currently unavailable.',
    'settings.memory.globalEnabled': 'Enable personal long-term memory',
    'settings.memory.globalEnabled.hint': 'Remember stable preferences and context across conversations.',
    'settings.memory.autoCurate': 'Organize and deduplicate automatically',
    'settings.memory.autoCurate.hint': 'Consolidate duplicate entries and preserve relevant memories.',
    'settings.memory.learnPreferences': 'Learn communication preferences from chats',
    'settings.memory.learnPreferences.hint': 'Collect communication preferences as candidates for your review.',
    'settings.diagnostics.title': 'Export a redacted diagnostic report',
    'settings.diagnostics.description': 'Save a runtime snapshot for troubleshooting. The report omits secrets, absolute project paths, and conversation text.',
    'settings.diagnostics.export': 'Export JSON',
    'settings.diagnostics.busy': 'Exporting diagnostics…',
    'settings.diagnostics.saved': 'Diagnostics exported',
    'settings.diagnostics.cancelled': 'Export cancelled',
    'settings.diagnostics.failed': 'Export failed. Try again.',
    'settings.general': 'General',
    'settings.backToChat': 'Back to chat',
    'settings.appearance.description': 'Choose light, dark, or follow system preference.',
    'settings.language.description': 'The language used in menus, buttons and settings.',
    'settings.general.description': 'Make Peer work the way you do.',
    'settings.general.loadFailed': 'Could not load current settings. Please reopen Settings.',
    'settings.general.interfaceAndLanguage': 'Interface & language',
    'settings.general.interfaceAndLanguage.description': 'Choose a familiar starting point and language.',
    'settings.replyLanguage': 'Reply language',
    'settings.bots.title': 'Notifications & rhythm',
    'settings.bots.description': 'Hear from Peer when you are needed; let it work quietly otherwise.',
    'settings.bots.proactivity': 'How often to speak up',
    'settings.bots.proactivity.description': 'Choose how often bots report progress and follow up.',
    'settings.bots.proactivity.quiet': 'Quiet',
    'settings.bots.proactivity.low': 'Low',
    'settings.bots.proactivity.standard': 'Standard',
    'settings.bots.proactivity.high': 'High',
    'settings.bots.quietHours': 'Quiet hours',
    'settings.bots.quietHours.description': 'During these hours, notifications become unread messages unless something needs you.',
    'settings.bots.quietFrom': 'From',
    'settings.bots.quietUntil': 'Until',
    'settings.bots.digestTime': 'Daily summary',
    'settings.bots.digestTime.description': 'At this time, held notes become one message.',
    'settings.bots.interactiveResults': 'Interactive results preview (OpenUI)',
    'settings.bots.interactiveResults.description': 'Allow delegated work sessions to publish local filterable tables, charts, and calculators in Desktop (terminal still renders text fallback).',
    'settings.replyLanguage.description': 'The language bots use when talking with you.',
    'settings.replyLanguage.followInterface': 'Follow interface language',
    'settings.replyLanguage.auto': 'Auto (match the question)',
    'settings.replyLanguage.autoShort': 'Match the question',
    'settings.git': 'Git',
    'settings.git.branchNaming': 'Branch naming',
    'settings.git.branchPrefix': 'Branch prefix',
    'settings.git.branchPrefix.description': 'Name prefix used when the agent creates Git branches, e.g. PeerAgent/.',
    'settings.fallbackVision': 'Image recognition settings',
    'settings.fallbackVision.description': 'Used when the main model cannot read images.',
    'settings.fallbackVision.none': 'No fallback model',
    'settings.fallbackVision.strippedHint': 'This model cannot read images; only text was sent. Choose an image fallback model in Providers settings.',
    'settings.config': 'Configuration',
    'settings.config.description': 'Export your skills, permission rules and UI settings to restore on another device. Login state and device identity are not exported.',
    'settings.config.export': 'Export',
    'settings.config.import': 'Import',
    'settings.config.exported': 'Exported {count} item(s) to {dir}',
    'settings.config.imported': 'Imported {count} item(s); restart to apply',
    'settings.config.canceled': 'Canceled',
    'settings.config.failed': 'Operation failed',
    'settings.usage': 'Usage',
    'settings.usage.description': 'Aggregate token usage across conversations and estimate cost from current model prices. Heatmap and trend use the request log (starts after logging was enabled).',
    'settings.usage.loading': 'Loading…',
    'settings.usage.refresh': 'Refresh',
    'settings.usage.loadFailed': 'Failed to load usage stats',
    'settings.usage.totalTokens': 'Total tokens',
    'settings.usage.estimatedCost': 'Estimated cost',
    'settings.usage.conversations': 'Conversations',
    'settings.usage.inputTokens': 'Input tokens',
    'settings.usage.outputTokens': 'Output tokens',
    'settings.usage.cacheTokens': 'Cache tokens',
    'settings.usage.cacheSplit': 'read {read} · write {write}',
    'settings.usage.note': 'Cost is estimated from the model currently bound to each conversation (USD / 1M tokens). After a model switch, historical usage is re-priced with the current rates.',
    'settings.usage.unpricedNote': '{count} conversation(s) lack pricing and are excluded from cost totals.',
    'settings.usage.byProvider': 'By provider',
    'settings.usage.byModel': 'By model',
    'settings.usage.byRole': 'By role',
    'settings.usage.showByRole': 'View by role',
    'settings.usage.breakdown': 'Usage breakdown',
    'settings.usage.breakdown.currentRate': 'Current rate ${rate} / 1M tokens',
    'settings.usage.breakdown.averageRate': 'Average per million tokens · {rate}',
    'settings.usage.col.role': 'Role',
    'modelRouting.nav': 'Engine & Model Routing',
    'modelRouting.title': 'Engine & Model Routing',
    'modelRouting.description': 'Choose a tier or a specific model for each kind of work. Ordinary chat still uses the model selected in the conversation.',
    'modelRouting.singleModel': 'Roles share the available model, but can use different reasoning efforts.',
    'modelRouting.noModel': 'No usable model',
    'modelRouting.tiers': 'Tiers',
    'modelRouting.roles': 'Roles',
    'modelRouting.primary': 'Primary',
    'modelRouting.modeLabel': 'Selection mode',
    'modelRouting.targetLabel': 'Tier / model',
    'modelRouting.chooseModel': 'Choose a model',
    'modelRouting.modelUnavailable': 'Previous model unavailable. Choose again.',
    'modelRouting.followingTier': 'Following the {tier} tier',
    'modelRouting.checkTier': 'No eligible model in this tier. Check its configuration above.',
    'modelRouting.checkFixed': 'The selected model is unavailable or ineligible. Choose again.',
    'modelRouting.parameters': 'Reasoning / channel',
    'modelRouting.channel': 'Request channel',
    'modelRouting.channelFast': 'Fast',
    'modelRouting.channelNormal': 'Normal',
    'modelRouting.channelUnavailable': 'Unavailable',
    'modelRouting.inheritedValue': 'Follow tier · {value}',
    'modelRouting.chooseCandidates': 'Choose an available model first.',
    'modelRouting.noSharedEffort': 'Selected models declare no shared reasoning effort.',
    'modelRouting.fastUnsupported': 'Fast requires a supported ChatGPT / Grok subscription connection. Some selected candidates do not support it.',
    'modelRouting.fallbacks': 'Fallbacks',
    'modelRouting.addFallback': 'Add fallback',
    'modelRouting.moveUp': 'Move up',
    'modelRouting.moveDown': 'Move down',
    'modelRouting.remove': 'Remove',
    'modelRouting.mode.tier': 'Follow tier',
    'modelRouting.mode.fixed': 'Fixed model',
    'modelRouting.mode.auto': 'Automatic',
    'modelRouting.pool': 'Pool',
    'modelRouting.poolInvalid': 'An automatic pool needs at least one model that meets the role.',
    'modelRouting.resolved': 'Resolved',
    'modelRouting.reasoning': 'Reasoning effort',
    'modelRouting.reasoningDefault': 'Model default',
    'modelRouting.reasoningInvalid': 'Unsupported by current candidates',
    'modelRouting.reasoningNoCommon': 'No shared effort level. Choose a fixed model to configure its effort.',
    'modelRouting.unresolved': 'No usable model',
    'modelRouting.preferDifferentFamily': 'Prefer a different family for verification',
    'modelRouting.spendCap': 'Daily spend cap (USD)',
    'modelRouting.spendExceeded': 'This role has reached its daily spend cap',
    'modelRouting.essentialSpend': 'Over today’s cap. This work still continues, and you will be asked when it needs you',
    'modelRouting.tier.strong': 'Strong',
    'modelRouting.tier.fast': 'Fast',
    'modelRouting.tier.economy': 'Economy',
    'modelRouting.tier.vision': 'Vision',
    'modelRouting.role.project_agent': 'Project agent',
    'modelRouting.role.session_worker': 'Task worker',
    'modelRouting.role.explorer': 'Explorer',
    'modelRouting.role.verifier': 'Verifier',
    'modelRouting.role.visual_verifier': 'Visual review',
    'modelRouting.role.memory_curator': 'Memory curator',
    'modelRouting.role.objective_probe': 'Objective probe',
    'modelRouting.role.compactor': 'Compactor',
    'modelRouting.role.input_predictor': 'Input suggestions',
    'inputPrediction.statusReady': 'Suggestions are ready and appear when input conditions allow.',
    'inputPrediction.statusDisabled': 'Input suggestions are off.',
    'inputPrediction.statusBudget': 'Today’s suggestion request or token limit has been reached.',
    'inputPrediction.statusUsage': 'Usage records are unavailable. Suggestions are paused.',
    'inputPrediction.statusProvider': 'The last prediction was unsuccessful. Check the model connection; normal typing is unaffected.',
    'inputPrediction.usage': 'Today’s requests / tokens',
    'inputPrediction.estimated': 'includes conservative estimates',
    'inputPrediction.title': 'Smart input suggestions',
    'inputPrediction.description': 'Suggest a message from the conversation. Press Tab or Right Arrow to add it to your draft.',
    'inputPrediction.enabled': 'Enable smart input suggestions',
    'inputPrediction.nextDisclosure': 'Suggest the next message and complete what you are typing. Suggestions are never sent automatically.',
    'inputPrediction.model': 'Suggestion model',
    'inputPrediction.modelHelp': 'Your current conversation and unsent draft will be shared with this model. Choose a responsive model.',
    'inputPrediction.noModels': 'Add a model in Providers, then choose it for input suggestions.',
    'inputPrediction.chooseModel': 'Choose a suggestion model',
    'inputPrediction.routing': 'Use the configured model role',
    'inputPrediction.continuation': 'Complete unsent drafts',
    'inputPrediction.draftDisclosure': 'When enabled, your current unsent draft is also shared with the suggestion model. You can turn this off at any time.',
    'inputPrediction.requestLimit': 'Daily suggestion request limit',
    'inputPrediction.tokenLimit': 'Daily token limit',
    'inputPrediction.limitHelp': 'Shared across projects on this device. Zero pauses suggestions. Cancelled requests may still incur usage.',
    'inputPrediction.project': 'Allow input suggestions in this project',
    'inputPrediction.accept': 'Accept suggestion',
    'inputPrediction.available': 'Input suggestion available. Accept or ignore:',
    'modelRouting.reason.vision': 'Cannot see images',
    'modelRouting.reason.tools': 'Cannot use tools',
    'modelRouting.reason.structured': 'Cannot return structured output',
    'modelRouting.reason.context': 'Context window is too short',
    'modelRouting.loadFailed': 'Could not load model routing',
    'modelRouting.saveFailed': 'Could not save model routing',
    'settings.usage.emptyGroup': 'No grouped usage yet',
    'settings.usage.col.provider': 'Provider',
    'settings.usage.col.model': 'Model',
    'settings.usage.col.conversations': 'Chats',
    'settings.usage.col.input': 'Input',
    'settings.usage.col.output': 'Output',
    'settings.usage.col.cacheRead': 'Cache read',
    'settings.usage.col.cacheWrite': 'Cache write',
    'settings.usage.col.total': 'Total',
    'settings.usage.col.cost': 'Est. cost',
    'settings.usage.range': 'Range',
    'settings.usage.range.7d': '7 days',
    'settings.usage.range.1m': '1 month',
    'settings.usage.range.3m': '3 months',
    'settings.usage.range.6m': '6 months',
    'settings.usage.range.1y': '1 year',
    'settings.usage.heatmap': 'Token heatmap',
    'settings.usage.heatmap.note': 'Daily tokens from the request log (only after logging was enabled)',
    'settings.usage.heatmap.empty': 'No request log yet. Send a message to start daily accumulation.',
    'settings.usage.heatmap.less': 'Less',
    'settings.usage.heatmap.more': 'More',
    'settings.usage.trend': 'Usage trend',
    'settings.usage.daily.totalTokens': 'Range tokens',
    'settings.usage.daily.requests': 'Requests',
    'settings.usage.daily.activeDays': 'Active days',
    'settings.usage.dayDetail': 'Day detail',
    'settings.usage.dayDetail.close': 'Close detail',
    'settings.usage.dayDetail.hint': 'Click a day in the heatmap or trend chart to see that day\'s per-model breakdown and hourly distribution.',
    'settings.usage.dayDetail.models': 'By model',
    'settings.usage.dayDetail.hours': '24-hour distribution',
    'settings.usage.dayDetail.hour': ':00',
    'settings.usage.dayDetail.empty': 'No usage recorded on this day (request log starts once connected).',
    'settings.usage.col.requests': 'Requests',
    'auth.login': 'Sign in',
    'auth.logout': 'Sign out',
    'auth.not_configured': 'Auth not configured',
    'auth.signed_out': 'Signed out',
    'auth.signing_in': 'Signing in',
    'auth.authenticated': 'Signed in',
    'auth.error': 'Auth error',
    'auth.loginFailed': 'Sign-in failed: {message}',
    'auth.cancelLogin': 'Cancel sign-in',
    'auth.permissionHint': 'Sign-in opened in your browser. If access is denied, follow the prompts to request permission, then come back and retry.',
    'developer.title': 'Developer mode',
    'developer.subtitle': 'Switch request targets and inspect auth diagnostics',
    'developer.currentMode': 'Current environment',
    'developer.enable': 'Enable developer mode',
    'developer.cloudMode': 'Service environment',
    'developer.gatewayUrl': 'HTTP API URL',
    'developer.streamUrl': 'SSE Stream URL',
    'developer.runtimeGatewayUrl': 'Runtime Gateway WS URL',
    'developer.auth': 'Auth',
    'developer.bucEnv': 'BUC environment',
    'developer.lastRequest': 'Last request',
    'developer.probe': 'Probe',
    'developer.apply': 'Apply',
    'developer.reset': 'Reset',
    'developer.saving': 'Saving',
    'developer.probing': 'Probing',
    'developer.loadFailed': 'Failed to load developer settings',
    'developer.saveFailed': 'Failed to save developer settings',
    'developer.probeFailed': 'Cloud contract probe failed',
    'developer.ipcUnavailable': 'Developer mode IPC is not registered in the main process. Fully quit and restart the desktop client so the updated Electron main process is running.',
    'projectAgent.host.title': "Where tasks run",
    'projectAgent.host.notOwnerAction': 'This desktop does not hold execution ownership for this bot. Take over under Runtime and global settings in the bot settings, then try again.',
    'projectAgent.host.hint': "The desktop app and terminal share this bot. Taking over stops work on the other side before it resumes here.",
    'projectAgent.host.action': "Take over on desktop",
    'projectAgent.host.requested': "Takeover requested. Work will resume here once it stops on the other side.",
    'projectAgent.host.ready': "Desktop can now host this bot.",
    'projectAgent.host.failed': "Takeover failed. Check the bot and its host.",
    'developer.diagnostics.saved': 'Diagnostics exported',
    'developer.diagnostics.cancelled': 'Export cancelled',
    'developer.diagnostics.failed': 'Could not read or export diagnostics. Try again.',
    'projectAgent.list.brand': 'Peer',
    'projectAgent.list.newBot': 'New bot',
    'projectAgent.list.searchPlaceholder': 'Search bots, messages, tasks',
    'projectAgent.attention.title': 'Needs your attention',
    'projectAgent.attention.subtitle': 'Current questions, permissions and confirmations.',
    'projectAgent.attention.close': 'Close attention list',
    'projectAgent.attention.failed': 'Could not load items. Please retry.',
    'projectAgent.attention.retry': 'Reload',
    'projectAgent.attention.empty': 'Nothing needs your attention',
    'projectAgent.attention.emptyHint': 'Your bots will keep following up on ongoing work.',
    'projectAgent.attention.question': 'Your answer is needed',
    'projectAgent.attention.approval': 'Your permission is needed',
    'projectAgent.attention.confirmation': 'Your confirmation is needed',
    'projectAgent.attention.openSource': 'Open source and handle',
    'projectAgent.attention.closed': 'This question was answered or superseded. The attention list has been refreshed.',
    'projectAgent.list.needsYou': 'Needs you {count}',
    'projectAgent.list.empty': 'No bots yet',
    'projectAgent.list.emptyHint': 'Use + to name a bot, or bind an existing folder.',
    'projectAgent.list.emptyNeedsYou': 'Nothing needs you right now.',
    'projectAgent.list.emptySearch': 'No matching bots.',
    'projectAgent.list.me': 'Me',
    'projectAgent.list.automations': 'Automations',
    'projectAgent.list.capabilities': 'Capabilities',
    'projectAgent.list.history': 'History',
    'projectAgent.history.hint': 'Find an earlier discussion and pick up where you left off.',
    'projectAgent.history.search': 'Search conversation titles',
    'projectAgent.history.clear': 'Clear search',
    'projectAgent.history.loading': 'Loading conversation history…',
    'projectAgent.history.unavailable': 'Conversation history is temporarily unavailable.',
    'projectAgent.history.retry': 'Retry',
    'projectAgent.history.noMatch': 'No matching conversation titles.',
    'projectAgent.history.untitled': 'Untitled conversation',
    'projectAgent.history.group.today': 'Today',
    'projectAgent.history.group.yesterday': 'Yesterday',
    'projectAgent.history.group.week': 'Previous 7 days',
    'projectAgent.history.group.earlier': 'Earlier',
    'projectAgent.history.group.other': 'Other dates',
    'projectAgent.history.more': 'Show more conversations',
    'projectAgent.history.count': 'Showing {shown} of {count} conversations',
    'projectAgent.history.back': 'Back to history',
    'projectAgent.history.loadingPreview': 'Loading conversation…',
    'projectAgent.history.previewUnavailable': 'This conversation is temporarily unavailable.',
    'projectAgent.history.noPreview': 'No conversation messages to preview.',
    'projectAgent.history.user': 'You',
    'projectAgent.history.assistant': 'Assistant',
    'projectAgent.history.attachmentOnly': 'Attachment message',
    'projectAgent.history.continueFailed': 'Could not continue this conversation. Please try again.',
    'projectAgent.history.continueTargetUnavailable': 'The target bot or history conversation is no longer available.',
    'projectAgent.history.continueHostOffline': 'This window does not currently hold execution for this bot. Take over first and try again.',
    'projectAgent.history.continueBusy': 'The bot is busy with an active reply. Try continuing this history shortly.',
    'projectAgent.history.continueReadonly': 'The target conversation is read-only. Switch to an active conversation and try again.',
    'projectAgent.history.submitting': 'Submitting…',
    'projectAgent.onboarding.connectTitle': 'Connect a model first',
    'projectAgent.onboarding.connectBody': 'A bot needs a model before it can start.',
    'projectAgent.onboarding.connectAction': 'Connect a model',
    'projectAgent.onboarding.createTitle': 'New bot',
    'projectAgent.onboarding.createBody': 'Name a bot first, or bind an existing folder.',
    'projectAgent.onboarding.createAction': 'New bot',
    'projectAgent.search.placeholder': 'Search bots, messages, tasks, and memory',
    'projectAgent.search.empty': 'No matches',
    'projectAgent.search.section.bots': 'Bots',
    'projectAgent.search.section.messages': 'Messages',
    'projectAgent.search.section.tasks': 'Tasks',
    'projectAgent.search.section.memory': 'Memory',
    'projectAgent.list.loading': 'Loading bots',
    'projectAgent.list.unavailable': 'Project agent is off',
    'projectAgent.list.loadFailed': 'The bot list did not load',
    'projectAgent.list.noPreview': 'No messages yet',
    'projectAgent.list.mainEmptyTitle': 'Start with a project',
    'projectAgent.list.mainEmptyBody': 'Choose a bot to continue a conversation or assign a new task.',
    'projectAgent.list.recentBots': 'Recent bots',
    'projectAgent.list.openBot': 'Open conversation',
    'projectAgent.list.mainPlaceholder': 'The conversation with this bot will show up here.',
    'projectAgent.list.profile': 'Bot settings',
    'projectAgent.list.unread': 'Unread',
    'projectAgent.list.running': 'In progress',
    'projectAgent.list.needsYouBadge': 'Needs you {count}',
    'projectAgent.list.subtasks.awaiting': '{count} awaiting you',
    'projectAgent.list.subtasks.activeOne': '1 active subtask',
    'projectAgent.list.subtasks.active': '{count} active subtasks',
    'projectAgent.list.subtasks.header': 'Active subtasks ({count})',
    'projectAgent.list.subtasks.ownerOne': '{name} · 1 subtask',
    'projectAgent.list.subtasks.owner': '{name} · {count} subtasks',
    'projectAgent.list.subtasks.expand': 'Expand subtasks',
    'projectAgent.list.subtasks.collapse': 'Collapse subtasks',
    'projectAgent.list.subtasks.close': 'Collapse',
    'projectAgent.list.subtasks.summaryOne': 'Pinned bots have 1 active subtask',
    'projectAgent.list.subtasks.summary': 'Pinned bots have {count} active subtasks',
    'projectAgent.list.newSheetTitle': 'New bot',
    'projectAgent.list.bindFolder': 'Choose a folder',
    'projectAgent.list.bindFolderHint': 'Bind an existing project. The bot will familiarize itself by reading only.',
    'projectAgent.list.blankBot': 'Bot name',
    'projectAgent.list.blankBotHint': 'Use this name to create an empty project in the managed folder.',
    'projectAgent.list.namePlaceholder': 'Bot name',
    'projectAgent.list.nameInvalid': 'This name cannot be used',
    'projectAgent.list.nameWillUse': 'Will use “{name}”',
    'projectAgent.list.create': 'Create',
    'projectAgent.list.creating': 'Creating',
    'projectAgent.list.createFailed': 'Could not create it',
    'projectAgent.list.nameExhausted': 'Too many folders already use this name',
    'projectAgent.usageQuota.title': 'Usage & Quotas',
    'projectAgent.usageQuota.period': 'Usage period',
    'projectAgent.usageQuota.days30': 'Last 30 days',
    'projectAgent.usageQuota.days7': 'Last 7 days',
    'projectAgent.usageQuota.today': 'Today',
    'projectAgent.usageQuota.overview': 'Overview',
    'projectAgent.usageQuota.overviewTitle': 'Quotas and budgets',
    'projectAgent.usageQuota.limited': 'Limited allowance',
    'projectAgent.usageQuota.quotaPending': 'Quota unavailable',
    'projectAgent.usageQuota.budgetEstimate': 'Monthly estimate',
    'projectAgent.usageQuota.budgetRemaining': '{amount} left of {limit}',
    'projectAgent.usageQuota.budgetSpend': '{amount} used',
    'projectAgent.usageQuota.noBudget': 'No monthly budget set',
    'projectAgent.usageQuota.setBudget': 'Set a monthly budget',
    'projectAgent.usageQuota.cacheRate': 'Prompt cache hit rate',
    'projectAgent.usageQuota.cacheSummary': '{percent}% cache hits',
    'projectAgent.usageQuota.noCacheData': 'No input usage yet',
    'projectAgent.usageQuota.methodology': 'About these numbers',
    'projectAgent.usageQuota.diagnosticsHint': 'See Settings → Usage for details and diagnostics',
    'projectAgent.usageQuota.missingPriceNote': '{count} usage records have no price',
    'projectAgent.usageQuota.inspectDay': 'Hover or use the arrow keys to inspect a day',
    'projectAgent.usageQuota.engines': 'Engines',
    'projectAgent.usageQuota.peer': 'Peer Core',
    'projectAgent.usageQuota.vendor': 'API balance providers',
    'projectAgent.usageQuota.peerTitle': 'Peer Core · Channel budgets and balances',
    'projectAgent.usageQuota.cliTitle': '{name} · Subscription windows and activity',
    'projectAgent.usageQuota.vendorTitle': 'API channels · Balances and budgets',
    'projectAgent.usageQuota.logsOff': 'Local statistics off',
    'projectAgent.usageQuota.logsTitle': '{name} local logs are off',
    'projectAgent.usageQuota.logsBeforePath': 'Enable incremental read-only scanning of',
    'projectAgent.usageQuota.logsAfterPath': ' on this device. Conversations and credentials stay local.',
    'projectAgent.usageQuota.enableLogs': 'Enable local stats',
    'projectAgent.usageQuota.saveFailed': 'Could not save local log settings',
    'projectAgent.usageQuota.total': 'Total · {period}',
    'projectAgent.usageQuota.totalsNote': '{tokens} tokens · {sessions} sessions',
    'projectAgent.usageQuota.sessions': '{count} sessions',
    'projectAgent.usageQuota.settings': 'Full statistics and budgets',
    'projectAgent.usageQuota.refresh': 'Refresh quotas',
    'projectAgent.usageQuota.resetRemaining': 'Time remaining until the quota resets',
    'projectAgent.usageQuota.refreshing': 'Reading…',
    'projectAgent.usageQuota.stale': 'Showing the last read. Refresh for updates.',
    'projectAgent.usageQuota.close': 'Close',
    'projectAgent.usageQuota.unavailable': 'Usage is unavailable. Refresh to try again.',
    'projectAgent.usageQuota.monthly': 'Monthly window',
    'projectAgent.usageQuota.readingActivity': 'Reading usage for {period}…',
    'projectAgent.usageQuota.observedEarlier': 'Last read at {at}',
    'projectAgent.usageQuota.channelFailures': 'Unavailable channels ({count}) · View details',
    'projectAgent.usageQuota.retryChannel': 'Retry',
    'projectAgent.usageQuota.directoryFailed': 'Could not read the channel list',
    'projectAgent.usageQuota.status.ok': 'Read',
    'projectAgent.usageQuota.status.unsupported': 'No official quota endpoint',
    'projectAgent.usageQuota.status.auth_expired': 'Credentials expired. Check the channel connection.',
    'projectAgent.usageQuota.status.oauth_refresh_pending': 'Sign-in refresh did not finish; please reconnect',
    'projectAgent.usageQuota.status.timeout': 'The provider took too long to respond.',
    'projectAgent.usageQuota.status.lock_busy': 'Channel configuration is being updated.',
    'projectAgent.usageQuota.status.network_error': 'Could not read the official quota.',
    'projectAgent.usageQuota.status.identity_changed': 'The channel account or credentials changed.',
    'projectAgent.usageQuota.status.rate_limited': 'The provider is limiting request frequency.',
    'projectAgent.usageQuota.interruptions': '{count} quota interruptions to reconcile',
    'projectAgent.usageQuota.budget': 'Monthly budget',
    'projectAgent.usageQuota.balance': 'Official balance',
    'projectAgent.usageQuota.spend': 'Official spend',
    'projectAgent.usageQuota.window': 'Subscription window',
    'projectAgent.usageQuota.weekly': 'Weekly',
    'projectAgent.usageQuota.fiveHours': '5h window',
    'projectAgent.usageQuota.session': 'Session',
    'projectAgent.usageQuota.steady': 'Steady pace',
    'projectAgent.usageQuota.available': 'Plenty left',
    'projectAgent.usageQuota.fast': 'Burning fast',
    'projectAgent.usageQuota.low': 'Low allowance',
    'projectAgent.usageQuota.partial': 'Partial coverage',
    'projectAgent.usageQuota.cost': 'Cost',
    'projectAgent.usageQuota.currency': 'Chart currency',
    'projectAgent.usageQuota.catalog': 'Pricing catalog {version} · models.dev + genai-prices',
    'projectAgent.usageQuota.subscriptionNote': 'Estimated at catalog API rates for subscription reference',
    'projectAgent.usageQuota.subscriptionTotal': 'Subscription reference ≈ {amount}',
    'projectAgent.usageQuota.subscriptionEquivalent': 'Subscription reference',
    'projectAgent.usageQuota.apiActual': 'API spend',
    'projectAgent.usageQuota.metric': 'Activity metric',
    'projectAgent.usageQuota.activity': 'Daily activity',
    'projectAgent.usageQuota.noActivity': 'No activity in this period',
    'projectAgent.usageQuota.noDailyCost': 'No priced activity in this period',
    'projectAgent.usageQuota.unknownPrice': 'Unpriced',
    'projectAgent.usageQuota.dayTotal': 'Daily total',
    'projectAgent.usageQuota.localOnly': 'Usage stays on this device',
    'projectAgent.usageQuota.channelOverview': 'Channel quotas',
    'projectAgent.usageQuota.channelHint': 'One card per channel · {count} active{engines} · tightest first',
    'projectAgent.usageQuota.channelSection': 'Channels',
    'projectAgent.usageQuota.backOverview': 'Back to overview',
    'projectAgent.usageQuota.effectiveAvailability': 'Available',
    'projectAgent.usageQuota.availableBalance': 'Available balance',
    'projectAgent.usageQuota.remainingBudget': 'Budget left',
    'projectAgent.usageQuota.summaryLimited': 'Limited by {label} · {reset}',
    'projectAgent.usageQuota.summaryExhausted': 'Limited by {label} · allowance used up',
    'projectAgent.usageQuota.summaryTight': '{label} is tight · {percent}% left',
    'projectAgent.usageQuota.summaryHealthyWindows': 'Allowance healthy · {count} windows',
    'projectAgent.usageQuota.summaryFullWindows': 'Allowance full · {count} windows',
    'projectAgent.usageQuota.summaryHealthyPools': 'Allowance healthy · {count} pools',
    'projectAgent.usageQuota.summaryBalance': 'Balance healthy · {amount} left',
    'projectAgent.usageQuota.summaryBudgetHealthy': 'Monthly budget is healthy',
    'projectAgent.usageQuota.moreWindows': '+{count} more windows',
    'projectAgent.usageQuota.noChannelLedger': 'This channel has no separate spend ledger',
    'projectAgent.usageQuota.noChannelLedgerHint': 'Spend and token trends remain available by engine in Overview.',
    'projectAgent.usageQuota.offlineHint': 'Unable to read live quota for this channel. Check your network or local sign-in and try again.',
    'projectAgent.usageQuota.checkAgain': 'Check again',
    'projectAgent.usageQuota.checkingAgain': 'Checking…',
    'projectAgent.usageQuota.localEngines': 'Local engines',
    'projectAgent.usageQuota.drillHint': 'Channel detail · every window and pool',
    'projectAgent.usageQuota.loadingQuotas': 'Reading quotas…',
    'projectAgent.usageQuota.emptyQuotas': 'No channel quotas yet',
    'projectAgent.usageQuota.balanceMark': 'Balance',
    'projectAgent.usageQuota.budgetMark': 'This month',
    'projectAgent.usageQuota.dailyWindow': 'Daily window',
    'projectAgent.list.columnResize': 'Resize the bot list',
    'projectAgent.list.backToBots': 'Back to bots',
    'projectAgent.list.close': 'Close',
    'projectAgent.quiet.handled': 'Handled quietly',
    'projectAgent.quiet.worked': 'Worked for {time}',
    'projectAgent.quiet.commands': 'Ran {count} commands',
    'projectAgent.quiet.checks': 'Completed {count} checks',
    'projectAgent.quiet.updates': '{count} updates',
    'projectAgent.quiet.middle': 'Show {count} more records',
    'projectAgent.quiet.waitFailed': 'Wait failed',
    'projectAgent.quiet.waiting': 'Waiting',
    'projectAgent.quiet.until': 'Until {time}',
    'projectAgent.quiet.back': 'Back to work',
    'projectAgent.quiet.close': 'Close',
    'projectAgent.quiet.missing': 'Record unavailable or archived',
    'projectAgent.quiet.failed': 'Unable to load record',
    'projectAgent.quiet.github': 'View on GitHub',
    'projectAgent.quiet.created': 'Created',
    'projectAgent.quiet.deadline': 'Deadline',
    'projectAgent.quiet.triggerMail': 'Message from another Bot',
    'projectAgent.quiet.triggerReport': 'Assistant report',
    'projectAgent.quiet.triggerWait': 'External event',
    'projectAgent.quiet.triggerRoutine': 'Scheduled routine',
    'projectAgent.quiet.triggerCoordination': 'Background coordination',
    'projectAgent.quiet.triggerUser': 'User conversation',
    'projectAgent.quiet.waitType': 'Wait type',
    'projectAgent.quiet.workflow': 'GitHub Actions workflow',
    'projectAgent.quiet.pullRequest': 'GitHub pull request',
    'projectAgent.quiet.timer': 'One-time reminder',
    'projectAgent.quiet.webhook': 'Webhook event',
    'projectAgent.quiet.process': 'Process exit',
    'projectAgent.quiet.received': 'Delivered',
    'projectAgent.quiet.confirmed': 'Acknowledged',
    'projectAgent.quiet.pendingMail': 'Pending delivery',
    'projectAgent.quiet.complete': 'Completed',
    'projectAgent.quiet.failure': 'Failed',
    'projectAgent.quiet.pending': 'Pending',
    'projectAgent.quiet.inProgress': 'In progress',
    'projectAgent.quiet.waitingTask': 'Waiting',
    'projectAgent.quiet.delivered': 'Delivered',
    'projectAgent.quiet.unknown': 'Unavailable',
    'projectAgent.quiet.activity': 'Activity',
    'projectAgent.quiet.trigger': 'Trigger',
    'projectAgent.quiet.tools': 'Tool calls · {count}',
    'projectAgent.quiet.task': 'Open task',
    'projectAgent.quiet.trace': 'Trace',
    'projectAgent.quiet.correlation': 'Correlation',
    'projectAgent.quiet.status': 'Status',
    'projectAgent.quiet.fired': 'Triggered',
    'projectAgent.quiet.expired': 'Expired',
    'projectAgent.quiet.cancelled': 'Cancelled',
    'projectAgent.chat.empty': 'No messages yet. Say something and the bot will continue.',
    'projectAgent.chat.loading': 'Reading the conversation',
    'projectAgent.chat.loadFailed': 'The conversation did not load',
    'projectAgent.handoff.mismatch': 'The checkout differs from the task base. Merge into the base separately or publish the task branch for a PR.',
    'projectAgent.handoff.occupied': 'Another checkout of the base has local changes. Resolve them or publish the task branch.',
    'projectAgent.handoff.missing': 'Base branch unavailable. Check the base or publish the task branch.',
    'projectAgent.handoff.landed': 'Changes have landed. Close the card and choose whether to remove the task worktree.',
    'projectAgent.handoff.remoteMissing': 'Check the origin remote configuration and try again.',
    'projectAgent.handoff.pushFailed': 'Push failed. Check connectivity, access and branch history.',
    'projectAgent.handoff.unsaved': 'Local changes were preserved. You can close the card without cleanup.',
    'projectAgent.handoff.occupiedClean': 'The branch or worktree is busy. Check again later.',
    'projectAgent.handoff.merge_to_base_branch': 'Merge into {branch}',
    'projectAgent.handoff.publish_branch_for_pr': 'Push branch for PR',
    'projectAgent.handoff.mark_already_landed': 'Close card only',
    'projectAgent.handoff.clean': 'Close and remove worktree',
    'projectAgent.handoff.publishedClean': 'Remove worktree and close',
    'projectAgent.handoff.externalClean': 'Already merged · Close and remove worktree',
    'projectAgent.handoff.externalClose': 'Already merged · Close card only',
    'projectAgent.handoff.published_branch': 'Branch published',
    'projectAgent.handoff.closed_external': 'Merged elsewhere and closed',
    'projectAgent.handoff.already_landed': 'Changes landed on base',
    'projectAgent.handoff.landedElsewhere': 'Changes landed elsewhere',
    'projectAgent.handoff.delivered': 'Merged',
    'projectAgent.handoff.repairing': 'Repairing',
    'projectAgent.handoff.discarded': 'Discarded',
    'projectAgent.handoff.failure': 'Delivery failed',
    'projectAgent.handoff.current': 'Current checkout',
    'projectAgent.handoff.different': 'Differs from base',
    'projectAgent.handoff.summary': '{modified} changed, {untracked} untracked',
    'projectAgent.handoff.overflow': 'More actions',
    'projectAgent.handoff.open': 'Open PR link',
    'projectAgent.handoff.copy': 'Copy branch name',
    'projectAgent.handoff.copied': 'Branch name copied',
    'projectAgent.handoff.ancestor': 'Includes original commit',
    'projectAgent.handoff.equivalent': 'Equivalent patch',
    'projectAgent.handoff.cleaned': 'Worktree removed',
    'projectAgent.handoff.retained': 'Worktree retained',
    'projectAgent.handoff.published': 'Published branch',
    'projectAgent.handoff.landedOn': 'Landed on',
    'projectAgent.handoff.ready': 'Ready to merge',
    'projectAgent.handoff.paused': 'Merge paused',
    'projectAgent.handoff.conflict': 'Merge conflict',
    'projectAgent.handoff.target': 'Target branch',
    'projectAgent.handoff.base': 'Task baseline',
    'projectAgent.handoff.unknownTarget': 'Unconfirmed target branch',
    'projectAgent.handoff.merge_now': 'Merge changes',
    'projectAgent.handoff.defer': 'Defer merge',
    'projectAgent.handoff.later': 'Handle later',
    'projectAgent.handoff.recheck_target': 'Recheck',
    'projectAgent.handoff.resolve_conflict_in_task': 'Let the task resolve conflicts',
    'projectAgent.handoff.ask_lead_bot': 'Ask lead bot to resolve & merge',
    'projectAgent.handoff.leadBotDrafted': 'Conflict resolution request drafted in the composer below. Send it to the lead bot.',
    'projectAgent.handoff.handle_manually': 'I’ll handle it',
    'projectAgent.handoff.discard_changes': 'Discard changes',
    'projectAgent.handoff.confirm': 'Discard unmerged changes?',
    'projectAgent.handoff.discard': 'Confirm discard',
    'projectAgent.handoff.view': 'View task',
    'projectAgent.handoff.dirty': 'The target checkout has local changes or an unfinished Git operation. The merge has not started.',
    'projectAgent.handoff.counts': 'The target checkout has local changes ({modified} modified, {untracked} untracked). The merge has not started.',
    'projectAgent.handoff.operation': 'An unfinished Git operation ({operation}) prevented the merge from starting.',
    'projectAgent.handoff.both': 'The target has {modified} modified files, {untracked} untracked files and an unfinished Git operation ({operation}). The merge has not started.',
    'projectAgent.handoff.files': 'These files conflict. The target checkout has been restored.',
    'projectAgent.handoff.filesForBranch': 'Merging into {branch} hit conflicts in these files (target checkout restored):',
    'projectAgent.handoff.unknownFiles': 'The target checkout has been restored. The list of conflicting files is unavailable.',
    'projectAgent.handoff.unknownFilesForBranch': 'Merging into {branch} hit conflicts. The target checkout has been restored, but the conflicting file list is unavailable.',
    'projectAgent.handoff.more': '+{count} more files',
    'projectAgent.handoff.changed': 'The target or base branch has new commits. The latest status has been refreshed—please try again.',
    'projectAgent.handoff.stale': 'The handoff state has changed. Available actions have been refreshed.',
    'projectAgent.handoff.matterClosed': 'This Matter is already delivered. Ask the lead bot to help resolve conflicts and merge.',
    'projectAgent.handoff.reconciling': 'The previous handoff operation is still being reconciled. Please recheck shortly.',
    'projectAgent.handoff.running': 'The task is still wrapping up. Please try again shortly.',
    'projectAgent.handoff.worktreeMismatch': 'The task worktree or branch identity changed, so the merge stopped to protect your files. Check task details.',
    'projectAgent.handoff.cleanupFailed': 'Could not clean up the task worktree. Files were preserved; check the worktree state and try again.',
    'projectAgent.handoff.leaseRequired': 'This window does not currently hold execution control for this project. Refresh or take over and try again.',
    'projectAgent.handoff.worktree': 'The task worktree has local changes or an unfinished Git operation.',
    'projectAgent.handoff.evidence': 'Review evidence for the candidate commit is missing.',
    'projectAgent.handoff.securityCheck': 'Pre-handoff security scan failed (possible secret, binary file, or diff limit exceeded in added lines). Inspect the changed files.',
    'projectAgent.handoff.failed': 'Git could not merge the changes. Check the target branch and task status.',
    'projectAgent.handoff.unknown': 'Merge paused. Check the task details.',
    'projectAgent.handoff.unavailable': 'The card has changed or the action is unavailable. Refresh and try again.',
    'projectAgent.chat.cardsUnavailable': 'Task status is unavailable. Your conversation is still readable.',
    'projectAgent.chat.recoveryDiagnostics': 'Diagnostic details',
    'projectAgent.chat.recoveryBlocked': 'Bot recovery is blocked; no reply has started. Received messages are preserved.',
    'projectAgent.chat.recoveryReconcile': 'Task history is readable again. Execution remains paused until existing work and write results are reconciled.',
    'projectAgent.chat.recoveryConflict': 'Task history conflicts have paused execution. Received messages are preserved.',
    'projectAgent.chat.refreshFailed': 'New messages could not refresh. Your current conversation is preserved.',
    'projectAgent.chat.thinking': 'Thinking',
    'projectAgent.chat.waiting': 'Waiting for a response…',
    'projectAgent.chat.generating': 'Replying',
    'projectAgent.chat.reply.reconnecting': 'Resuming this reply',
    'projectAgent.chat.reply.unconfirmed': 'The reply status has not been confirmed',
    'projectAgent.chat.reply.interrupted': 'This reply was interrupted',
    'projectAgent.chat.reply.synchronizing': 'Synchronizing the reply',
    'projectAgent.chat.reply.received': 'Message received; waiting for progress',
    'projectAgent.chat.reply.waitingModel': 'Waiting for the model',
    'projectAgent.chat.recoveryReasoning': 'Local model validation blocked this request before dispatch. Check the reply details and the model and reasoning effort settings.',
    'projectAgent.chat.reply.refresh': 'Refresh status',
    'projectAgent.chat.reply.related': 'Other parts of this reply ({count})',
    'projectAgent.chat.reply.relatedTurn': 'View part {number}',
    'projectAgent.chat.reply.deliveryIssue': 'The message was saved, but follow-up processing did not finish',
    'projectAgent.chat.activity.preparing': 'Getting ready for the next step',
    'projectAgent.chat.activity.thinking': 'Thinking it through',
    'projectAgent.chat.activity.thinkingWithOneStep': 'Thinking it through · 1 step',
    'projectAgent.chat.activity.thinkingWithSteps': 'Thinking it through · {count} steps',
    'projectAgent.chat.activity.responding': 'Putting the reply together',
    'projectAgent.chat.activity.settling': 'Putting the results together',
    'projectAgent.chat.activity.advancing': 'Working through the next step',
    'projectAgent.chat.activity.prepareRead': 'Preparing to read {name}',
    'projectAgent.chat.activity.readFile': 'Reading {name}',
    'projectAgent.chat.activity.reading': 'Reading files',
    'projectAgent.chat.activity.image': 'Looking at the image',
    'projectAgent.chat.activity.command': 'Running a command',
    'projectAgent.chat.activity.search': 'Looking for relevant information',
    'projectAgent.chat.activity.edit': 'Making changes',
    'projectAgent.chat.activity.verification': 'Checking the results',
    'projectAgent.chat.activity.delegating': 'Arranging the work',
    'projectAgent.chat.activity.waitingSessions': 'Waiting for delegated work',
    'projectAgent.chat.activity.work': 'Checking on the work',
    'projectAgent.chat.activity.memory': 'Looking through project memory',
    'projectAgent.chat.activity.memoryUpdate': 'Updating project memory',
    'projectAgent.chat.activity.directory': 'Looking through the folder',
    'projectAgent.chat.activity.git': 'Checking repository status',
    'projectAgent.chat.activity.webSearch': 'Searching the web',
    'projectAgent.chat.activity.webFetch': 'Reading web page',
    'projectAgent.chat.toolLabel.read': 'file reading',
    'projectAgent.chat.toolLabel.search': 'project search',
    'projectAgent.chat.toolLabel.webSearch': 'web search',
    'projectAgent.chat.toolLabel.webFetch': 'web fetch',
    'projectAgent.chat.toolLabel.edit': 'file editing',
    'projectAgent.chat.toolLabel.command': 'command execution',
    'projectAgent.chat.toolRunning': 'Running {tool}',
    'projectAgent.chat.toolDone': '{tool} finished',
    'projectAgent.chat.toolFailed': '{tool} did not complete',
    'projectAgent.chat.stop': 'Stop generating',
    'projectAgent.chat.stopHint': 'Stop this response; dispatched tasks keep running',
    'projectAgent.chat.stopping': 'Stopping',
    'projectAgent.chat.stopped': 'Generation stopped. The content above is incomplete.',
    'projectAgent.chat.stoppedWithRetry': 'The reply stopped. Select Retry to continue.',
    'projectAgent.chat.stoppedReply': 'The reply stopped.',
    'projectAgent.chat.stopFailed': 'Could not stop. Please try again.',
    'projectAgent.chat.latest': 'Jump to latest message',
    'projectAgent.chat.restoringReading': 'Restoring your reading position…',
    'projectAgent.chat.readingUnavailable': 'Your reading position is not loaded or is unavailable. Continue looking in batches, or jump to latest.',
    'projectAgent.chat.restoreReading': 'Continue restoring reading position',
    'projectAgent.chat.received': 'Received',
    'projectAgent.chat.receivedWaiting': 'Received · waiting',
    'projectAgent.delivery.takeover': 'Take over on Desktop',
    'projectAgent.delivery.terminal': 'The terminal holds execution. New messages are waiting.',
    'projectAgent.delivery.otherHost': 'Another host holds execution. New messages are waiting.',
    'projectAgent.delivery.model': 'The model is unavailable. Your messages are saved and waiting.',
    'projectAgent.delivery.blocked': 'Message delivery is temporarily blocked. Received messages are retained; try again shortly.',
    'projectAgent.delivery.executionFailed': 'Processing the previous message ran into a problem. Received messages are retained; retry to continue.',
    'projectAgent.delivery.commitFailed': 'Saving your message to the conversation stalled. Received messages are retained; try again shortly.',
    'projectAgent.delivery.queueCorrupt': 'The local message queue needs attention. Received messages are retained; retry or export diagnostics.',
    'projectAgent.delivery.storeBusy': 'Local storage is temporarily busy. Received messages are retained; try again shortly.',
    'projectAgent.delivery.runtimeDisconnected': 'Connection to the local engine was interrupted. Received messages are retained; check the engine and retry.',
    'projectAgent.delivery.runtimeAuthRequired': 'The current engine or model needs sign-in. Received messages are retained; check authentication and retry.',
    'projectAgent.delivery.runtimeUsageLimit': 'The current engine or model quota is exhausted. Received messages are retained; check your quota or switch engines.',
    'projectAgent.delivery.runtimeRateLimited': 'The current engine or model is temporarily rate-limited. Received messages are retained; try again shortly.',
    'projectAgent.delivery.configLockBusy': 'The local model configuration is busy. Your message is saved and has not been sent to the model. Try again shortly. If it stays busy, restart the app.',
    'projectAgent.delivery.accountDbBusy': 'The local account database is busy. Your message is saved and has not been sent to the model. Try again shortly.',
    'projectAgent.delivery.accountVersionChanged': 'The local model account configuration changed. Your message is saved and has not been sent to the model. Check the current account and retry.',
    'projectAgent.delivery.accountUnavailable': 'The local model account status is unavailable. Your message is saved and has not been sent to the model. Check your model settings and retry.',
    'projectAgent.delivery.openModelSettings': 'Open model settings',
    'projectAgent.delivery.exportDiagnostics': 'Export diagnostics',
    'projectAgent.delivery.actionFailed': 'The operation could not complete. Try again.',
    'projectAgent.delivery.queueUnavailable': 'Waiting messages could not be refreshed.',
    'projectAgent.delivery.truncated': 'Showing the latest {count} of {total} waiting messages.',
    'projectAgent.chat.loadOlder': 'Earlier messages',
    'projectAgent.chat.loadingOlder': 'Loading earlier messages',
    'projectAgent.chat.olderFailed': 'Load failed, retry',
    'projectAgent.chat.sending': 'Sending',
    'projectAgent.chat.failed': 'Not sent',
    'projectAgent.chat.retry': 'Retry',
    'projectAgent.chat.continueRetry': 'Continue trying',
    'projectAgent.chat.recoveryScheduled': 'The connection was interrupted. I will continue from the progress already made.',
    'projectAgent.chat.agent.open': 'View Agent work details',
    'projectAgent.chat.agent.queued': 'queued',
    'projectAgent.chat.agent.started': 'started work',
    'projectAgent.chat.agent.update': 'sent an update',
    'projectAgent.chat.agent.question': 'asked a work question',
    'projectAgent.chat.agent.answer': 'sent an answer',
    'projectAgent.chat.agent.reported': 'returned a result',
    'projectAgent.chat.agent.verified': 'verification passed',
    'projectAgent.chat.agent.verifying': 'checking the results',
    'projectAgent.chat.agent.verificationProgress': 'checking the results · {count} observations checked',
    'projectAgent.chat.agent.ended': 'finished',
    'projectAgent.chat.agent.cancelled': 'cancelled',
    'projectAgent.chat.agent.blocked': 'blocked',
    'projectAgent.chat.recoveryContinuing': 'The main bot reply is scheduled to continue.',
    'projectAgent.chat.recoveryExhausted': 'The connection has not recovered yet. Progress was saved. You can continue trying or send a new message.',
    'projectAgent.chat.recoveryAuthentication': 'The connection could not be authenticated. Sign in again or check the connection settings, then continue trying.',
    'projectAgent.chat.recoveryConfiguration': 'The connection settings need attention. You can continue after correcting them. Progress was saved.',
    'projectAgent.chat.recoveryInvalidRequest': 'The service did not accept this request. Check the model or connection settings first. Progress was saved.',
    'projectAgent.chat.recoveryPermission': 'The authorization needed to continue is no longer valid. Confirm authorization first. Progress was saved.',
    'projectAgent.chat.recoveryUnknownOutcome': 'The result of an operation has not been confirmed. It needs to be checked first. Progress was saved.',
    'projectAgent.chat.recoveryEnded': 'The main bot has recovered and delivered a new reply.',
    'projectAgent.chat.recoveryEarlierReply': 'An earlier main bot reply failed. Its diagnostic record has been kept.',
    'projectAgent.chat.recoveryCancelled': 'The main bot reply for this work was cancelled.',
    'projectAgent.chat.recoveryPaused': 'The main bot reply for this work is paused.',
    'projectAgent.chat.childWorkContinues': '{count} child tasks are still advancing. Their execution status is shown separately.',
    'projectAgent.chat.recoveryHistory': 'Earlier interruption',
    'projectAgent.chat.recoveryAttemptFailed': 'This attempt did not finish. Check the latest progress for the reason.',
    'projectAgent.chat.recoveryEmptyResponse': 'The model returned no usable content. Progress was saved. You can try again.',
    'projectAgent.chat.acpPermissionInterrupted': 'A tool was not permitted, so this turn stopped. Completed steps were kept. You can continue.',
    'projectAgent.chat.acpManagedWorktreeDenied': 'A direct write to the managed worktree was blocked.',
    'projectAgent.chat.acpManagedWorktreeDetail': 'The turn ended and completed steps were kept. Continue through the task brief and its worker.',
    'projectAgent.chat.acpReadOnlyDetail': 'This bot has read-only access. Use a read-only action or review its access settings before continuing.',
    'projectAgent.chat.acpProtectedTargetDetail': 'The call was blocked because its target is protected.',
    'projectAgent.chat.acpProtectedPayloadDetail': 'The tool input appears to contain a credential.',
    'projectAgent.chat.acpProtectedCommandDetail': 'The command was blocked by the security policy.',
    'projectAgent.chat.acpRuntimePolicyDetail': 'The current runtime policy blocks this call.',
    'projectAgent.chat.acpApprovalDeniedDetail': 'Approval was denied for this tool call.',
    'projectAgent.chat.acpDeniedTool': 'Blocked tool: {tool}.',
    'projectAgent.chat.acpDeniedTarget': 'Target: {target}.',
    'projectAgent.chat.acpTargetWorkspaceFile': 'Workspace file',
    'projectAgent.chat.acpTargetOutsideWorkspace': 'Path outside the workspace',
    'projectAgent.chat.acpTargetProtectedPath': 'Protected path',
    'projectAgent.chat.acpTargetManagedWorktree': 'Managed worktree',
    'projectAgent.chat.acpTargetGitMetadata': 'Git metadata',
    'projectAgent.chat.acpTargetCredentialPayload': 'Credential in tool input',
    'projectAgent.chat.acpTargetCommand': 'Command',
    'projectAgent.chat.acpTargetRuntimePolicy': 'Runtime policy',
    'projectAgent.chat.acpEmptyReply': 'The model returned no reply text this turn. Progress so far was kept. You can continue.',
    'projectAgent.chat.acpTurnIncomplete': 'The external engine did not finish this turn. Existing progress was kept; you can try again.',
    'projectAgent.chat.codexTurnFailed': 'The external engine could not complete this turn. Existing progress was kept; check the local engine or retry.',
    'projectAgent.chat.claudeTurnFailed': 'The external engine could not complete this turn. Existing progress was kept; check local engine sign-in and status, then retry.',
    'projectAgent.chat.runtimeSessionMissing': 'The external engine session is no longer available. Retry or send a message to start a fresh session.',
    'projectAgent.chat.runtimeAuthorityChanged': 'Local engine authority or session ownership changed. Existing progress was kept; try again.',
    'projectAgent.chat.runtimeAuthRequired': 'The external engine is not signed in or its credentials expired. Sign in again and retry.',
    'projectAgent.chat.runtimeUsageLimit': 'This engine\'s subscription quota or usage limit has been reached. Check your quota or switch engines to continue.',
    'projectAgent.chat.runtimeRateLimited': 'This engine is temporarily rate-limited. Existing progress was kept; try again shortly.',
    'projectAgent.chat.continuityUnavailable': 'The engine started a new session without the previous conversation context.',
    'projectAgent.chat.timeoutResume': 'External engine timed out while resuming session ({method}, waited {elapsed}s, limit {budget}s)',
    'projectAgent.chat.timeoutNew': 'External engine timed out while creating session ({method}, waited {elapsed}s, limit {budget}s)',
    'projectAgent.chat.timeoutWrite': 'External engine timed out while writing request ({method}, waited {elapsed}s, limit {budget}s)',
    'projectAgent.chat.timeoutResponse': 'External engine timed out waiting for response ({method}, waited {elapsed}s, limit {budget}s)',
    'projectAgent.chat.timeoutUnknown': 'External engine timed out (stage unavailable)',
    'projectAgent.chat.runtimeTurnTimeout': 'The external engine timed out before finishing. Existing progress was kept; you can try again.',
    'projectAgent.chat.runtimeTransportUnavailable': 'Connection to the local engine was interrupted. Existing progress was kept; check the engine and retry.',
    'projectAgent.chat.runtimeModelUnavailable': 'The selected engine or model is currently unavailable. Switch engines or models below to continue.',
    'projectAgent.chat.cardActionRevisionConflict': 'The state has changed. Refresh and try again.',
    'projectAgent.chat.cardActionApprovalStale': 'This approval request was updated. Check the latest status.',
    'projectAgent.chat.cardActionApprovalNotLive': 'This approval request is no longer active.',
    'projectAgent.chat.cardActionPersistentRuleNotAllowed': 'This action cannot be saved as a persistent rule. Allow it once or for this task instead.',
    'projectAgent.chat.cardActionRetryInFlight': 'A retry is already in progress. Please wait.',
    'projectAgent.chat.cardActionBrowserUploadRequired': 'Select a file to upload before approving this action.',
    'projectAgent.chat.recoveryModelChanged': 'The model or connection configuration has changed, so this reply cannot resume directly. Progress was saved.',
    'projectAgent.chat.recoveryStale': 'The state of this reply has changed. Please check the latest progress.',
    'projectAgent.chat.recoveryMissingCheckpoint': 'The saved progress has no complete recovery record. It needs to be checked before executing again.',
    'projectAgent.chat.unavailable': 'This main bot reply could not be completed.',
    'projectAgent.chat.noProgress': 'Repeated checks produced no new progress, so repetition has stopped. Existing results are saved.',
    'projectAgent.chat.budgetExhausted': 'This work reached its configured budget limit. Progress was saved. Adjust the limit to continue.',
    'projectAgent.chat.budgetReady': 'The budget limit was adjusted. You can continue from saved progress.',
    'projectAgent.chat.budgetReserved': 'Another execution currently reserves the budget. Progress was saved.',
    'projectAgent.chat.budgetAvailable': 'The budget reservation was released. You can continue from saved progress.',
    'projectAgent.chat.recoveryLegacyLimit': 'An older execution limit interrupted this reply. Progress was saved.',
    'projectAgent.chat.budgetSourceSettings': 'Source: execution budget settings.',
    'projectAgent.chat.budgetSourceStored': 'Source: retained budget configuration.',
    'projectAgent.chat.budgetUnconfirmed': 'Execution cannot yet be confirmed to fit the configured budget. Progress was saved.',
    'projectAgent.chat.budgetCostUnknown': 'The cost limit is USD {limit}, but usage cannot be confirmed. Unknown usage is not treated as zero.',
    'projectAgent.chat.budgetTokensUnknown': 'The token limit is {limit}, but usage cannot be confirmed. Unknown usage is not treated as zero.',
    'projectAgent.chat.budgetUsageUnknown': 'Usage cannot be confirmed accurately, so execution cannot continue within the budget. Unknown usage is not treated as zero.',
    'projectAgent.chat.budgetRequests': 'Model requests: {used} used, limit {limit}.',
    'projectAgent.chat.budgetTools': 'Tool calls: {used} used, limit {limit}.',
    'projectAgent.chat.budgetTokens': 'Tokens: {used} used, limit {limit}.',
    'projectAgent.chat.budgetCost': 'Estimated cost: USD {used} used, limit USD {limit}.',
    'projectAgent.chat.context.error': 'Original error',
    'projectAgent.chat.replied': 'Replied',
    'projectAgent.chat.disposition.answered': 'Answered',
    'projectAgent.chat.disposition.merged': 'Merged',
    'projectAgent.chat.disposition.stopped': 'Stopped',
    'projectAgent.chat.disposition.superseded': 'Replaced',
    'projectAgent.chat.disposition.parallel': 'In parallel',
    'projectAgent.chat.disposition.queued': 'Queued',
    'projectAgent.chat.disposition.outOfScope': 'This message was about “{title}” and did not affect the others',
    'projectAgent.chat.quote': 'Quote',
    'projectAgent.chat.replyingTo': 'Replying to',
    'projectAgent.chat.copyContent': 'Copy',
    'projectAgent.chat.copied': 'Copied',
    'projectAgent.chat.copyFailed': 'Copy failed',
    'projectAgent.chat.quoteReply': 'Quote',
    'projectAgent.chat.replyThread.replied': 'Replied',
    'projectAgent.chat.replyThread.countOne': '{count} reply',
    'projectAgent.chat.replyThread.countMany': '{count} replies',
    'projectAgent.chat.replyThread.previewQuote': '“{text}”',
    'projectAgent.chat.replyThread.imageFallback': '[Image]',
    'projectAgent.chat.replyThread.attachmentFallback': '[Attachment]',
    'projectAgent.chat.replyThread.view': 'View',
    'projectAgent.chat.replyThread.barLabel': 'Replied, {count} replies, view reply thread',
    'projectAgent.chat.replyThread.drawerTitle': 'Reply thread',
    'projectAgent.chat.replyThread.filterLabel': 'Display scope',
    'projectAgent.chat.replyThread.filterPaired': 'With Bot replies',
    'projectAgent.chat.replyThread.filterUserOnly': 'My quotes only',
    'projectAgent.chat.replyThread.originMeta': 'Original · {time}',
    'projectAgent.chat.replyThread.originLabel': 'Original',
    'projectAgent.chat.replyThread.jumpOrigin': 'Jump to original',
    'projectAgent.chat.replyThread.expandOrigin': 'Expand',
    'projectAgent.chat.replyThread.collapseOrigin': 'Collapse',
    'projectAgent.chat.replyThread.divider': 'All quoted replies (chronological)',
    'projectAgent.chat.replyThread.quoteOrdinal': 'Quote #{index}',
    'projectAgent.chat.replyThread.jump': 'Jump',
    'projectAgent.chat.replyThread.botFollowup': '{name} replied',
    'projectAgent.chat.replyThread.loadedOnlyHint': 'Counts loaded history only',
    'projectAgent.chat.replyThread.loadOlder': 'Load earlier',
    'projectAgent.chat.replyThread.empty': 'No quoted replies for this message yet. Send one below.',
    'projectAgent.chat.replyThread.unavailable': 'Original message is not in the loaded conversation window.',
    'projectAgent.chat.replyThread.placeholder': 'Reply quoting this message…',
    'projectAgent.chat.replyThread.send': 'Send quoted reply',
    'projectAgent.chat.replyThread.composerNote': 'Sent as a quoted reply in the main chat; count updates automatically.',
    'projectAgent.chat.replyThread.sendFailed': 'Failed to send. Please try again.',
    'projectAgent.chat.replyThread.imagesCount': '{count} image(s)',
    'projectAgent.chat.replyThread.attachmentsCount': '{count} attachment(s)',
    'projectAgent.chat.detailsShort': 'Details',
    'projectAgent.chat.quoteRemove': 'Remove quote',
    'projectAgent.chat.protocolLeakFallback': 'This reply contained only invalid tool-call markup and was hidden. Please retry or ask again.',
    'projectAgent.chat.placeholder': 'Message {name}',
    'projectAgent.chat.readOnlyHistory': 'This conversation is kept as read-only history. Open the continued chat above, or start a new chat from the lower right.',
    'projectAgent.chat.attach': 'Attach files or images',
    'projectAgent.chat.previewAttachment': 'Preview image',
    'projectAgent.chat.removeAttachment': 'Remove attachment',
    'projectAgent.chat.attachmentMetadataOnly': 'File information only · content not read',
    'projectAgent.chat.readingAttachments': 'Reading attachments…',
    'projectAgent.chat.dropAttachments': 'Drop to attach files or images',
    'projectAgent.chat.send': 'Send',
    'projectAgent.chat.hint': 'Enter to send, Shift+Enter for a new line',
    'projectAgent.chat.source': 'Source',
    'projectAgent.chat.evidence': 'Evidence',
    'projectAgent.chat.evidenceMore': '{count} more evidence records',
    'projectAgent.chat.evidenceCollapse': 'Collapse evidence',
    'projectAgent.chat.process': 'Process',
    'projectAgent.chat.chooseAnswer': 'Choose an answer, or type your own',
    'projectAgent.chat.you': 'You',
    'projectAgent.process.reply': 'Send reply',
    'projectAgent.process.heading': 'Reply process',
    'projectAgent.trace.running': 'Running',
    'projectAgent.trace.issues': 'Issues',
    'projectAgent.trace.issuesCount': '{count} issues',
    'projectAgent.trace.steps': '{count} steps',
    'projectAgent.trace.contextUsage': 'Context {usage}',
    'projectAgent.trace.expand': 'Expand Trace canvas',
    'projectAgent.trace.wide': 'Wide canvas',
    'projectAgent.trace.wideTitle': 'Wide reply Trace',
    'projectAgent.trace.closeWide': 'Close wide canvas',
    'projectAgent.trace.facts': 'Filter by facts',
    'projectAgent.trace.all': 'All {count}',
    'projectAgent.trace.failed': '{count} failures',
    'projectAgent.trace.commands': '{count} commands & dispatches',
    'projectAgent.trace.thoughts': '{count} public updates',
    'projectAgent.trace.search': 'Search commands, files, errors…',
    'projectAgent.trace.view': 'Trace view',
    'projectAgent.trace.summary': 'Collapsed overview',
    'projectAgent.trace.full': 'All events',
    'projectAgent.trace.partYielded': 'Continued · Part {n}',
    'projectAgent.trace.partRetry': 'Retry · Part {n}',
    'projectAgent.trace.partContinued': 'Part {n}',
    'projectAgent.trace.loadEarlier': 'Load earlier continuation',
    'projectAgent.trace.burst': 'Explored {count} read-only targets',
    'projectAgent.trace.empty': 'No matching steps',
    'projectAgent.trace.noSteps': 'No tool steps to display',
    'projectAgent.trace.model': 'Model',
    'projectAgent.trace.tool': 'Tools',
    'projectAgent.trace.modelRequest': 'Model request',
    'projectAgent.trace.timing': 'Turn timing',
    'projectAgent.trace.unmeasured': 'No data',
    'projectAgent.trace.insight': 'Model requests took {percent}% ({model}).',
    'projectAgent.trace.modelUnknown': 'Model timing was unrecorded for this reply.',
    'projectAgent.trace.engineEventTiming': 'Model spans derived from engine events and tool gaps',
    'projectAgent.trace.partialTiming': 'Only recorded timings are shown.',
    'projectAgent.trace.error': 'Error',
    'projectAgent.trace.matches': '{count} matches',
    'projectAgent.trace.open': 'View Trace',
    'projectAgent.trace.runningCommand': 'Running {target}',
    'projectAgent.trace.runningTool': 'Running {tool} {target}',
    'projectAgent.process.steps': '{count} steps',
    'projectAgent.process.sessions': 'Find work sessions',
    'projectAgent.process.session': 'Read work session',
    'projectAgent.process.start': 'Create work task',
    'projectAgent.process.resume': 'Resume work task',
    'projectAgent.process.cancel': 'Cancel work task',
    'projectAgent.process.update': 'Update work settings',
    'projectAgent.process.verification': 'Check verification',
    'projectAgent.process.memory': 'Manage project memory',
    'projectAgent.process.objective': 'Manage project objective',
    'projectAgent.process.tool': 'Call tool',
    'projectAgent.process.runningTitle': 'Running · {tool}',
    'projectAgent.process.preparingTitle': 'Preparing · {tool}',
    'projectAgent.process.organizing': 'Preparing the reply',
    'projectAgent.process.preparingReply': 'Preparing a response',
    'projectAgent.process.preparing': 'Preparing',
    'projectAgent.process.running': 'Running',
    'projectAgent.process.stopped': 'Stopped',
    'projectAgent.process.awaitingContent': 'The model has not returned visible content yet. Execution steps will appear here.',
    'projectAgent.process.receiving': 'Receiving arguments · {count} characters',
    'projectAgent.process.preparingNote': 'Arguments are being generated. Execution has not started.',
    'projectAgent.process.runningNote': 'The call is running. Its returned content will appear here when available.',
    'projectAgent.process.parameters': 'Arguments',
    'projectAgent.process.output': 'Returned content',
    'projectAgent.process.truncated': 'Truncated',
    'projectAgent.process.redacted': 'Redacted',
    'projectAgent.process.previewLimit': 'Content exceeds the preview limit.',
    'projectAgent.process.seconds': '{seconds}s',
    'projectAgent.process.lessThanSecond': 'Less than 1s',
    'projectAgent.process.minutes': '{minutes}m {seconds}s',
    'projectAgent.process.hours': '{hours}h {minutes}m',
    'projectAgent.taskTiming.spawned': 'Requested: {time}',
    'projectAgent.taskTiming.started': 'Started: {time}',
    'projectAgent.taskTiming.ended': 'Ended: {time}',
    'projectAgent.taskTiming.queuedFor': 'Queue wait: {duration}',
    'projectAgent.process.done': 'Finished',
    'projectAgent.process.failed': 'Did not complete',
    'projectAgent.process.cancelled': 'Cancelled',
    'projectAgent.process.noOutput': 'No content was returned.',
    'projectAgent.process.suppressed': 'Not delivered',
    'projectAgent.process.unknown': 'Status not recorded',
    'projectAgent.process.sent': 'Sent',
    'projectAgent.process.count': 'Returned {count} records',
    'projectAgent.process.technical': 'Technical details',
    'projectAgent.process.input': 'Arguments (up to 12,000 characters)',
    'projectAgent.process.result': 'Returned record (up to 12,000 characters)',
    'projectAgent.process.empty': 'No process record is available for this turn',
    'projectAgent.chat.openProcess': 'View process',
    'projectAgent.chat.memoryAutoInjected': 'Automatically loaded {count} memories',
    'projectAgent.chat.memoryUserCorrected': 'Corrected {count} memories',
    'projectAgent.chat.memoryUsed': 'Used {count} memories',
    'projectAgent.chat.memoryLearned': 'Remembered {count} new',
    'projectAgent.chat.digest': 'Daily digest',
    'projectAgent.chat.today': 'Today {time}',
    'projectAgent.chat.earlierDay': '{date} {time}',
    'projectAgent.chat.replyTo': 'Reply',
    'projectAgent.chat.sessionState.stopping': 'Stopping',
    'projectAgent.chat.sessionState.awaiting_outcome': 'Execution outcome needs checking',
    'projectAgent.task.coordination.heading': 'Work adjustments',
    'projectAgent.task.coordination.replacement': 'Follow-up task: {title}',
    'projectAgent.task.coordination.prior': 'View previous task',
    'projectAgent.task.coordination.applied': 'Adjustment applied. Task progress is shown in its current status.',
    'projectAgent.task.coordination.executionQueued': 'Continuation is scheduled; awaiting an execution receipt.',
    'projectAgent.task.coordination.executionObserved': 'Continuation was observed. Results follow task progress and verification.',
    'projectAgent.task.coordination.pending': 'Adjusting execution. Existing work is retained.',
    'projectAgent.task.coordination.unknown': 'Some operations have an unconfirmed outcome. They will not be repeated before checking.',
    'projectAgent.task.coordination.withdrawnUnknown': 'The task was withdrawn with {count} historical execution outcomes still unknown. Records and artifacts are retained; operations will not be repeated before checking.',
    'projectAgent.task.coordination.blocked': 'This adjustment could not be applied. Existing records are retained.',
    'projectAgent.task.coordination.handoff': 'Taking over',
    'projectAgent.chat.sessionState.paused': 'Paused',
    'projectAgent.chat.sessionState.blocked': 'Isolation blocked',
    'projectAgent.chat.sessionState.queued': 'Queued',
    'projectAgent.chat.sessionState.starting': 'Starting',
    'projectAgent.chat.work.heading': 'Related work',
    'projectAgent.chat.work.more': '{count} more tasks',
    'projectAgent.chat.work.related': 'Related task',
    'projectAgent.chat.work.reportedState': 'At reply: {status}',
    'projectAgent.chat.work.unavailable': 'Status unavailable',
    'projectAgent.chat.work.unavailableHint': 'The latest status is unavailable. Open the task to check.',
    'projectAgent.chat.work.waiting': 'Awaiting follow-up',
    'projectAgent.chat.work.awaitingReport': 'Waiting for main bot report',
    'projectAgent.chat.work.reported': 'Reported · awaiting confirmation',
    'projectAgent.chat.work.awaitingReportCount': 'Awaiting report {count}',
    'projectAgent.chat.work.verifyingCount': 'Verifying {count}',
    'projectAgent.chat.work.verificationFailed': 'Verification failed',
    'projectAgent.chat.work.resultReady': 'Result awaiting confirmation',
    'projectAgent.chat.work.handoff': '{name} follows up in the main conversation and explains when a decision is needed from you.',
    'projectAgent.chat.work.verifyingHint': 'Checking the execution result. You will hear back in the conversation when the check ends.',
    'projectAgent.chat.work.open': 'View task details',
    'projectAgent.matter.viewExecutionTrace': 'View execution trace',
    'projectAgent.task.cancel': 'Cancel task',
    'projectAgent.task.cancelling': 'Cancelling…',
    'projectAgent.task.cancelFailed': 'Could not cancel. Please retry. Existing results are preserved.',
    'projectAgent.task.stopping': 'Stopping…',
    'projectAgent.task.withdraw': 'Withdraw',
    'projectAgent.task.withdrawTitle': 'Withdraw task',
    'projectAgent.task.withdrawing': 'Withdrawing…',
    'projectAgent.task.withdrawConfirm': 'Withdrawing “{title}” will remove this task from the current list. Its output and evidence will be kept.',
    'projectAgent.task.keep': 'Keep task',
    'projectAgent.task.withdrawFailed': 'Could not withdraw the task. Please retry. Its output and evidence will be kept.',
    'projectAgent.chat.work.background': 'Tasks ({count})',
    'projectAgent.chat.context.basis': 'Result basis · {count} records',
    'projectAgent.chat.originalMessage': 'View original message',
    'projectAgent.chat.viewOriginal': 'View original',
    'projectAgent.chat.context.details': 'Reply details',
    'projectAgent.chat.context.title': 'Reply details',
    'projectAgent.chat.context.back': 'Back to reply details',
    'projectAgent.chat.context.unavailable': 'Details for this reply are currently unavailable.',
    'projectAgent.chat.context.memoryUnavailable': 'The related memories are unavailable.',
    'projectAgent.drawer.inspectBack': 'Back to bot profile',
    'projectAgent.drawer.evidenceUnavailable': 'This evidence is unavailable.',
    'projectAgent.evidence.title': 'Reply sources',
    'projectAgent.evidence.record': 'Operation record',
    'projectAgent.evidence.listHelp': 'Browse the saved operations referenced by this reply.',
    'projectAgent.evidence.historical': 'This is the content saved at the time of the operation.',
    'projectAgent.evidence.bodyMissing': 'Source recorded; detailed content was not saved',
    'projectAgent.evidence.notFound': 'This source record was not found',
    'projectAgent.evidence.readFailed': 'This record could not be loaded',
    'projectAgent.evidence.cannotVerify': 'This record cannot be used to check the conclusion. Return to reply details to view other sources.',
    'projectAgent.evidence.tryLater': 'Return to reply details and open it again. If it remains unavailable, it cannot be used to check the conclusion.',
    'projectAgent.evidence.emptyOutput': 'This operation produced no text output.',
    'projectAgent.drawer.botDescription': 'Coordinates work for this project, follows up on tasks and brings back results.',
    'projectAgent.drawer.acceptance.confirm': 'Your confirmation',
    'projectAgent.drawer.memory.details': 'Memory details',
    'projectAgent.chat.sessionState.running': 'Running',
    'projectAgent.chat.sessionState.runningAwaitingOutput': 'Still running · awaiting output',
    'projectAgent.chat.sessionState.waiting_user': 'Needs your input',
    'projectAgent.chat.sessionState.waiting_agent': 'With the main Bot',
    'projectAgent.chat.sessionState.verifying': 'Verifying',
    'projectAgent.chat.sessionState.result_ready': 'Awaiting your confirmation',
    'projectAgent.chat.sessionState.accepted': 'Accepted',
    'projectAgent.chat.sessionState.failed': 'Failed',
    'projectAgent.chat.sessionState.cancelled': 'Cancelled',
    'projectAgent.chat.sessionState.superseded': 'Superseded',
    'projectAgent.chat.verdict.passed': 'Verdict: verified',
    'projectAgent.chat.verdict.failed': 'Verdict: failed',
    'projectAgent.chat.verdict.partial': 'Verdict: partial',
    'projectAgent.chat.verdict.unverifiable': 'Verdict: unverifiable',
    'projectAgent.chat.surfacingLabel': 'Delivery: ',
    'projectAgent.chat.surfacing.interrupt': 'Immediate',
    'projectAgent.chat.surfacing.message': 'Show in the chat',
    'projectAgent.chat.surfacing.digest': 'Keep for the digest',
    'projectAgent.chat.surfacing.silent': 'Stay quiet',
    'projectAgent.chat.approve': 'Approve',
    'projectAgent.chat.approvePlan': 'Approve plan',
    'projectAgent.chat.planApprovalPending': 'Plan approval required',
    'projectAgent.chat.allowOnce': 'Allow once',
    'projectAgent.direct.readFile': 'Read file',
    'projectAgent.direct.writeFile': 'Write file',
    'projectAgent.direct.editFile': 'Edit file',
    'projectAgent.direct.listFiles': 'List files',
    'projectAgent.direct.searchFiles': 'Search files',
    'projectAgent.direct.readResult': 'Read tool result',
    'projectAgent.direct.queryGit': 'Query Git',
    'projectAgent.direct.runCommand': 'Run command',
    'projectAgent.direct.stopCommand': 'Stop command',
    'projectAgent.direct.webFetch': 'Web fetch',
    'projectAgent.direct.webSearch': 'Web search',
    'projectAgent.direct.readSkill': 'Read skill',
    'projectAgent.direct.runTool': 'Run tool',
    'projectAgent.direct.awaitingApproval': 'Awaiting approval',
    'projectAgent.direct.allowOnce': 'Allow once',
    'projectAgent.direct.noOsSandbox': 'This child process has no OS filesystem sandbox. Only one-time approval is available.',
    'projectAgent.direct.hookAsk': 'The pre-execution hook requires confirmation before this call.',
    'projectAgent.direct.askAccess': 'The current access level requires approval before this local action.',
    'projectAgent.direct.missingReview': 'Review details are missing. Deny this request, then reissue the action from its task.',
    'projectAgent.direct.onceOnlyReason': 'This approval applies only to this action.',
    'projectAgent.direct.risk': 'Risk {value}',
    'access.full_local_hint': 'Automatically allow admitted local calls, including compliant worktree commands. Out-of-scope and destructive commands remain blocked. Pre-execution hook prompts, reissue checks, and background exceptions still apply. Worktree commands currently lack OS filesystem isolation.',
    'access.full_local_menu_hint': 'Auto-allow compliant local & worktree commands (no OS isolation)',
    'projectAgent.direct.path': 'Path: {value}',
    'projectAgent.direct.writePreview': 'Write preview: {value}',
    'projectAgent.direct.editBefore': 'Before: {value}',
    'projectAgent.direct.editAfter': 'After: {value}',
    'projectAgent.direct.command': 'Command: {value}',
    'projectAgent.direct.directory': 'Working directory: {value}',
    'projectAgent.direct.defaultDirectory': 'Current session directory',
    'projectAgent.direct.target': 'Target: {value}',
    'projectAgent.direct.tool': 'Tool: {value}',
    'projectAgent.direct.showRaw': 'View raw details',
    'projectAgent.direct.hideRaw': 'Hide raw details',
    'projectAgent.direct.oneStep': '{count} step',
    'projectAgent.direct.steps': '{count} steps',
    'projectAgent.direct.actionCount': '{action} ×{count}',
    'projectAgent.direct.duration': '{seconds}s',
    'projectAgent.direct.succeeded': 'Succeeded',
    'projectAgent.direct.legacyClaimBlocked': 'This tool call was blocked because an earlier task’s stop could not be confirmed. The host will try to release proven-dead claims; this control is a diagnostic fallback.',
    'projectAgent.direct.legacyClaimReview': '核查工作区保护',
    'projectAgent.direct.legacyClaimRequested': 'Host review requested. Confirm only claims that are still unproven; proven-dead claims are released by the host.',
    'projectAgent.direct.legacyClaimReleased': 'This protection has been released. You can retry the original action.',
    'projectAgent.direct.legacyClaimUnavailable': 'The host cannot safely release this protection yet. Check the execution in the workspace that owns the original task.',
    'projectAgent.direct.failed': 'Failed',
    'projectAgent.direct.skipped': 'Skipped',
    'projectAgent.chat.allowTask': 'Repeat this operation for this task',
    'projectAgent.chat.allowImage': 'Allow this image for this session',
    'projectAgent.chat.activity.permission': 'Waiting for permission',
    'projectAgent.process.awaiting_permission': 'Waiting for permission',
    'projectAgent.process.permissionTitle': 'Waiting for permission · {tool}',
    'projectAgent.process.permissionNote': 'This step needs permission and has not read the image. Allow, deny or cancel in the conversation permission card.',
    'projectAgent.process.image': 'View image',
    'projectAgent.chat.cancelImageRead': 'Cancel this read',
    'projectAgent.chat.imageWaitLimit': 'Permission waits up to 5 minutes. Allowing continues this read.',
    'projectAgent.chat.imageTimeout': 'Permission timed out. This request did not read the image. Start a new request if needed.',
    'projectAgent.chat.imageCancelled': 'This image read was cancelled.',
    'projectAgent.chat.imageDenied': 'This image read was denied.',
    'projectAgent.chat.imageApproved': 'Permission granted. Continuing this image read.',
    'projectAgent.chat.approvalReceipt.title': 'Operation permission record',
    'projectAgent.chat.approvalReceipt.approved': 'Permission granted',
    'projectAgent.chat.approvalReceipt.denied': 'Denied',
    'projectAgent.chat.approvalReceipt.cancelled': 'Cancelled',
    'projectAgent.chat.approvalReceipt.expired': 'Expired',
    'projectAgent.chat.approvalReceipt.closed': 'Closed',
    'projectAgent.chat.imageUnavailable': 'This permission request ended without reading the image. Start a new request if needed.',
    'projectAgent.chat.imageReadNotice': 'Read this image for the current model. Allowing it for this session covers only this image, for this bot and its tasks, valid for 30 minutes.',
    'projectAgent.chat.approveContinue': 'Approve and continue',
    'projectAgent.chat.reject': 'Reject',
    'projectAgent.chat.answer': 'Answer',
    'projectAgent.policy.planApproval': 'Approve plans before starting',
    'projectAgent.policy.planApproval.never': 'Start directly',
    'projectAgent.policy.planApproval.writes': 'Approve write tasks',
    'projectAgent.policy.planApproval.always': 'Approve every task',
    'projectAgent.policy.acceptance.auto': 'Accept eligible results automatically',
    'projectAgent.policy.acceptance.confirm': 'I confirm results',
    'projectAgent.policy.models': 'Bot models',
    'projectAgent.model.defaults': 'Defaults and tiers',
    'projectAgent.model.botOnly': 'This bot',
    'projectAgent.model.nextReply': 'Applies to future replies or new tasks',
    'projectAgent.model.replyLock': 'Can\'t switch models while a reply is in progress',
    'projectAgent.model.runningReply': 'Model used by the current reply',
    'projectAgent.model.unavailable': 'Choose model',
    'projectAgent.model.select': 'Choose bot model',
    'projectAgent.model.noEffort': 'No adjustable effort',
    'projectAgent.access.changed': 'The Bot access policy changed. This previous request is closed; future actions use the current policy.',
    'projectAgent.access.label': 'Bot and task access',
    'projectAgent.access.scope': 'Applies to future actions by this Bot and all its tasks. Role limits and explicit denials still apply.',
    'projectAgent.access.loading': 'Loading access…',
    'projectAgent.access.failed': 'Access could not be saved or read. The previous policy is retained. Retry.',
    'projectAgent.access.retry': 'Retry access',
    'projectAgent.model.saveFailed': 'Model settings were not saved. Please retry.',
    'projectAgent.policy.modelsHint': 'Choose this bot’s model and reasoning effort directly. Conversation changes apply to future replies; task changes apply to new tasks.',
    'projectAgent.policy.inherit': 'Use global routing',
    'projectAgent.policy.autoPool': 'Configured automatic pool',
    'projectAgent.policy.moreRoles': 'More roles',
    'projectAgent.policy.fewerRoles': 'Fewer roles',
    'projectAgent.policy.scope': 'Allowed models',
    'projectAgent.policy.scope.all': 'All configured models',
    'projectAgent.policy.scope.restricted': 'Selected models only',
    'projectAgent.policy.localOnly': 'Use local models only',
    'projectAgent.chat.confirmResult': 'Confirm result',
    'projectAgent.chat.confirmCompletion': 'Confirm criteria met',
    'projectAgent.chat.reviewReport': 'View report',
    'projectAgent.chat.completionHint': 'The report is ready. Review these items before continuing checks. Tell me if changes are needed.',
    'projectAgent.chat.retryCompletion': 'Retry checks',
    'projectAgent.chat.completionRetryHint': 'Your review was saved, but checks could not start. You can retry.',
    'projectAgent.chat.resultChanged': 'The task state changed and cannot be confirmed yet. The latest progress has been refreshed.',
    'projectAgent.chat.acceptReadme': 'Write README',
    'projectAgent.chat.actionFailed': 'Action failed. Please try again',
    'projectAgent.chat.draftLoading': 'Restoring draft…',
    'projectAgent.chat.draftSaveFailed': 'Draft not saved. Its contents remain in this window. Retry; unsaved input will not be sent.',
    'projectAgent.chat.draftConflict': 'Another window changed this draft. Copy the contents in this window before reopening to preserve both edits.',
    'projectAgent.chat.inputUnconfirmed': 'Delivery is unconfirmed. The original message is retained.',
    'projectAgent.chat.retrySameInput': 'Retry same message',
    'projectAgent.chat.restoreToDraft': 'Move to input',
    'projectAgent.chat.removePending': 'Remove',
    'projectAgent.chat.deletePending': 'Delete',
    'projectAgent.chat.confirmDiscardPending': 'Confirm remove',
    'projectAgent.chat.cancelDiscardPending': 'Cancel',
    'projectAgent.chat.discardUnconfirmedHint': 'Removes only the local notice. If already received, processing will continue.',
    'projectAgent.chat.restoreDraftOccupied': 'Input already has a draft. Clear or send it before moving this back.',
    'projectAgent.chat.restoredUnconfirmedNotice': 'Moved back to input. If the original message already arrived, it will not be recalled.',
    'projectAgent.composer.runtimeOverride.label': 'Engine for this turn',
    'projectAgent.composer.runtimeOverride.active': 'This turn: {engine}',
    'projectAgent.composer.runtimeOverride.clear': 'Clear the engine override and use the default',
    'projectAgent.composer.runtimeOverride.checking': 'Checking engine admission…',
    'projectAgent.composer.runtimeOverride.unavailable': 'Core has not confirmed this engine can run.',
    'projectAgent.composer.runtimeOverride.refresh': 'Probe engines again',
    'projectAgent.chat.restoredClosedQuestionNotice': 'The original question is closed. Your content was moved back to input so you can send it as a new message.',
    'projectAgent.chat.inputRejected': 'Message was rejected. Edit and send again.',
    'projectAgent.chat.inputRejectedQuestionClosed': 'The original question is closed; message was not sent.',
    'projectAgent.chat.inputRejectedResourceFeedback': 'Referenced resources are no longer valid; message was not sent.',
    'projectAgent.chat.inputRejectedTargetUnavailable': 'Target conversation is unavailable; message was not sent.',
    'projectAgent.chat.inputRejectedImageUnsupported': 'This engine does not support image attachments. Switch to an engine that supports images or remove the image and resend.',
    'projectAgent.chat.inputRejectedAttachmentMimeUnsupported': 'This engine only supports PNG, JPG, WebP, or GIF images. Convert the image or switch to Peer Core and resend.',
    'projectAgent.chat.inputRejectedAttachmentTooLarge': 'The image size or count exceeds this engine\'s limit. Compress the image or send fewer images.',
    'projectAgent.chat.inputRejectedAttachmentUnsupported': 'This engine does not support this attachment type. Remove it or switch to Peer Core and resend.',
    'projectAgent.chat.inputRejectedRuntimeUnavailable': 'The selected engine or model is currently unavailable. Switch engines or check settings and try again.',
    'projectAgent.chat.inputRejectedReadonly': 'This conversation is read-only or has been handed off. Continue in the new conversation.',
    'projectAgent.chat.inputRejectedConflict': 'The thread or engine state changed before sending. Your message was not sent; try sending again.',
    'projectAgent.chat.inputRejectedEmpty': 'Message is empty and was not sent.',
    'projectAgent.chat.inputRejectedTooLarge': 'Message exceeds the maximum length. Shorten it and send again.',
    'projectAgent.chat.inputRejectedAttachmentInvalid': 'Attachments exceed the limit or are invalid. Check your attachments and try again.',
    'projectAgent.chat.inputRejectedMatterUnavailable': 'This matter or its run is currently unavailable; message was not sent.',
    'projectAgent.chat.inputRejectedBrowserSelection': 'The attached browser page or selection has expired. Re-select it and send again.',
    'projectAgent.chat.composerImageUnsupportedHint': 'This engine does not support image attachments. Switch to an engine that supports images below, or remove the image to send.',
    'projectAgent.chat.inputDeliveryIssue': 'Input received; the subsequent handoff needs attention in the original task.',
    'projectAgent.chat.planDecisionRecord': 'Plan decision record',
    'projectAgent.chat.decisionUpdating': 'Decision submitted. Reading the current state…',
    'projectAgent.chat.verificationPending': 'Verification has no conclusion yet',
    'projectAgent.drawer.title': 'Bot settings',
    'projectAgent.drawer.close': 'Close',
    'projectAgent.drawer.back': 'Back to tasks',
    'projectAgent.drawer.sceneBack': 'Back to details',
    'projectAgent.drawer.missing': 'None yet',
    'projectAgent.drawer.tab.general': "General",
    'projectAgent.drawer.tab.brain': "Brain & Tools",
    'projectAgent.drawer.tab.permissions': "Permissions",
    'projectAgent.drawer.watchDetail': "Plan and watch details",
    'projectAgent.drawer.leaseTimeline': 'Cross-Bot lease timeline',
    'projectAgent.access.default': "Default access (synced with chat)",
    'projectAgent.drawer.settings.proactivityHint': 'Adjust how often the bot surfaces progress and risks.',
    'projectAgent.drawer.settings.planApprovalHint': 'Choose which tasks need plan approval before work begins.',
    'projectAgent.drawer.settings.acceptanceHint': 'Choose how finished tasks are accepted.',
    'projectAgent.drawer.settings.communicationStyleSummary': 'Adjust how detailed and formal replies are.',
    'projectAgent.drawer.settings.unknownOutcomeSummary': 'Let the host verify evidence before releasing blocked work.',
    'projectAgent.drawer.settings.customizeAvatar': "Customize avatar",
    'projectAgent.drawer.settings.workshopTitle': "Cat avatar workshop",
    'projectAgent.drawer.settings.workshopDone': "Done",
    'projectAgent.drawer.settings.peerIdentity': "Global bot",
    'projectAgent.drawer.settings.projectIdentity': "Project bot",
    'projectAgent.drawer.settings.openGlobal': "Open global settings",
    'projectAgent.drawer.settings.removeHint': "Remove this bot from the workspace",
    'projectAgent.drawer.settings.confirmRemove': "Confirm removal",
    'projectAgent.drawer.settings.cancelDelete': "Cancel",
    'projectAgent.drawer.settings.builtinsPermissions': "Permissions",
    'projectAgent.capabilities.connected': "Connected",
    'projectAgent.drawer.tab.overview': 'Overview',
    'projectAgent.drawer.tab.tasks': 'Tasks',
    'projectAgent.drawer.tab.objectives': 'Objectives',
    'projectAgent.drawer.tab.capabilities': 'Tools',
    'projectAgent.drawer.tab.memory': 'Memory',
    'projectAgent.drawer.tab.settings': 'Settings',
    'projectAgent.capabilities.trigger': 'Configured robot capabilities',
    'projectAgent.capabilities.triggerCount': '{count} configured capabilities',
    'projectAgent.capabilities.inheritedTrigger': 'View shared capabilities inherited from "{bot}"',
    'projectAgent.capabilities.title': 'Mounted Capabilities',
    'projectAgent.capabilities.subtitle': 'All child tasks spawned by this bot automatically share this capability set.',
    'projectAgent.capabilities.inheritedTitle': 'Inherited from "{bot}"',
    'projectAgent.capabilities.inheritedSubtitle': 'Child tasks share their parent bot’s capabilities and do not mount separately.',
    'projectAgent.capabilities.inheritedReadOnlyHint': 'Read-only task: write/external MCP tools are filtered automatically.',
    'projectAgent.capabilities.adjustOnBot': 'Adjust on bot',
    'projectAgent.capabilities.resetGlobal': 'Reset to global',
    'projectAgent.capabilities.manageGlobal': 'Manage global plugins',
    'projectAgent.capabilities.openInDrawer': 'Open in drawer',
    'projectAgent.capabilities.group.skills': 'Skills',
    'projectAgent.capabilities.group.mcp': 'MCP Services',
    'projectAgent.capabilities.group.builtin': 'Built-in capabilities (read-only)',
    'projectAgent.capabilities.builtinHint': 'Governed by the bot’s access level and task read-only policy.',
    'projectAgent.capabilities.builtin.files': 'Files & workspace inspection',
    'projectAgent.capabilities.builtin.shell': 'Local shell execution',
    'projectAgent.capabilities.builtin.web': 'Web fetch & research',
    'projectAgent.capabilities.empty.skills': 'No skills installed yet. Install them in the global plugins library.',
    'projectAgent.capabilities.empty.mcp': 'No MCP servers configured yet. Add them in the global plugins library.',
    'projectAgent.capabilities.empty.inherited': 'No Skills or MCP servers are mounted on this bot; this task uses built-in capabilities only.',
    'projectAgent.capabilities.badge.workspace': 'Project',
    'projectAgent.capabilities.badge.overrideOn': 'Bot on',
    'projectAgent.capabilities.badge.overrideOff': 'Bot off',
    'projectAgent.capabilities.badge.globalOff': 'Global off',
    'projectAgent.capabilities.badge.unhealthy': 'Unhealthy',
    'projectAgent.capabilities.badge.untrusted': 'Untrusted',
    'projectAgent.capabilities.toolsCount': '{count} tools',
    'projectAgent.capabilities.overviewLabel': 'Configured capabilities',
    'projectAgent.capabilities.overviewSummary': '{skills} Skills · {mcps} MCP',
    'projectAgent.capabilities.overviewEmpty': 'Built-ins only',
    'projectAgent.capabilities.saveFailed': 'Failed to save capability changes. Please retry.',
    'projectAgent.capabilities.loading': 'Loading capabilities…',
    'projectAgent.drawer.folder': 'Bound folder',
    'projectAgent.drawer.folderMissing': 'Folder not found or moved. Rebinding keeps this conversation and memory.',
    'projectAgent.drawer.rebindFolder': 'Rebind folder',
    'projectAgent.drawer.changeFolder': 'Change folder',
    'projectAgent.drawer.rebinding': 'Binding…',
    'projectAgent.drawer.rebindSuccess': 'Bound to the new folder',
    'projectAgent.drawer.rebindError.pathTaken': 'This folder is already bound to another bot.',
    'projectAgent.drawer.rebindError.notFound': 'The selected folder does not exist or cannot be accessed.',
    'projectAgent.drawer.rebindError.failed': 'Could not rebind the folder. Please try again.',
    'projectAgent.drawer.noPath': 'No folder yet',
    'projectAgent.drawer.reveal': 'Show in Finder',
    'projectAgent.drawer.brief': 'Project brief',
    'projectAgent.drawer.briefEmpty': 'No project brief yet',
    'projectAgent.drawer.running': 'Tasks in progress',
    'projectAgent.drawer.runningEmpty': 'Nothing is in progress',
    'projectAgent.drawer.acceptance': 'How results are accepted',
    'projectAgent.drawer.acceptance.auto': 'Automatic',
    'projectAgent.drawer.acceptance.pending': 'Results are accepted automatically. You can’t change this setting for this bot yet.',
    'projectAgent.drawer.model': 'Conversation model',
    'projectAgent.drawer.modelEmpty': 'Follow the global routing',
    'projectAgent.drawer.model.pending': 'A per-project model scope does not have its own save path yet. This shows the global conversation model.',
    'projectAgent.drawer.tasksEmpty': 'No tasks yet',
    'projectAgent.drawer.showAll': 'Show all',
    'projectAgent.drawer.collapse': 'Show less',
    'projectAgent.drawer.group.needsYou': 'Needs you',
    'projectAgent.drawer.group.running': 'In progress',
    'projectAgent.drawer.group.queued': 'Queued',
    'projectAgent.drawer.group.done': 'Ended',
    'projectAgent.drawer.group.paused': 'Paused',
    'projectAgent.drawer.supersededBy': 'Replaced by “{task}”',
    'projectAgent.drawer.resume': 'Resume',
    'projectAgent.drawer.resumeFailed': 'Could not resume. Please retry.',
    'projectAgent.drawer.replacement': 'a later task',
    'projectAgent.drawer.group.history': 'History',
    'projectAgent.drawer.group.classic': 'Earlier tasks',
    'projectAgent.drawer.historyEmpty': 'No history to continue',
    'projectAgent.drawer.continueHistory': 'Hand this to the bot',
    'projectAgent.drawer.historyPartial': 'This chat has tool or attachment material that will not come along. Hand it to the bot anyway?',
    'projectAgent.drawer.historyPartialConfirm': 'Continue anyway',
    'projectAgent.drawer.historyPickBot': 'Choose a bot',
    'projectAgent.drawer.classicOpen': 'Open the original conversation',
    'projectAgent.drawer.legacyAutomations': 'Automations (legacy)',
    'projectAgent.drawer.legacyAutomationsEmpty': 'This project has no legacy automations',
    'projectAgent.drawer.anchor': 'Source message ID',
    'projectAgent.drawer.frozenModel': 'Execution model',
    'projectAgent.task.frozenModel': 'Frozen execution model for this task: {name}',
    'projectAgent.task.frozenModelWithEffort': 'Frozen execution model for this task: {name} (Thinking effort: {effort})',
    'projectAgent.task.roleDispatchedTask': '{name} · Dispatched task',
    'projectAgent.task.roleGuidance': '{name} · Guidance',
    'projectAgent.task.roleUser': 'You',
    'projectAgent.task.subagent': 'Sub-agent',
    'projectAgent.task.subagentWithModel': 'Sub-agent · {model}',
    'projectAgent.task.briefMatterSummary': 'Execute against the current Matter specification',
    'projectAgent.task.briefSuccessCriteria': 'Success criteria',
    'projectAgent.task.briefTurnBudget': 'Turn budget: {count} turns',
    'projectAgent.task.briefExpand': 'Show full instructions',
    'projectAgent.task.briefCollapse': 'Collapse',
    'projectAgent.drawer.conclusion': 'Conclusion',
    'projectAgent.drawer.evidence': 'Evidence',
    'projectAgent.drawer.progress': 'Latest progress',
    'projectAgent.drawer.openScene': 'View work conversation',
    'projectAgent.drawer.scene': 'Work conversation',
    'projectAgent.drawer.sceneMissing': 'No work conversation yet',
    'projectAgent.drawer.task.created': 'Created {time}',
    'projectAgent.drawer.task.conversation': 'Back to conversation',
    'projectAgent.drawer.task.question': "A question for you",
    'projectAgent.drawer.task.followUp': "{name} handles the next step",
    'projectAgent.drawer.task.followUpEnded': "Ask a follow-up",
    'projectAgent.drawer.task.endedQuestion': "Ask about the result or add a new requirement in the main conversation.",
    'projectAgent.drawer.task.askEnded': "Follow up with {name}",
    'projectAgent.drawer.task.askEndedDraft': "Please explain the result and supporting evidence for “{title}”.",
    'projectAgent.drawer.task.noQuestion': "When your decision is needed, {name} will ask a specific question in the conversation. You can review the task or ask for an update here.",
    'projectAgent.drawer.task.answer': "Answer in the conversation",
    'projectAgent.drawer.task.ask': "Ask {name} for an update",
    'projectAgent.drawer.task.askDraft': "How is “{title}” progressing? Please explain any blocker and the next step. If you need my decision, ask a specific question.",
    'projectAgent.drawer.task.draftHint': "Prepares a message for you to review and send.",
    'projectAgent.drawer.task.update': "Latest note from {name}",
    'projectAgent.drawer.task.viewUpdate': "View the full note in the conversation",
    'projectAgent.drawer.task.instructions': "Internal task instructions",
    'projectAgent.drawer.task.description': 'Task description',
    'projectAgent.drawer.task.descriptionMissing': 'The task description is unavailable. Return to the conversation to see the original request.',
    'projectAgent.drawer.task.openConversation': 'Open full conversation',
    'projectAgent.drawer.task.conversationUnavailable': 'Full conversation is currently unavailable',
    'projectAgent.drawer.task.openFull': 'Task details',
    'projectAgent.drawer.task.closeFull': 'Hide details',
    'projectAgent.drawer.task.progressNote': 'Latest note: {content}',
    'projectAgent.drawer.task.progressPending': 'No further progress update yet.',
    'projectAgent.drawer.task.information': 'Task information',
    'projectAgent.drawer.task.readingReport': 'Reading task information…',
    'projectAgent.drawer.task.reportUnavailable': 'Task information is unavailable. Please retry.',
    'projectAgent.drawer.task.reportStale': 'Task information could not be refreshed. The last read is shown below.',
    'projectAgent.drawer.task.noReport': 'No additional task information yet.',
    'projectAgent.drawer.task.id': 'Task ID',
    'projectAgent.drawer.task.records': 'Execution records · {count}',
    'projectAgent.drawer.task.verification': 'Verification',
    'projectAgent.drawer.task.verificationScope': 'Applies to the current task evidence; verification does not imply acceptance.',
    'projectAgent.drawer.task.verificationChecks': 'Checks',
    'projectAgent.drawer.task.verificationEvidence': 'Task results and evidence',
    'projectAgent.drawer.task.verificationIndependent': 'Independent review',
    'projectAgent.drawer.task.verificationHistory': 'Review history',
    'projectAgent.drawer.task.verificationHistorical': 'Historical diagnostics do not establish the current verdict.',
    'projectAgent.drawer.task.verificationPassed': 'Passed',
    'projectAgent.drawer.task.verificationFailed': 'Failed',
    'projectAgent.drawer.task.verificationMissing': 'Not reviewed',
    'projectAgent.drawer.task.verificationNotRequired': 'Not required',
    'projectAgent.drawer.task.verificationNotReviewed': 'Not independently reviewed',
    'projectAgent.drawer.task.verificationQualityCriteria': 'Quality criteria',
    'projectAgent.drawer.task.verificationOther': 'Other check',
    'projectAgent.drawer.task.hint.confirm': '{name} follows up on this task in the main conversation.',
    'projectAgent.drawer.task.hint.failed': 'The task could not finish. {name} explains the next steps in the main conversation.',
    'projectAgent.drawer.task.hint.ended': 'Review {name}’s delivery or ask a follow-up in the main conversation.',
    'projectAgent.drawer.task.hint.working': '{name} reports progress and results in the main conversation.',
    'projectAgent.drawer.objective.source': 'Objective',
    'projectAgent.drawer.objective.empty': 'No ongoing objectives',
    'projectAgent.drawer.objective.hint': 'Tell this bot what to work on or watch over time.',
    'projectAgent.drawer.objective.active': 'Active',
    'projectAgent.drawer.objective.paused': 'Paused',
    'projectAgent.drawer.objective.achieved': 'Achieved',
    'projectAgent.drawer.objective.abandoned': 'Abandoned',
    'projectAgent.drawer.objective.pending': 'Awaiting your confirmation',
    'projectAgent.drawer.objective.report_only': 'Report only',
    'projectAgent.drawer.objective.propose': 'Propose first',
    'projectAgent.drawer.objective.act': 'Act directly',
    'projectAgent.drawer.objective.autonomy': 'Autonomy',
    'projectAgent.drawer.objective.budget': 'Automatic tasks per day',
    'projectAgent.drawer.objective.probes': 'Checks per day',
    'projectAgent.drawer.objective.autoAccept': 'Allow automatic acceptance',
    'projectAgent.drawer.objective.autoUsage': 'Automatic tasks today {used}/{limit}',
    'projectAgent.drawer.objective.usage': 'Checks today {used}/{limit}',
    'projectAgent.drawer.objective.watch.unavailable': 'Check temporarily unavailable',
    'projectAgent.drawer.objective.watch.auth': 'Sign in to GitHub to check CI',
    'projectAgent.drawer.objective.watch.cli': 'GitHub CLI is required to check CI',
    'projectAgent.drawer.objective.watch.daily': 'Daily check limit reached',
    'projectAgent.drawer.objective.watch.hourly': 'Hourly check limit reached',
    'projectAgent.drawer.objective.watch.scope': 'Path is outside this project',
    'projectAgent.drawer.objective.watch.range': 'Watch range is too large; narrow the paths',
    'projectAgent.drawer.objective.watch.model': 'No observation model is configured',
    'projectAgent.drawer.objective.watch.cancelled': 'Check stopped',
    'projectAgent.drawer.objective.last': 'Last check',
    'projectAgent.drawer.objective.next': 'Next check',
    'projectAgent.drawer.objective.unchecked': 'Not checked yet',
    'projectAgent.drawer.objective.event': 'Check on events',
    'projectAgent.drawer.objective.edit': 'Edit plan',
    'projectAgent.drawer.objective.save': 'Save',
    'projectAgent.drawer.objective.cancel': 'Cancel',
    'projectAgent.drawer.objective.pause': 'Pause',
    'projectAgent.drawer.objective.resume': 'Resume',
    'projectAgent.drawer.objective.reopen': 'Reopen',
    'projectAgent.drawer.objective.abandon': 'Abandon',
    'projectAgent.drawer.objective.failed': 'Could not save. Refresh and retry.',
    'projectAgent.drawer.objective.loading': 'Loading objectives',
    'projectAgent.drawer.objective.title': 'Title',
    'projectAgent.drawer.objective.outcome': 'Desired outcome',
    'projectAgent.drawer.objective.tasks': 'Related tasks',
    'projectAgent.drawer.objective.noTasks': 'No related tasks yet',
    'projectAgent.drawer.objectives.body': 'Objectives will open in a later version',
    'projectAgent.drawer.objectives.hint': 'For now, you can give this bot specific tasks in chat.',
    'projectAgent.drawer.memory.empty': 'No memories yet',
    'projectAgent.drawer.memory.emptyHint': 'Project facts, preferences, and decisions remembered by the bot will appear here.',
    'projectAgent.drawer.memory.filterEmpty': 'No memories match these filters',
    'projectAgent.drawer.memory.controls': 'Memory settings',
    'projectAgent.drawer.memory.review.stale': 'Review unused memory {ids}',
    'projectAgent.drawer.memory.review.merge': 'Review similar memories for merging: {ids}',
    'projectAgent.drawer.memory.health': '{active} active · {pending} pending · {conflicts} conflicts',
    'projectAgent.drawer.memory.consolidate': 'Tidy memories',
    'projectAgent.drawer.memory.purge': 'Delete permanently',
    'projectAgent.drawer.memory.purgePrompt': 'Permanently delete this memory and its managed copies? This cannot be undone.',
    'projectAgent.drawer.memory.purgeConfirm': 'Confirm permanent deletion',
    'projectAgent.drawer.memory.saved': 'Saved memories',
    'projectAgent.drawer.memory.page': '{start}–{end} / {total}',
    'projectAgent.drawer.memory.previous': 'Previous page',
    'projectAgent.drawer.memory.next': 'Next page',
    'projectAgent.drawer.memory.scope.project': 'This project',
    'projectAgent.drawer.memory.scope.global': 'All projects',
    'projectAgent.drawer.memory.readonly': 'Pin, revoke, restore, and export these memories',
    'projectAgent.drawer.memory.filter.kind': 'Kind',
    'projectAgent.drawer.memory.filter.trust': 'Trust',
    'projectAgent.drawer.memory.filter.status': 'Status',
    'projectAgent.drawer.memory.filter.all': 'All',
    'projectAgent.drawer.memory.kind.fact': 'Fact',
    'projectAgent.drawer.memory.kind.preference': 'Preference',
    'projectAgent.drawer.memory.review.pending': 'Awaiting your confirmation',
    'projectAgent.drawer.memory.review.project': 'This project only',
    'projectAgent.drawer.memory.review.global': 'All projects',
    'projectAgent.drawer.memory.review.ignore': 'Ignore for 30 days',
    'projectAgent.drawer.memory.review.learned': 'Just learned',
    'projectAgent.drawer.memory.review.undo': 'Undo',
    'projectAgent.drawer.memory.kind.project_preference': 'Project preference',
    'projectAgent.drawer.memory.kind.user_profile': 'User profile',
    'projectAgent.drawer.memory.kind.user_preference': 'User preference',
    'projectAgent.drawer.memory.kind.cross_project_rule': 'Cross-project rule',
    'projectAgent.drawer.memory.kind.decision': 'Decision',
    'projectAgent.drawer.memory.kind.procedure': 'Procedure',
    'projectAgent.drawer.memory.kind.responsibility': 'Responsibility',
    'projectAgent.drawer.memory.trust.stated': 'Stated',
    'projectAgent.drawer.memory.trust.verified': 'Verified',
    'projectAgent.drawer.memory.status.active': 'Active',
    'projectAgent.drawer.memory.status.forgotten': 'Revoked',
    'projectAgent.drawer.memory.sources': 'Sources',
    'projectAgent.drawer.memory.status.expired': 'Expired',
    'projectAgent.drawer.memory.status.conflicted': 'Conflicted',
    'projectAgent.drawer.memory.needsReverify': 'Possibly outdated · Needs verification',
    'projectAgent.drawer.memory.keepThis': 'Keep this memory',
    'projectAgent.drawer.memory.pin': 'Pin',
    'projectAgent.drawer.memory.unpin': 'Unpin',
    'projectAgent.drawer.memory.revoke': 'Revoke',
    'projectAgent.drawer.memory.restore': 'Restore',
    'projectAgent.drawer.memory.edit': 'Edit',
    'projectAgent.drawer.memory.save': 'Save',
    'projectAgent.drawer.memory.exportJson': 'Export JSON',
    'projectAgent.drawer.memory.exportMarkdown': 'Export Markdown',
    'projectAgent.drawer.memory.projectSwitch': 'Project memory',
    'projectAgent.drawer.memory.useMemory': 'Global memory',
    'projectAgent.drawer.memory.learnPreferences': 'Learn preferences from my habits',
    'projectAgent.drawer.memory.autoCurate': 'Automatic curation',
    'projectAgent.drawer.memory.coveredGlobal': 'Paused here while global memory is off.',
    'projectAgent.drawer.memory.coveredProject': 'Paused here while project memory is off.',
    'projectAgent.drawer.memory.coveredCurator': 'Paused while automatic curation is off.',
    'projectAgent.drawer.memory.effectiveOn': 'Effective in this project',
    'projectAgent.drawer.memory.effectiveOff': 'Inactive in this project',
    'projectAgent.drawer.memory.unknown': 'Switch status unavailable',
    'projectAgent.drawer.memory.applying': 'Applying settings…',
    'projectAgent.drawer.memory.appliedVersion': 'Applied version {version}',
    'projectAgent.drawer.memory.partial': 'Only part of the change applied. The controls show the current saved settings.',
    'projectAgent.drawer.memory.conflict': 'Settings changed elsewhere. Review the refreshed values and try again.',
    'projectAgent.drawer.memory.commitFailed': 'The change could not be confirmed. Review the current state before trying again.',
    'projectAgent.drawer.memory.invalidSettings': 'Global memory settings are unreadable. Check the memory field in settings.json.',
    'projectAgent.drawer.memory.invalidProfile': 'Project memory settings are unreadable. Check memoryEnabled in this project’s profile.json.',
    'projectAgent.drawer.memory.invalidScope': 'The current project could not be resolved.',
    'projectAgent.drawer.memory.policyUnavailable': 'The host could not confirm the memory policy.',
    'projectAgent.drawer.memory.rootPublished': 'The archive has been migrated. Routine memory access is protected in this version.',
    'projectAgent.drawer.memory.rootIncomplete': 'Migration is incomplete. The memory archive is protected.',
    'projectAgent.drawer.memory.rootUnsupported': 'This archive requires a newer version of Peer and is protected.',
    'projectAgent.drawer.memory.rootInvalid': 'The archive format is unreadable. Check the migration status.',
    'projectAgent.drawer.memory.rootDrift': 'Legacy writes were detected after migration. The archive is protected.',
    'projectAgent.drawer.memory.disabledNotice': 'Routine memory is off. Your existing archive is preserved.',
    'projectAgent.drawer.settings.name': 'Name',
    'projectAgent.drawer.settings.appearance': 'Appearance',
    'projectAgent.drawer.settings.workflow': 'Working style',
    'projectAgent.drawer.settings.runtime': 'Runtime and global settings',
    'projectAgent.drawer.settings.globalScope': 'Applies to all bots',
    'projectAgent.drawer.settings.advancedModels': 'More roles and model limits',
    'projectAgent.drawer.settings.save': 'Save',
    'projectAgent.drawer.settings.avatar': 'Avatar',
    'projectAgent.drawer.settings.avatarWorkshop': 'Cat avatar workshop',
    'projectAgent.drawer.settings.avatarAutoSaved': 'Auto-saved',
    'projectAgent.drawer.settings.avatarBareCoat': 'Bare coat · pick an accessory below',
    'projectAgent.drawer.settings.avatarPhoto': 'Custom avatar',
    'projectAgent.drawer.settings.avatarTryOn': 'Try on · {name}',
    'projectAgent.drawer.settings.avatarRemove': 'Remove {name}',
    'projectAgent.drawer.settings.avatarBubbleSync': '{color} · chat tint',
    'projectAgent.drawer.settings.avatarColorSync': '{color} · matches avatar and chat bubbles',
    'projectAgent.drawer.settings.avatarHint.coat': 'Hover to preview a coat',
    'projectAgent.drawer.settings.avatarHint.head': 'Hover to try on. Select again to remove.',
    'projectAgent.drawer.settings.avatarHint.neck': 'Hover to try on. Select again to remove.',
    'projectAgent.drawer.settings.avatarCount.coat': '{count} coats',
    'projectAgent.drawer.settings.avatarCount.head': '{count} styles',
    'projectAgent.drawer.settings.avatarCount.neck': '{count} styles',
    'projectAgent.drawer.settings.avatarNew': 'Shuffle',
    'projectAgent.drawer.settings.avatarClearAccessories': 'Remove all',
    'projectAgent.drawer.settings.avatarTab.head': 'Headwear',
    'projectAgent.drawer.settings.avatarTab.neck': 'Neckwear',
    'projectAgent.drawer.settings.avatarHead.none': 'No headwear',
    'projectAgent.drawer.settings.avatarHead.beret': 'Beret',
    'projectAgent.drawer.settings.avatarHead.glasses': 'Round glasses',
    'projectAgent.drawer.settings.avatarHead.beanie': 'Beanie',
    'projectAgent.drawer.settings.avatarHead.vermeer': 'Pearl earring',
    'projectAgent.drawer.settings.avatarHead.straw': 'Straw hat',
    'projectAgent.drawer.settings.avatarHead.headphones': 'Headphones',
    'projectAgent.drawer.settings.avatarHead.crown': 'Little crown',
    'projectAgent.drawer.settings.avatarNeck.none': 'No neckwear',
    'projectAgent.drawer.settings.avatarNeck.bowtie': 'Bow tie',
    'projectAgent.drawer.settings.avatarNeck.scarf': 'Scarf',
    'projectAgent.drawer.settings.avatarNeck.sweater': 'Knit collar',
    'projectAgent.drawer.settings.avatarNeck.moon': 'Moon bell',
    'projectAgent.drawer.settings.avatarNeck.sailor': 'Sailor collar',
    'projectAgent.drawer.settings.avatarNeck.cape': 'Little cape',
    'projectAgent.drawer.settings.avatarColor': 'Theme color',
    'projectAgent.drawer.settings.avatarTab.coat': 'Coat',
    'projectAgent.drawer.settings.avatarCoat.circle': 'Black cat',
    'projectAgent.drawer.settings.avatarCoat.square': 'Calico',
    'projectAgent.drawer.settings.avatarCoat.pill': 'Ginger',
    'projectAgent.drawer.settings.avatarCoat.arch': 'Siamese',
    'projectAgent.drawer.settings.avatarCoat.hex': 'British Blue',
    'projectAgent.drawer.settings.avatarCoat.diamond': 'Tuxedo',
    'projectAgent.drawer.settings.avatarCoat.triangle': 'Ragdoll',
    'projectAgent.drawer.settings.avatarCoat.star': 'Silver shaded',
    'projectAgent.drawer.settings.avatarColorImageHint': 'Pick a coat or theme color, or shuffle to switch back to a cat.',
    'projectAgent.drawer.settings.avatarColor.0': 'Cobalt blue',
    'projectAgent.drawer.settings.avatarColor.1': 'Coral red',
    'projectAgent.drawer.settings.avatarColor.2': 'Amber orange',
    'projectAgent.drawer.settings.avatarColor.3': 'Mint green',
    'projectAgent.drawer.settings.avatarColor.4': 'Lavender',
    'projectAgent.drawer.settings.avatarColor.5': 'Cherry blossom pink',
    'projectAgent.drawer.settings.avatarColor.6': 'Turquoise',
    'projectAgent.drawer.settings.avatarColor.7': 'Warm charcoal',
    'projectAgent.drawer.settings.delete': 'Delete bot',
    'projectAgent.drawer.settings.deleteManaged': 'Delete the managed folder',
    'projectAgent.drawer.settings.deleteConfirm': 'Click again to confirm deletion',
    'projectAgent.drawer.settings.concurrency': 'Global concurrent turns',
    'projectAgent.drawer.settings.concurrencyHint': 'Shared by all bots, from 1 to 8. Each project admits one in-place writer and two readers.',
    'projectAgent.drawer.queuedBehind': 'Waiting for {tasks}',
    'projectAgent.drawer.dependencyFailed': 'Dependency needs attention: {tasks}',
    'projectAgent.drawer.dependencyMissing': 'Dependency is missing; please replan',
    'projectAgent.drawer.resourceReleaseAction': 'I checked; request release',
    'projectAgent.drawer.resourceReleaseRequested': 'An authorization card is ready. Confirm it to release.',
    'projectAgent.drawer.resourceReleaseFailed': 'Release cannot be requested yet:',
    'projectAgent.drawer.claimClosed': 'Write lock released',
    'projectAgent.drawer.claimClosedUnknown': 'Previous results remain unconfirmed: {calls}',
    'projectAgent.drawer.claimClosedHint': 'The unknown result is retained as a record; it is not replayed and never marked successful.',
    'projectAgent.drawer.resourceOutcomeUnknown': 'Write blocked: a previous operation has an unknown outcome',
    'projectAgent.drawer.resourceStopUnconfirmed': 'Queued: confirming the previous execution has stopped',
    'projectAgent.drawer.resourceRecovery': 'Queued: reconciling local execution resources',
    'projectAgent.drawer.resourceBusy': 'Queued: another task is using the required directory',
    'projectAgent.drawer.resourceScope': 'Affected directory',
    'projectAgent.drawer.resourceScopeFile': 'Affected file',
    'projectAgent.drawer.resourceSource': 'View previous task',
    'projectAgent.drawer.diskSpace': 'Queued: less than 2 GB of free disk space',
    'projectAgent.drawer.isolationFailed': 'Queued: isolated workspace is unavailable',
    'projectAgent.drawer.settings.autoHandoff': 'Merge automatically after policy acceptance',
    'projectAgent.drawer.settings.unknownOutcomePolicy': 'When to release resources after an unknown result',
    'projectAgent.drawer.settings.unknownOutcomePolicy.ask': 'Ask me every time',
    'projectAgent.drawer.settings.unknownOutcomePolicy.botVerified': 'Let the main bot release them after checking',
    'projectAgent.drawer.settings.unknownOutcomePolicyHint': 'The main bot can release resources without asking each time, but only after the local checks have all the evidence they need. The outcome stays unknown. Turn this off to be asked again. Previously released resources stay released.',
    'projectAgent.drawer.settings.autoHandoffHint': 'Off by default. Verified, accepted changes may merge into this project when enabled.',
    'projectAgent.drawer.settings.proactivity': 'How often to speak up',
    'projectAgent.drawer.settings.proactivity.inherit': 'Follow the global setting',
    'projectAgent.drawer.settings.proactivity.quiet': 'Quiet',
    'projectAgent.drawer.settings.proactivity.low': 'Low',
    'projectAgent.drawer.settings.proactivity.standard': 'Standard',
    'projectAgent.drawer.settings.proactivity.high': 'High',
    'projectAgent.drawer.settings.proactivity.muted': 'Muted',
    'projectAgent.drawer.settings.communicationStyle': 'Communication style',
    'projectAgent.drawer.settings.communicationStyle.inherit': 'Follow global default',
    'projectAgent.drawer.settings.communicationStyle.natural': 'Natural partner',
    'projectAgent.drawer.settings.communicationStyle.concise': 'Direct & concise',
    'projectAgent.drawer.settings.communicationStyle.detailed': 'Warm & thorough',
    'projectAgent.drawer.settings.communicationStyle.technical': 'Technical peer',
    'projectAgent.drawer.settings.communicationStyleHint': 'Overrides the global style for this bot. Choose "Follow global default" to inherit Settings → Personalization.',
    'header.subtitle': 'Peer desktop workspace',
    'status.connecting': 'connecting',
    'session.cloud_only': 'cloud only',
    'session.local_ready': 'local ready',
    'session.hybrid_ready': 'hybrid ready',
    'session.permission_required': 'permission required',
    'session.degraded': 'degraded',
    'session.offline': 'offline',
    'status.cloud.not_configured': 'Cloud Runtime not configured',
    'status.cloud.configured': 'Cloud Runtime configured',
    'status.cloud.connected': 'Model channel connected',
    'status.cloud.degraded': 'Cloud Runtime degraded',
    'status.localCapabilityRegistered': '{count} local capability registered',
    'status.accessMode': 'Access mode: {mode}',
    'status.git.clean': 'git clean',
    'status.git.dirty': '{count} local change(s)',
    'sidebar.noPinned': 'No pinned tasks',
    'composer.placeholder': 'Describe the task to hand off...',
    'composer.disabledPlaceholder': 'Configure a model before sending the first task...',
    'composer.model.ceoAgent': 'Peer Agent',
    'thread.empty.title': 'No task yet',
    'thread.empty.body':
      'Tell Peer what you want to get done. It will ask before local work that needs your permission and show what supports the result.',
    'thread.empty.authAction': 'Sign-in is required',
    'thread.empty.cloudAction': 'A model channel must be configured',
    'thread.loading.bootstrap': 'Preparing client session and local capability registry...',
    'thread.running.approvedCapability': 'Running the approved action on this device…',
    'chat.conversations.title': 'Tasks',
    'chat.conversations.refresh': 'Refresh',
    'chat.conversations.empty': 'No tasks yet.',
    'chat.conversations.new': 'New task',
    'chat.conversations.delete': 'Delete task',
    'chat.conversations.confirmDelete': 'Delete this task?',
    'chat.conversations.pin': 'Pin task',
    'chat.conversations.unpin': 'Unpin',
    'chat.conversations.untitled': 'Untitled task',
    'chat.conversations.messageCount': '{count} messages',
    'chat.sidebar.resize': 'Resize sidebar',
    'chat.channel.all': 'All',
    'chat.channel.web': 'Direct',
    'chat.channel.dingtalk': 'DingTalk',
    'chat.channel.dingtalk-direct': 'Direct',
    'chat.channel.dingtalk-group': 'Group',
    'chat.channel.roundtable': 'RoundTable',
    'chat.channel.automation': 'Automation',
    'chat.channel.share': 'Share',
    'chat.channelEvidence.title': 'Channel Evidence',
    'chat.channelEvidence.runtime': 'Runtime Resolution',
    'chat.channelEvidence.source': 'Source',
    'chat.channelEvidence.dingtalk': 'DingTalk Metadata',
    'chat.channelEvidence.roundtable': 'RoundTable Metadata',
    'chat.channelEvidence.callbacks': 'Callback Clues',
    'chat.channelEvidence.rawMetadata': 'Raw Metadata',
    'chat.channelEvidence.participant': 'Participant',
    'chat.channelEvidence.boundary': 'Read-only channel evidence; external callbacks and write actions stay behind existing governance APIs.',
    'chat.channelEvidence.empty': 'No channel evidence yet.',
    'chat.thread.newTitle': 'New task',
    'chat.thread.stop': 'Stop',
    'chat.thread.empty': 'Select a task, or send a message to create a new one.',
    'chat.thread.loading': 'Opening this thread',
    'chat.empty.title': 'What should Peer Agent handle first?',
    'chat.empty.placeholder': 'Hand work to Peer. Come back only when it needs you.',
    'chat.empty.suggestionsLabel': 'Common tasks',
    'chat.empty.suggestion.focus': 'Find the root cause of this error and propose a verifiable fix',
    'chat.empty.suggestion.todo': 'Plan a cross-file refactor and list regression risks',
    'chat.empty.suggestion.minutes': 'Turn this research into a cited document',
    'chat.message.streaming': 'Streaming...',
    'chat.message.timeline': 'Thinking',
    'chat.message.timelineThinking': 'Thinking',
    'chat.message.timelineDone': 'Thought complete',
    'chat.message.confirmRegenerate': 'Regenerate response? Current reply will be replaced.',
    'chat.message.confirmShare': 'Share the full conversation? The link will be accessible to others.',
    'share.title': 'Share Settings',
    'share.description': 'Choose a sharing mode. The share link will be copied to your clipboard.',
    'share.modeFull': 'Share full conversation',
    'share.modeFullDesc': 'Includes all messages in this conversation',
    'share.modeSelect': 'Select messages to share',
    'share.modeSelectDesc': 'Pick specific messages to include',
    'share.modeSelectDisabled': 'Message selection will be available in a future update',
    'share.sectionMode': 'Share scope',
    'share.sectionAccess': 'Access control',
    'share.accessPublic': 'Public',
    'share.accessPublicDesc': 'Anyone with the link can view',
    'share.accessAcl': 'Restricted',
    'share.accessAclDesc': 'Only whitelisted work IDs can access',
    'share.aclWhitelist': 'Allowed work IDs (comma-separated)',
    'share.aclPlaceholder': 'Enter work IDs, e.g. 246944,351282',
    'share.cancel': 'Cancel',
    'share.confirm': 'Share',
    'share.creating': 'Sharing...',
    'share.copied': 'Share link copied to clipboard',
    'share.aclPreparing': 'Generating permissions...',
    'share.selectionHint': 'Select messages to share ({count} selected)',
    'share.confirmSelection': 'Done selecting',
    'chat.message.confirmBranch': 'Create a new conversation branch from this point?',
    'chat.message.confirmationPending': 'Awaiting confirmation: {title}',
    'chat.message.images': 'Images',
    'chat.message.references': 'References',
    'chat.message.data': 'Structured data',
    'chat.message.action.copy': 'Copy',
    'chat.message.action.copied': 'Copied',
    'chat.message.action.regenerate': 'Regenerate',
    'chat.message.action.branch': 'Branch',
    'chat.message.action.share': 'Share',
    'chat.message.action.truncate': 'Truncate',
    'chat.message.action.delete': 'Delete',
    'chat.message.action.unsupported': 'This client only supports filling prompt actions into the composer.',
    'chat.message.confirmDelete': 'Delete this message?',
    'chat.message.confirmTruncate': 'Delete every message after this one?',
    'chat.message.shareCreated': 'Shared: {shareUuid}',
    'chat.message.inspector': 'Cloud Message Inspector',
    'chat.message.inspectorDetail': 'Message Detail',
    'chat.message.inspectorTrace': 'Trace',
    'chat.message.inspectorToolCalls': 'Tool Calls',
    'chat.message.inspectorThinking': 'Thinking',
    'chat.message.inspectorContext': 'Context',
    'chat.message.inspectorEmpty': 'No data yet.',
    'chat.timeline.iteration': 'Iteration {iteration}',
    'chat.timeline.toolCount': '{count} tool call(s)',
    'chat.timeline.noContent': 'No thinking or tool event is available yet.',
    'chat.timeline.toolStdout': 'stdout',
    'chat.timeline.toolStderr': 'stderr',
    'chat.timeline.toolInput': 'arguments',
    'chat.timeline.hydrating': 'Loading thinking process…',
    'chat.tool.localShellExec': 'Local Bash',
    'chat.tool.localShellStop': 'Stop Local Bash',
    'chat.skill.using': 'Using Skill',
    'chat.skill.used': 'Used Skill',
    'chat.context.title': 'Current Context',
    'chat.context.refresh': 'Refresh context',
    'chat.context.memory': 'Working Memory',
    'chat.context.memoryEmpty': 'No Working Memory yet.',
    'chat.context.wiki': 'Memory Wiki',
    'chat.context.wikiEmpty': 'No Memory Wiki status yet.',
    'chat.context.wikiPageCount': '{count} pages',
    'chat.context.wikiInitialize': 'Initialize',
    'chat.context.wikiPagesEmpty': 'No Wiki pages yet.',
    'chat.context.billing': 'Billing',
    'chat.context.billingEmpty': 'No Billing summary yet.',
    'chat.context.shareTitle': 'Share',
    'chat.context.share': 'Create share',
    'chat.context.shareCreated': 'Share created: {shareUuid}',
    'chat.context.shareCreateFailed': 'Share creation failed: {message}',
    'chat.context.shareEmpty': 'No shares yet.',
    'chat.context.shareContinue': 'Continue',
    'chat.context.shareRevoke': 'Revoke',
    'chat.localProxy.title': 'Local tool execution',
    'chat.localProxy.start': 'Start execution channel',
    'chat.localProxy.stop': 'Stop execution channel',
    'chat.localProxy.poll': 'Fetch pending work',
    'chat.localProxy.idle': 'not started',
    'chat.localProxy.projection': 'Local tool surface connected',
    'chat.localProxy.probeContracts': 'Probe cloud contracts',
    'chat.localProxy.contractsPassed': 'Cloud contracts available',
    'chat.localProxy.contractsBlocked': 'Cloud contracts blocked: {count}',
    'chat.localProxy.contractsUnavailable': 'Cloud contract probe failed',
    'chat.execution.title': 'Execution Inspector',
    'chat.execution.refresh': 'Refresh execution',
    'chat.execution.empty': 'No execution events yet.',
    'chat.execution.loadingEvidence': 'Loading execution evidence...',
    'chat.execution.detail': 'Execution Detail',
    'chat.execution.result': 'Final Result',
    'chat.execution.sourceTrace': 'Source Trace',
    'chat.execution.relatedShadow': 'Related Shadow',
    'chat.execution.recent': 'Recent Executions',
    'chat.execution.control': 'Execution Control',
    'chat.execution.cancel': 'Cancel execution',
    'chat.execution.confirmCancel': 'Cancel current cloud execution?',
    'chat.execution.cancelResult': 'Cancel requested, signalSent={signalSent}',
    'chat.governance.title': 'Cloud Governance',
    'chat.governance.refresh': 'Refresh governance',
    'chat.governance.access': 'Access',
    'chat.governance.spectatorEnable': 'Enable spectator',
    'chat.governance.spectatorDisable': 'Disable spectator',
    'chat.governance.createAuth': 'Create ACL',
    'chat.governance.authDetail': 'ACL detail',
    'chat.governance.automations': 'Automation',
    'chat.governance.automationEmpty': 'No Automation sessions yet.',
    'chat.governance.pause': 'Pause',
    'chat.governance.resume': 'Resume',
    'chat.governance.complete': 'Complete',
    'chat.governance.recover': 'Recover runs',
    'chat.governance.roundtable': 'RoundTable',
    'chat.governance.roundtablePlaceholder': 'Inject into current RoundTable...',
    'chat.governance.inject': 'Inject',
    'chat.governance.evolution': 'Evolution Patch',
    'chat.governance.evolutionEmpty': 'No Patch found in current messages.',
    'chat.governance.activatePatch': 'Activate',
    'chat.governance.rejectPatch': 'Reject',
    'chat.governance.reviewPatch': 'Review',
    'chat.dispatch.title': 'Dispatch Review',
    'chat.dispatch.refresh': 'Refresh dispatch',
    'chat.dispatch.pending': 'Pending',
    'chat.dispatch.subtasks': 'Subtasks',
    'chat.dispatch.decision': 'Decision',
    'chat.dispatch.empty': 'No pending dispatch.',
    'chat.dispatch.reason': 'Reason',
    'chat.dispatch.sender': 'Sender',
    'chat.dispatch.feedbackPlaceholder': 'Feedback for cloud dispatch...',
    'chat.dispatch.approve': 'Approve dispatch',
    'chat.dispatch.reject': 'Reject dispatch',
    'chat.dispatch.approved': 'Dispatch approved.',
    'chat.dispatch.rejected': 'Dispatch rejected.',
    'chat.statistics.title': 'Chat Statistics',
    'chat.statistics.refresh': 'Refresh statistics',
    'chat.statistics.startDate': 'Start',
    'chat.statistics.endDate': 'End',
    'chat.statistics.overview': 'Overview',
    'chat.statistics.trends': 'Trends',
    'chat.statistics.toolRanking': 'Tool Ranking',
    'chat.statistics.userRanking': 'User Ranking',
    'chat.statistics.realtime': 'Realtime',
    'chat.statistics.export': 'Export snapshot',
    'chat.statistics.exportFormat': 'Format',
    'chat.statistics.exportJson': 'JSON',
    'chat.statistics.exportCsv': 'CSV',
    'chat.statistics.exportSaved': 'Saved: {filePath}',
    'chat.statistics.exportCloudReady': 'Cloud export is ready: {artifact}',
    'chat.statistics.exportCloudFallback': 'Cloud export is unavailable; saved a local snapshot instead: {reason}',
    'chat.statistics.exportCloudEmpty': 'Cloud export returned an empty result.',
    'chat.statistics.exportCloudFailed': 'Cloud export failed.',
    'chat.statistics.exportCancelled': 'Export cancelled.',
    'chat.statistics.empty': 'No statistics yet.',
    'chat.studio.title': 'Agent Studio',
    'chat.studio.refresh': 'Refresh Studio',
    'chat.studio.enterChat': 'Enter Chat',
    'chat.studio.channelPlaceholder': 'Select Channel',
    'chat.studio.scene': 'Scene',
    'chat.studio.events': 'Events',
    'chat.studio.channels': 'Channels',
    'chat.studio.sessions': 'Sessions',
    'chat.studio.enterSession': 'Enter Session',
    'chat.studio.enterResult': 'Enter Result',
    'chat.studio.empty': 'No Studio data yet.',
    'chat.openclawGovernance.title': 'OpenClaw Governance Directory',
    'chat.openclawGovernance.refresh': 'Refresh directory',
    'chat.openclawGovernance.identityPlaceholder': 'Select Identity Profile',
    'chat.openclawGovernance.catalog': 'Catalog Summary',
    'chat.openclawGovernance.identityProfiles': 'Identity Profiles',
    'chat.openclawGovernance.rolePostures': 'Role Postures',
    'chat.openclawGovernance.unifiedServiceRefs': 'Unified Service Refs',
    'chat.openclawGovernance.capabilityProfiles': 'Capability Profiles',
    'chat.openclawGovernance.memoryPacks': 'Memory Packs',
    'chat.openclawGovernance.seedMemoryPacks': 'Seed Memory Packs',
    'chat.openclawGovernance.memoryBindingPolicies': 'Memory Binding Policies',
    'chat.openclawGovernance.memoryWorkspaces': 'Memory Workspaces',
    'chat.openclawGovernance.memorySnapshots': 'Memory Snapshots',
    'chat.openclawGovernance.memoryTrainingRuns': 'Training Runs',
    'chat.openclawGovernance.trainingScorecards': 'Training Scorecards',
    'chat.openclawGovernance.learningSamples': 'Learning Samples',
    'chat.openclawGovernance.memoryCandidates': 'Memory Candidates',
    'chat.openclawGovernance.peer-agentBackflowExports': 'Peer Agent Backflow',
    'chat.openclawGovernance.modelPolicies': 'Model Policies',
    'chat.openclawGovernance.credentialProfiles': 'Credential Profiles',
    'chat.openclawGovernance.evalSuites': 'Eval Suites',
    'chat.openclawGovernance.simulationEvals': 'Simulation Evals',
    'chat.openclawGovernance.certifications': 'Certifications',
    'chat.openclawGovernance.agentReleases': 'Agent Releases',
    'chat.openclawGovernance.releaseChannels': 'Release Channels',
    'chat.openclawGovernance.onDutyPolicies': 'On Duty Policies',
    'chat.openclawGovernance.schedulePolicies': 'Schedule Policies',
    'chat.openclawGovernance.alertPolicies': 'Alert Policies',
    'chat.openclawGovernance.alertIncidents': 'Alert Incidents',
    'chat.openclawGovernance.remediationPolicies': 'Remediation Policies',
    'chat.openclawGovernance.remediationActions': 'Remediation Actions',
    'chat.openclawGovernance.humanTakeovers': 'Human Takeovers',
    'chat.openclawGovernance.upgradeJobs': 'Upgrade Jobs',
    'chat.openclawGovernance.effectiveConfig': 'Effective Config',
    'chat.openclawGovernance.conversationConfig': 'Conversation Config',
    'chat.openclawGovernance.empty': 'No governance data yet.',
    'chat.openclawWriteGate.title': 'OpenClaw Write Gates',
    'chat.openclawWriteGate.boundary': 'These are real cloud POST capabilities, but the client only shows the permission matrix for now; execution stays blocked until cloud policy, Effective Config, operator confirmation, audit reason, and Evidence return are all wired.',
    'chat.openclawWriteGate.governance': 'Governance Writes',
    'chat.openclawWriteGate.studio': 'Studio Writes',
    'chat.openclawWriteGate.risk': 'Risk',
    'chat.openclawWriteGate.gates': 'Gates',
    'chat.openclawWriteGate.evidence': 'Evidence',
    'chat.openclawWriteGate.blocked': 'blocked',
    'chat.memoryReview.title': 'Agent Memory Review',
    'chat.memoryReview.refresh': 'Refresh review',
    'chat.memoryReview.boundaryTitle': 'Cognition Boundary',
    'chat.memoryReview.boundary': 'Personal experience stays on this machine by default; it is not automatically promoted into system instructions or shared cognition.',
    'chat.memoryReview.patches': 'Current Patches',
    'chat.memoryReview.patchReviewOnly': 'Review signal only; cloud evolution writes need a separate permission gate.',
    'chat.memoryReview.candidates': 'Memory Candidates',
    'chat.memoryReview.simulationEvals': 'Simulation Evals',
    'chat.memoryReview.trainingRuns': 'Training Runs',
    'chat.memoryReview.peer-agentBackflow': 'Peer Agent Backflow',
    'chat.memoryReview.relatedShadow': 'Related Shadow',
    'chat.memoryReview.empty': 'No review data yet.',
    'chat.memoryWriteGate.title': 'Agent Memory Write Gates',
    'chat.memoryWriteGate.boundary': 'These migration / simulation endpoints are real, but they are pre/local only; the client only shows the permission matrix and does not execute them or automatically promote personal experience into cloud Patch.',
    'chat.memoryWriteGate.risk': 'Risk',
    'chat.memoryWriteGate.gates': 'Gates',
    'chat.memoryWriteGate.evidence': 'Evidence',
    'chat.memoryWriteGate.blocked': 'blocked',
    'chat.observability.title': 'Cloud Observability',
    'chat.observability.refresh': 'Refresh observability',
    'chat.observability.trace': 'Conversation Trace',
    'chat.observability.latestMessageTrace': 'Latest Message Trace',
    'chat.observability.toolCalls': 'Tool Calls',
    'chat.observability.memoryCompile': 'Memory Compile',
    'chat.observability.retryCompile': 'Retry compile',
    'chat.observability.billingTrend': 'Agent Billing',
    'chat.observability.thinking': 'Thinking',
    'chat.observability.empty': 'No data yet.',
    'chat.confirm.approve': 'Approve',
    'chat.confirm.reject': 'Reject',
    'chat.agent.default': 'Default model',
    'chat.agent.refresh': 'Refresh agents',
    'chat.composer.placeholder': 'Continue with a task or extra context...',
    'chat.composer.suggest': 'Suggest',
    'chat.composer.complete': 'Complete',
    'chat.composer.applyCompletion': 'Apply completion: {text}',
    'chat.composer.send': 'Send',
    'chat.role.user': 'User',
    'chat.role.assistant': 'Agent',
    'chat.role.system': 'System',
    'chat.role.tool': 'Tool',
    'runtime.auth': 'Auth',
    'runtime.cloud': 'Cloud Runtime',
    'runtime.session': 'Local session',
    'runtime.workspace': 'Workspace',
    'runtime.capabilities': 'Local capability Manifests',
    'runtime.projects': 'Project index',
    'runtime.clientId': 'client_id',
    'runtime.endpoint': 'endpoint',
    'runtime.mode': 'mode',
    'runtime.mode.prod': 'production',
    'runtime.mode.pre': 'pre',
    'runtime.mode.custom': 'custom',
    'runtime.noEndpoint': 'No endpoint configured',
    'runtime.noRuntimeGateway': 'Runtime Gateway not configured',
    'runtime.sessionId': 'session_id',
    'runtime.gitBranch': 'branch {branch}',
    'runtime.gitChanges': '{count} change(s)',
    'runtime.noCapabilities': 'No local capability Manifest was found.',
    'runtime.noProjects': 'No local project was found.',
    'runtime.projection.publish': 'Connect local tools',
    'runtime.projection.publishing': 'Connecting',
    'runtime.projection.published': 'Local tools connected',
    'runtime.projection.failed': 'Local tools failed to connect: {message}',
    'message.assistantWorkSummary': 'Assistant work summary',
    'message.evidenceSummary': 'Evidence summary',
    'message.returnedToCloud': 'Returned to cloud',
    'message.localOnly': 'Local only',
    'review.single': '1 local action needs review',
    'review.multiple': '{count} local actions need review',
    'review.badge': 'review',
    'review.allow': 'Review and allow',
    'review.allowAlways': 'Always allow',
    'review.deny': 'Deny',
    'review.morePending': '+{count} more',
    'review.returnEvidence': 'Return Evidence',
    'tool.waitingReview': 'waiting review',
    'access.cloud_only': 'Cloud only',
    'access.ask_before_local': 'Ask before local',
    'access.session_local': 'Session local',
    'access.restricted_local': 'Restricted local',
    'access.full_local': 'Full local',
    'artifact.evidence.local': 'Evidence summary remains local and available for explicit return.',
    'artifact.evidence.returned': 'Evidence summary has been returned to the cloud runtime.',
    'task.pinned.minimalLoop': 'Cloud-client minimal loop',
    'task.pinned.reviewDesign': 'Review card design',
    'updater.badge.upToDate': 'Up to date',
    'updater.badge.checking': 'Checking…',
    'updater.badge.updateAvailable': 'Update available',
    'updater.badge.ariaHasUpdate': 'An update is available, click to view',
    'updater.badge.downloading': 'Downloading update… {percent}%',
    'updater.badge.newVersion': 'New',
    'updater.badge.install': 'Install',
    'updater.badge.ready': 'Version v{version} is ready',
    'updater.modal.title': 'Update available',
    'updater.modal.checking': 'Checking for updates…',
    'updater.modal.newUpdatePill': 'New update',
    'updater.modal.fromVersion': 'from v{version}',
    'updater.modal.backgroundDownloadHint': 'Download runs in the background. Install from the sidebar when ready.',
    'updater.modal.currentVersion': 'Current version',
    'updater.modal.newVersion': 'New version',
    'updater.modal.releaseNotes': "What's new",
    'updater.modal.noReleaseNotes': 'No release notes for this update.',
    'updater.modal.update': 'Update',
    'updater.modal.later': 'Later',
    'updater.modal.close': 'Close',
    'updater.modal.installing': 'Installing {version}',
    'updater.modal.installHint':
      'Your work is saved. The app will restart automatically after install, usually 10–30 seconds.',
    'updater.modal.downloading': 'Downloading update…',
    'updater.transfer.connecting': 'Connecting…',
    'updater.transfer.preparing': 'Preparing · {size}',
    'updater.transfer.verifying': 'Verifying update…',
    'updater.transfer.verifyingDetail': 'Checking integrity and preparing to install…',
    'updater.transfer.verifyingHint': 'Almost ready. Click Install when complete.',
    'updater.transfer.downloadingVersion': 'Downloading v{version}',
    'updater.transfer.transferred': '{size} downloaded',
    'updater.transfer.subtitleTransferred': '{size}',
    'updater.transfer.packageSize': '~{size}',
    'updater.transfer.hoverHint': 'Click for details',
    'updater.transfer.hoverHintOnly': 'Click for download details',
    'updater.transfer.etaSeconds': '~{seconds}s left',
    'updater.transfer.etaMinutes': '~{minutes}m left',
    'updater.transfer.etaMinutesSeconds': '~{minutes}m {seconds}s left',
    'updater.transfer.backgroundHint': 'The download continues in the background after you close this window.',
    'updater.transfer.fallbackFull': 'The differential update couldn’t be used. Downloading the full installer.',
    'updater.modal.restartNow': 'Restart & install',
    'updater.modal.openReleasePage': 'Open download page',
    'updater.modal.upToDate': 'You are on the latest version.',
    'updater.modal.checkAgain': 'Check again',
    'updater.modal.error': 'Update error: {message}',
    'updater.settings.title': 'Updates',
    'updater.settings.description': 'Manage the update channel and version checks for Peer Agent.',
    'updater.settings.channel': 'Update channel',
    'updater.settings.channel.description':
      'Choose Beta for early features, or Stable for production builds. A manual choice overrides version-based detection.',
    'updater.settings.channel.auto': 'Auto (follow current version)',
    'updater.settings.channel.beta': 'Beta (early access)',
    'updater.settings.channel.stable': 'Stable (production)',
    'updater.badge.channel.auto': 'Auto',
    'updater.badge.channel.beta': 'Beta',
    'updater.badge.channel.stable': 'Stable',
    'updater.settings.currentVersion': 'Current version',
    'updater.settings.checkNow': 'Check for updates',
    'updater.settings.checking': 'Checking…',
    'updater.settings.disabledHint': 'Auto-update is disabled in development.',
    'updater.settings.help.title': 'Help and links',
    'updater.settings.help.description': 'GitHub repository, feedback, and release notes',
    'updater.settings.help.github': 'GitHub',
    'updater.settings.help.feedback': 'Submit feedback',
    'updater.settings.help.releaseNotes': 'Release notes',
    'header.capabilities.label': 'Capabilities',
    'header.capabilities.title': 'Configured capabilities',
    'header.capabilities.group.skill': 'Skills',
    'header.capabilities.group.mcp': 'MCP',
    'header.capabilities.group.plugin': 'Plugins',
    'header.capabilities.group.builtin': 'Built-in',
    'header.capabilities.builtin.localExecution': 'Local execution',
    'header.capabilities.builtin.browserControl': 'Browser control',
    'header.capabilities.builtin.webAccess': 'Web access',
    'header.capabilities.empty': 'No capabilities mounted',
    'header.capabilities.manage': 'Manage',
    'header.capabilities.toolCount': '{count} tools',
    'header.capabilities.aria': '{count} capabilities mounted',
    'header.capabilities.status.available': 'Available',
    'header.capabilities.status.needsAuth': 'Asks first',
    'header.capabilities.status.disabled': 'Disabled',
    'header.capabilities.status.unavailable': 'Unavailable',
  },
};

export interface I18nRuntime {
  readonly locale: LocaleCode;
  readonly t: (key: TranslationKey, values?: TranslationValues) => string;
  readonly localize: (fallback: string, localized?: LocalizedText) => string;
  readonly capabilityName: (capability: CapabilityManifest) => string;
  readonly capabilityDescription: (capability: CapabilityManifest) => string;
}

export function resolveLocale(input?: string | null): LocaleCode {
  if (!input) {
    return DEFAULT_LOCALE;
  }

  const normalized = input.replace('_', '-').toLowerCase();
  if (normalized.startsWith('zh')) {
    return 'zh-CN';
  }

  if (normalized.startsWith('en')) {
    return 'en-US';
  }

  return DEFAULT_LOCALE;
}

export function createI18n(inputLocale?: string | null): I18nRuntime {
  const locale = resolveLocale(inputLocale);

  function t(key: TranslationKey, values: TranslationValues = {}) {
    const template = resources[locale][key] ?? resources[DEFAULT_LOCALE][key] ?? key;
    return template.replace(/\{(\w+)\}/g, (_match, name: string) => String(values[name] ?? `{${name}}`));
  }

  function localize(fallback: string, localized?: LocalizedText) {
    return localized?.[locale] ?? localized?.[DEFAULT_LOCALE] ?? fallback;
  }

  return {
    locale,
    t,
    localize,
    capabilityName: (capability) => localize(capability.name, capability.localizedName),
    capabilityDescription: (capability) => localize(capability.description, capability.localizedDescription),
  };
}

export const extendedEffortLabels = {
  max: ['最大', 'Max'],
  ultra: ['极高', 'Ultra'],
  persistent: ['持续', 'Persistent'],
} as const;
