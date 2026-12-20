import { handoffReason } from './handoff-card.ts';
import type { WorkSessionStatus } from './delegation.ts';

/**
 * TaskOverview 行动权投影契约 —— Peer 2.0 阶段 0 协议层。
 *
 * 设计依据：peer-knowledge design/product/peer-2-0-gap-analysis.md §11。
 *
 * 核心命题：首页/任务/历史三页面不是第二份任务数据库，而是
 * GoalPlan / GoalRunner / Automation 三套状态机按「下一步行动权」
 * 形成的动态投影。本文件是该投影的唯一事实来源（single source of truth）。
 *
 * 治理红线（AGENTS.md）：
 * - renderer 只消费本模块输出的投影结果，不自行解析 GoalPlanStatus/
 *   AutomationRunStatus 推断行动权，不在前端维护任务状态副本。
 * - 映射规则见 §11.3：判定顺序从上到下、首个命中生效；本模块用
 *   projectGoalPlan / projectAutomationRun 两个纯函数实现该顺序。
 *
 * 输入设计：投影函数接收最小输入快照（ProjectionSnapshot），而非完整
 * GoalPlan / AutomationRun 对象——调用方（main 进程聚合层）负责从
 * 存储读出字段后组装快照，renderer 只拿到投影产物。这样契约边界清晰，
 * 且测试无需构造巨型 fixture。
 */

import type { GoalDeliveryHandoffStatus, GoalPlanStatus, GoalRunnerStatus, GoalTiming } from './goal.ts';
import { projectGoalTiming } from './goal.ts';
import type {
  AutomationLifecycleStatus,
  AutomationRunStatus,
} from './automation.ts';

// ---------------------------------------------------------------------------
// 投影目标：行动权
// ---------------------------------------------------------------------------

/**
 * 任务的下一步行动权归属（§11.2）。
 *
 * - needs_you：阻塞点在用户（待批准 / 待授权 / 待回答 / 待决策）。
 * - peer_advancing：Peer 正在推进，用户无需介入。
 * - result_ready：遗留行动权（Goal 完成不再进入；合回中改挂 peer_advancing / needs_you）。
 * - paused：用户或系统主动暂停，等待恢复。
 * - terminal：终态，进历史页。
 */
export type TaskActionRight =
  | 'needs_you'
  | 'peer_advancing'
  | 'result_ready'
  | 'paused'
  | 'terminal';

/**
 * 「需要你处理」内的细分桶（§11.4 决策 2），对应原型首页
 * 「需要你 · 待确认 · 等待权限」三类卡片。
 *
 * - plan_approval：待批准/确认计划（§11.3 rule 1-2）。
 * - user_input：待授权权限 / 待回答问题（rule 3-4）。
 * - decision：待决策（rule 5，Runner blocked / 预算耗尽）。
 */
export type TaskNeedsYouReason =
  | 'plan_approval'
  | 'user_input'
  | 'decision';

/** 投影来源类别：标记该任务投影来自哪套事实来源。 */
export type TaskOverviewSourceKind =
  | 'conversation'
  | 'goal_plan'
  | 'automation'
  /** Peer 开启并仍可观察的后台 shell 线程。 */
  | 'shell_background';

/**
 * 用户在任务上可执行的下一步动作（§11.3「下一步行动」列）。
 * 协议层只给出动作标识，具体 IPC 由 main 进程实现。
 */
export type TaskNextAction =
  | 'approve_plan' // 批准或驳回计划
  | 'confirm_scope' // 确认目标范围（intake 未决）
  | 'grant_permission' // 授权权限
  | 'answer_question' // 回答问题
  | 'decide_blocked' // 决策：调整范围或追加预算
  | 'review_result' // 遗留：查看结果（Goal 完成不再进入验收卡点）
  | 'resume' // 继续（paused → 恢复）
  | 'enable' // 启用（Automation definition paused/disabled）
  | 'inspect' // 查看（异常态诊断）
  | 'continue_task' // 回到原 Conversation 继续讨论
  | 'open_background_thread' // 打开右侧后台线程面板
  | 'none'; // 无需动作

// ---------------------------------------------------------------------------
// 投影产物
// ---------------------------------------------------------------------------

/**
 * 单个任务的行动权投影（首页卡片 / 任务行 / 历史行的数据契约）。
 *
 * 字段命名对齐原型：title / workspaceLabel / statusLabel / planProgress /
 * planSteps / lastActiveAt / actionLabel 直接对应 UI 元素，renderer 不再二次推导。
 */

/**
 * GoalPlan 投影步骤（叶子任务）。
 * status 与 GoalTask.status / ExecutionStatus 字面量对齐。
 */
export type TaskOverviewPlanStepStatus =
  | 'pending'
  | 'running'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'waiting_user';

export type TaskOverviewArtifactKind = 'code' | 'file' | 'image';

export interface TaskOverviewCodePreview {
  readonly kind: 'code';
  readonly additions: number;
  readonly deletions: number;
  readonly diffLines: readonly string[];
}

export interface TaskOverviewImagePreview {
  readonly kind: 'image';
  readonly dataUrl: string;
  readonly width: number;
  readonly height: number;
}

export type TaskOverviewArtifactPreview = TaskOverviewCodePreview | TaskOverviewImagePreview;

/** 由 GoalTask.evidenceRefs / EvidenceIndex 派生的用户可浏览产物。 */
export interface TaskOverviewArtifact {
  /** 原始 Artifact 引用；仅用于追溯与列表 key，不直接展示给用户。 */
  readonly ref: string;
  readonly kind: TaskOverviewArtifactKind;
  /** 用户可理解的产物名称，不得包含内部 UUID 或协议引用。 */
  readonly label: string;
  /** 与产物类型匹配的动作文案，例如“预览截图”“查看结果”。 */
  readonly actionLabel: string;
  /** Provider 产生、main 规范化后的有界 hover 内容。 */
  readonly preview?: TaskOverviewArtifactPreview;
  /** main 进程确认可安全打开后才提供。 */
  readonly openPath?: string;
}

export interface TaskOverviewPlanStep {
  readonly taskId: string;
  readonly title: string;
  readonly status: TaskOverviewPlanStepStatus;
  /** 当前 Runner 正在推进的步骤。 */
  readonly current?: boolean;
  /** 仅属于该叶子任务的 Evidence 派生产物。 */
  readonly artifacts?: readonly TaskOverviewArtifact[];
}

export interface TaskOverviewItem {
  /** 稳定投影身份（conversationId、planId 或 automationId+runId）。 */
  readonly taskId: string;
  /** 投影来源。 */
  readonly source: TaskOverviewSourceKind;
  /** 行动权归属。 */
  readonly actionRight: TaskActionRight;
  /**
   * 本投影是否真的可取消（生命周期决策给出）。
   * 缺省表示来自尚未接入决策的旧入口；renderer 不得自行再写一套生命周期规则。
   */
  readonly cancelable?: boolean;
  /** needs_you 细分桶；仅 actionRight === 'needs_you' 时有值。 */
  readonly needsYouReason?: TaskNeedsYouReason;
  /** 下一步动作标识。 */
  readonly nextAction: TaskNextAction;
  /** 用户可见任务名。有活跃 GoalPlan 时必须是 plan.title，不得用用户原话。 */
  readonly title: string;
  /** 当前步骤标题（非 plan 名）；无步骤时省略。UI 渲染为「当前：…」，禁止「当前目标 · 确认语」。 */
  readonly currentGoalTitle?: string;
  /** Workspace 标签（原型卡片右上角）。 */
  readonly workspaceLabel?: string;
  /**
   * 用户可见的交付路由：来源工作区 · 目标仓库 · 目标分支。
   * 缺目标分支时写「未确认」，不得补 main。
   */
  readonly deliveryRoute?: string;
  /**
   * 用户可见的合回状态：已合进 / 正在合进 / 停止原因。
   * 没交付线时不出现；停住/进行中不必先验收。
   */
  readonly deliveryHandoffLabel?: string;
  readonly deliveryHandoffStatus?: GoalDeliveryHandoffStatus;
  /** 合回目标分支；聚合层用它把同一源头的环境挡收成一张卡。 */
  readonly deliveryTargetBranch?: string;
  /** 合回停住原因；与目标分支一起作为环境挡去重键。 */
  readonly deliveryHandoffStoppedReason?: string;
  /**
   * 源头环境挡卡：被同一源头挡住的任务线。有值时这张卡代表源头，不是某条 Goal 会话。
   * 主按钮应打开被挡任务对应的对话，而不是原地结束。
   */
  readonly blockedPlanIds?: readonly string[];
  /** 被挡任务线标题，供源头卡展开「都有哪些」。 */
  readonly blockedPlanTitles?: readonly string[];
  /** 源头工作区绝对路径；源头动作（列脏文件 / 提交 / stash / 批量再合）用它，不跟会话走。 */
  readonly deliveryWorkspacePath?: string;
  /** ADR 69：分流 verdict；CONFLICT 时配合 deliveryHandoffConflicts 渲染收口面板。 */
  readonly deliveryHandoffVerdict?: string;
  /** ADR 69：CONFLICT 时的真冲突文件清单（同名文件内容不同）。 */
  readonly deliveryHandoffConflicts?: readonly { readonly path: string }[];
  /** 状态描述（原型卡片中部，如「Peer 正在验证」「等待权限」）。 */
  readonly statusLabel: string;
  /** 执行异常的可展示原因；仅异常/暂停投影存在，不承载控制状态。 */
  readonly issueDetail?: string;
  /** Plan 进度「x / y」；无 Plan 概念的任务为 undefined。 */
  readonly planProgress?: { readonly completed: number; readonly total: number };
  /**
   * GoalPlan 叶子步骤列表（标题 + 状态 + 当前标记）。
   * 供「Peer 正在推进」等卡片展示具体步骤，而不仅是 x/y 计数。
   */
  readonly planSteps?: readonly TaskOverviewPlanStep[];
  /** 最近活跃时间（ISO 字符串）。 */
  readonly lastActiveAt?: string;
  /**
   * 任务完成时间（ISO 字符串）。
   * GoalPlan：优先 GoalTiming.completedAt；终态缺省时回落 updatedAt。
   * 历史完成卡片用它展示「何时完成」，与 lastActiveAt（最近活跃）语义分离。
   */
  readonly completedAt?: string;
  /**
   * 有效运行时长（毫秒）。
   * GoalPlan 来自 timing 投影（activeMs）；缺 timing 时省略。
   * UI 负责格式化为「3m12s」等，不在协议层落展示字符串。
   *
   * live 任务每次 list 都会重算该字段；身份比较 / 卡片复用必须忽略它，
   * 否则一路流式更新会把其余推进卡一起打成新对象。
   */
  readonly durationMs?: number;
  /** 任务整体计时起点（ISO）。 */
  readonly startedAt?: string;
  /**
   * 当前有效运行片段的起点（ISO）。仅存在时 live 卡片才在本地继续走表；
   * 暂停中的任务保留 durationMs，不随墙钟继续增长。
   */
  readonly activeSegmentStartedAt?: string;
  /**
   * 任务所用模型的用户可见标签（如 grok-4.5）。
   * 来源：会话级 model / modelProviderId 绑定；无绑定时省略。
   */
  readonly modelLabel?: string;
  /**
   * 提供商展示标签（如 xai / openai）。
   * 来源：modelProviderId 的 group 段；无绑定时省略。
   */
  readonly providerLabel?: string;
  /** 动作按钮标签（原型「处理 →」「查看结果」「继续 →」）。 */
  readonly actionLabel: string;
  /**
   * 目标线（Goal Thread）关系 —— 仅 source === 'goal_plan' 且计划携带
   * 关系字段时出现。UI 依据 rootPlanId 把同线 Goal 归组；
   * 缺字段的历史计划无这些键，仍按单卡平铺（向后兼容）。
   */
  readonly rootPlanId?: string;
  readonly parentPlanId?: string;
  readonly relationType?: 'derived';
  /** 目标线内派生深度；顶层计划为 0。 */
  readonly depth?: number;
  /** 目标线内轮次序号，从 1 开始。 */
  readonly round?: number;
  /** 根目标标题；根卡片已移出列表时分组头仍可显示。 */
  readonly rootPlanTitle?: string;
  /** 质量自检状态；接口此前漏声明（实现与测试已在用），随目标线一并补齐。 */
  readonly qualityReviewStatus?: 'reviewing' | 'passed' | 'failed';
  readonly qualityChecks?: readonly {
    readonly id: string;
    readonly label: string;
    readonly status: 'passed' | 'failed' | 'skipped';
    readonly note?: string;
  }[];
  /**
   * 是否存在用户尚未查看的新动态。
   * 该值由主进程依据任务最近活跃时间与持久化阅读水位投影，renderer 不自行推断。
   */
  readonly isUnread?: boolean;
  /** 关联的 conversationId，用于深链跳转和推进阅读水位。 */
  readonly conversationId?: string;
}

// ---------------------------------------------------------------------------
// 投影输入：最小快照
// ---------------------------------------------------------------------------

/** GoalPlan 投影所需的最小字段快照。 */
export interface ConversationProjectionSnapshot {
  readonly conversationId: string;
  readonly title: string;
  readonly workspaceLabel?: string;
  readonly updatedAt?: string;
  /**
   * 用户已读水位（ISO）。首页「正在讨论」只投影未读沟通：
   * 无 lastReadAt，或 updatedAt > lastReadAt。
   */
  readonly lastReadAt?: string | null;
  /** 会话绑定模型标签；无绑定时省略。 */
  readonly modelLabel?: string;
  /** 提供商标签；无绑定时省略。 */
  readonly providerLabel?: string;
}

export interface GoalPlanProjectionSnapshot {
  readonly needsUser?: boolean;
  readonly blockedReason?: string;
  readonly planId: string;
  readonly status: GoalPlanStatus;
  /** Runner 实时态；Plan 未进入自驱时为 undefined。 */
  readonly runnerStatus?: GoalRunnerStatus;
  /** Runner 阻塞是否由系统基础设施持有，而不是用户行动权。 */
  readonly systemBlocked?: boolean;
  /** A delegated worker is coordinating with its parent, not asking the human. */
  readonly agentWaiting?: boolean;
  /**
   * 同一会话此刻是否有前台活流（正在输出 / 调工具 / compact）。
   * 由聚合层从 listActiveStreams 写入；协议层只认这个布尔事实。
   */
  readonly conversationLive?: boolean;
  /** Runner 上存在尚未被 resume 消费的网络/流式中断事实。 */
  readonly interrupted?: boolean;
  /** 持久化中断事实中的用户可展示原因。 */
  readonly interruptionReason?: string;
  readonly interruptionOrigin?: import('./agent-supervision.ts').InterruptionOrigin;
  readonly title: string;
  readonly workspaceLabel?: string;
  /** 用户可见的交付路由；缺目标分支时写「未确认」。 */
  readonly deliveryRoute?: string;
  /** 用户可见的合回状态；没交付线时省略。 */
  readonly deliveryHandoffLabel?: string;
  readonly deliveryHandoffStatus?: GoalDeliveryHandoffStatus;
  readonly deliveryTargetBranch?: string;
  readonly deliveryHandoffStoppedReason?: string;
  readonly blockedPlanIds?: readonly string[];
  readonly blockedPlanTitles?: readonly string[];
  readonly deliveryWorkspacePath?: string;
  /** ADR 69：分流 verdict / CONFLICT 冲突清单（快照透传，供 projectGoalPlan 组装）。 */
  readonly deliveryHandoffVerdict?: string;
  readonly deliveryHandoffConflicts?: readonly { readonly path: string }[];
  readonly progress?: { readonly completed: number; readonly total: number };
  /** 叶子步骤投影；无任务树时省略。 */
  readonly planSteps?: readonly TaskOverviewPlanStep[];
  readonly updatedAt?: string;
  readonly conversationId?: string;
  /**
   * GoalPlan.timing 原样透传；投影层用 projectGoalTiming 计算 durationMs。
   * 调用方不预计算，避免 main 与 protocol 各算一遍。
   */
  readonly timing?: GoalTiming;
  /**
   * 会话模型绑定投影出的展示标签（如 grok-4.5）。
   * 由聚合层从 conversation.model / modelProviderId 解析后写入。
   */
  readonly modelLabel?: string;
  /**
   * 提供商展示标签（如 xai）。
   * 由聚合层从 modelProviderId 的 group 段解析后写入。
   */
  readonly providerLabel?: string;
  /**
   * 遗留字段：用户验收戳。Goal 完成不再据此进入 result_ready；
   * 完成即终态，合回/自检未结束仍走 peer_advancing 或 needs_you。
   */
  readonly accepted?: boolean;
  /**
   * 进程内执行所有权（runtime → protocol 事实）。
   * 只有 `live` 能证明"还在跑"；重启后缺 token 只能 `unknown`，既不是活体也不是已结束。
   */
  readonly executionOwnership?: ExecutionOwnership;
  /** 是否委派会话；委派任务的 accepted 只能来自真实落盘的验收结论。 */
  readonly delegated?: boolean;
  /** 归一化后的活体执行事实，仅由 decideLifecycle 计算，调用方不得直接写。 */
  readonly liveExecution?: boolean;
  /** 有代码副作用时，完成门之后还要质量自检过线才能进终态。 */
  readonly requiresQualityReview?: boolean;
  readonly qualityReviewStatus?: 'reviewing' | 'passed' | 'failed';
  /**
   * 目标线（Goal Thread）关系字段 —— 追问派生出的新 plan 不再平铺，
   * 而是挂进同一 rootPlanId 的目标线成为新一轮（demo：
   * design/product/goal-thread-acceptance-demo.html）。
   * 全部可选：历史数据缺字段时 UI 自然降级为单卡平铺。
   */
  /** 所在目标线的根 planId；顶层计划等于自身 planId。 */
  readonly rootPlanId?: string;
  /** 根目标标题；根卡片已被验收移出列表时，分组头仍可显示。 */
  readonly rootPlanTitle?: string;
  /** 直接父计划；顶层计划省略。 */
  readonly parentPlanId?: string;
  /** 关系类型；当前仅有 derived（追问派生）。 */
  readonly relationType?: 'derived';
  /** 在目标线内的派生深度；顶层计划为 0。 */
  readonly depth?: number;
  /** 在目标线内的轮次序号，从 1 开始；顶层计划为 1。 */
  readonly round?: number;
  readonly qualityChecks?: readonly {
    readonly id: string;
    readonly label: string;
    readonly status: 'passed' | 'failed' | 'skipped';
    readonly note?: string;
  }[];
}

/** Automation 投影所需的最小字段快照（Definition 与 Run 联合判断）。 */
export interface AutomationProjectionSnapshot {
  readonly automationId: string;
  readonly runId?: string;
  readonly definitionStatus: AutomationLifecycleStatus;
  /** 最新一次 Run 的状态；definition 从未运行为 undefined。 */
  readonly runStatus?: AutomationRunStatus;
  readonly title: string;
  readonly workspaceLabel?: string;
  readonly updatedAt?: string;
  readonly conversationId?: string;
  /** 同 GoalPlanProjectionSnapshot.accepted。 */
  readonly accepted?: boolean;
}

/**
 * 后台 shell 线程投影所需的最小字段快照。
 * 来源：runtime shell task manager（listShellTasks）。
 */
export interface ShellBackgroundProjectionSnapshot {
  readonly taskId: string;
  readonly command: string;
  readonly status: 'running' | 'completed' | 'failed' | 'cancelled' | 'timed_out' | string;
  readonly workspaceLabel?: string;
  readonly cwd?: string;
  readonly startedAt?: string;
  readonly completedAt?: string | null;
  readonly toolCallId?: string;
  readonly conversationId?: string;
}

// ---------------------------------------------------------------------------
// 映射规则实现（§11.3，判定顺序从上到下、首个命中生效）
// ---------------------------------------------------------------------------

interface ProjectionDecision {
  readonly actionRight: TaskActionRight;
  readonly needsYouReason?: TaskNeedsYouReason;
  readonly nextAction: TaskNextAction;
  readonly statusLabel: string;
  readonly actionLabel: string;
}

/**
 * 进程内执行所有权。`live` 只能由本进程持有的执行/核验 token 产生；
 * 重启后持久化标记只能算 `unknown`（不许当活体，也不许当已结束）。
 */
export type ExecutionOwnership = 'live' | 'ended' | 'unknown';

/**
 * 生命周期事实：runtime 只提供事实，不提供结论。
 * `decideLifecycle` 是 `status / statusLabel / actionRight / nextAction / cancelable`
 * 的唯一出口；任何适配器都不得自行改写生命周期结论。
 */
export interface LifecycleFacts {
  readonly humanGate?: boolean;
  readonly executionOwnership?: ExecutionOwnership;
  readonly phase?: string;
  readonly delegated?: boolean;
  readonly acceptance?: string;
  readonly accepted?: boolean;
  readonly superseded?: boolean;
  readonly needsUser?: boolean;
  /** 未消费的执行中断是当前行动权事实，优先于 completed/结果就绪。 */
  readonly interrupted?: boolean;
  readonly interruptionOrigin?: import('./agent-supervision.ts').InterruptionOrigin;
  readonly verificationActive?: boolean;
  readonly verificationFailed?: boolean;
  readonly blockedReason?: string;
  readonly cancellationPhase?: string;
  readonly cancellationDisposition?: 'user_withdrawn';
  readonly obligationDisposition?: 'indexed' | 'suspended' | 'current';
  readonly takeoverPhase?: string;
  readonly coordinationPhase?: string;
}

export interface LifecycleCoreDecision extends ProjectionDecision {
  readonly status: WorkSessionStatus;
  readonly cancelable: boolean;
  readonly needsUser: boolean;
  readonly verificationActive: boolean;
  readonly blockedReason?: string;
}

/**
 * 当前跟进责任（ADR 110）。`bot` = 主 Bot 自己收口的技术跟进；`user` = 真实人工/策略门槛；
 * `none` = 退出当前待办（已签收、已被完成替换承接、用户停止已确认）。
 * `inCurrentList` 是派生事实，不允许消费端各自按 status 再判一次。
 */
export type FollowUpOwner = 'bot' | 'user' | 'none';

export type FollowUpReason =
  | 'settled'
  | 'superseded'
  | 'stop_confirmed'
  | 'user_withdrawn'
  | 'stop_unconfirmed'
  | 'human_request'
  | 'awaiting_human_gate'
  | 'technical_block'
  | 'local_persistence_failed'
  | 'awaiting_acceptance_technical'
  | 'verification_failed'
  | 'execution_failed'
  | 'live_execution'
  | 'paused'
  | 'unknown_facts'
  | 'obligation_indexed';

export interface FollowUpProjection {
  readonly owner: FollowUpOwner;
  readonly inCurrentList: boolean;
  readonly reason: FollowUpReason;
}

export interface LifecycleDecision extends LifecycleCoreDecision {
  readonly followUp: FollowUpProjection;
}

function followUpOf(owner: FollowUpOwner, reason: FollowUpReason): FollowUpProjection {
  return { owner, inCurrentList: owner !== 'none', reason };
}

/**
 * 责任判定：只读同一份生命周期结论 + 同一份权威事实，不引入第二套状态机。
 * 缺事实一律 fail closed（留在当前列表、责任在 bot），不按文案推断承接或停止。
 */
export function decideFollowUp(
  decision: Pick<LifecycleCoreDecision, 'status' | 'needsYouReason'>,
  facts: LifecycleFacts = {},
  ownership: ExecutionOwnership = 'unknown',
): FollowUpProjection {
  const status = decision.status;
  const live = ownership === 'live';
  // 停止回执是宿主在 abort + waitForIdle 之后写入的事实，不是从 status 猜的终态；
  // `executionOwnership==='unknown'` 单独（重启残留的 running/idle/paused）不能证明已结束，
  // 只有回执 completed 且没有活体执行才算已确认停止。
  const stopStatus = status === 'cancelled' || status === 'stopping' || status === 'awaiting_outcome';
  const stopPending = stopStatus && !(facts.cancellationPhase === 'completed' && !live);
  const humanNeedsYou = status === 'waiting_user'
    || (status === 'result_ready' && facts.humanGate === true && facts.accepted !== true);

  // 1) 保护性事实优先：活动执行、真实人工请求、未决停止回执，都不允许被“已签收 / 已被承接”
  //    提前盖掉。`unknown` 本身不构成结束证据；停止只认宿主写入的完成回执。
  if (humanNeedsYou) {
    return status === 'result_ready' || decision.needsYouReason === 'decision'
      ? followUpOf('user', 'awaiting_human_gate')
      : followUpOf('user', 'human_request');
  }
  if (live) return followUpOf('bot', 'live_execution');
  // An authorized follow-up retirement leaves the current list without claiming the stop succeeded.
  if (facts.obligationDisposition === 'indexed') return followUpOf('none', 'obligation_indexed');
  if (stopPending) return followUpOf('bot', 'stop_unconfirmed');
  if (stopStatus && facts.cancellationDisposition === 'user_withdrawn') return followUpOf('none', 'user_withdrawn');

  // 2) 退出当前待办：只有上面三类事实都不成立时，承接 / 失败 / 签收 / 已确认停止才生效。
  //    退出只影响“当前列表归属”，不改写原验收、原核验与未完成事实。
  if (facts.superseded === true || status === 'superseded') return followUpOf('none', 'superseded');
  // 3) 核验失败/缺证据：即使存在历史 accepted 事实也不能静默（那次验收是旧结论）。
  if (['failed', 'waiting_agent'].includes(status) && facts.blockedReason === 'conversation_persistence_failed') return followUpOf('bot', 'local_persistence_failed');
  if (status === 'result_ready' && facts.verificationFailed === true) return followUpOf('bot', 'verification_failed');
  // 终态执行失败（未产生可核验结果）：归入历史记录，不再伪装成待重验任务钉死在活跃列表。
  if (status === 'failed') return followUpOf('none', 'execution_failed');
  if (facts.accepted === true) return followUpOf('none', 'settled');
  if (stopStatus) return followUpOf('none', 'stop_confirmed');
  // 4) 父代理等技术阻塞：主 Bot 责任，不显示需要用户确认。
  if (status === 'waiting_agent') return followUpOf('bot', 'technical_block');
  // 5) 执行交回不等于验收：普通结果由 Bot 自动收口，只有宿主确认过的人工门才换责任人。
  if (status === 'result_ready') return followUpOf('bot', 'awaiting_acceptance_technical');
  // 11. 活动执行/核验：保留在当前列表。
  if (status === 'verifying' || status === 'running' || status === 'starting' || status === 'queued') {
    return followUpOf('bot', 'live_execution');
  }
  // 12. 用户暂停：等待用户恢复，维持既有「不在当前待办」表现。
  if (status === 'paused') {
    if (facts.interrupted === true && facts.interruptionOrigin !== 'user') {
      return followUpOf('bot', facts.interruptionOrigin && facts.interruptionOrigin !== 'unknown' ? 'technical_block' : 'unknown_facts');
    }
    return followUpOf('none', 'paused');
  }
  // 13. 已是验收事实的状态。
  if (status === 'accepted') return followUpOf('none', 'settled');
  // 14. 事实缺失或未知停止回执：fail closed。
  return followUpOf('bot', 'unknown_facts');
}

/** 仍在占用执行体的 runner 状态（持久化字符串本身不构成活体证据）。 */
const ACTIVE_EXECUTION_RUNNER_STATUSES = new Set([
  'running',
  'starting',
  'waiting_provider',
  'resuming_after_compaction',
  'exploring',
]);

/** 终态与"结果待核实"不可取消：停止中/结果未知也不能靠重复取消恢复。 */
const NON_CANCELABLE_STATUSES = new Set([
  'accepted',
  'failed',
  'cancelled',
  'superseded',
  'result_ready',
  'stopping',
  'awaiting_outcome',
]);

/**
 * 生命周期唯一决策。
 *
 * 关键不变量：
 * - 活 token 不能压过等待用户/父代理、核验、停止中/结果未知、中断等更具体事实；
 * - 持久化 `runnerStatus` 在 ownership=unknown 时不得当作"还在跑"；
 * - `accepted` 只来自真实验收事实（本函数不制造 accepted）；
 * - 返回的字段必须被所有投影直接消费，不得二次推导。
 *
 * 过渡兼容：不传 `executionOwnership` 的旧入口按 `unknown` 处理——
 * `runner.status` 字符串本身不能证明"还在跑"；真实入口（S2/S3）应显式传入 live/ended/unknown。
 */
function decideLifecycleCore(
  snapshot: GoalPlanProjectionSnapshot,
  facts: LifecycleFacts = {},
): LifecycleCoreDecision {
  const declaredOwnership = facts.executionOwnership ?? snapshot.executionOwnership;
  const ownership: ExecutionOwnership = declaredOwnership ?? 'unknown';
  const persistedRunner = snapshot.runnerStatus;
  const persistedActive = persistedRunner ? ACTIVE_EXECUTION_RUNNER_STATUSES.has(persistedRunner) : false;
  const liveExecution = ownership === 'live' && (persistedActive || persistedRunner === undefined);
  // 持久化 runner 状态不是活体证据：unknown（重启遗留）和 ended（活流已结束、数据滞后）
  // 都不能凭字符串冒充 live。waiting_user 的待消费问题按 ADR 100 保留。
  const stalePersistedRunner = persistedActive && ownership !== 'live';
  const runnerStatus = stalePersistedRunner ? undefined : persistedRunner;

  const { runnerStatus: _rawRunnerStatus, ...snapshotRest } = snapshot;
  const canonical: GoalPlanProjectionSnapshot = {
    ...snapshotRest,
    ...(runnerStatus ? { runnerStatus } : {}),
    liveExecution,
  };

  const decision = decideGoalPlan(canonical);
  const accepted = facts.accepted ?? snapshot.accepted;
  const needsUserFacts =
    facts.needsUser === true ||
    snapshot.needsUser === true ||
    snapshot.status === 'awaiting_approval';
  const verificationActive = facts.verificationActive === true;
  const blockedReason = facts.blockedReason ?? snapshot.blockedReason;
  const interrupted = facts.interrupted ?? snapshot.interrupted === true;
  const interruptionOrigin = facts.interruptionOrigin ?? snapshot.interruptionOrigin;
  const delegated = facts.delegated ?? snapshot.delegated === true;

  let status: WorkSessionStatus;
  // A host-confirmed stop wins over stale recovery/takeover fields, never a live owner.
  if (snapshot.status === 'cancelled' || facts.cancellationPhase === 'completed' && ownership !== 'live') status = 'cancelled';
  else if (snapshot.status === 'failed') status = 'failed';
  else if (accepted === true) status = 'accepted';
  else if (
    facts.cancellationPhase === 'awaiting_outcome' ||
    facts.takeoverPhase === 'awaiting_outcome'
  ) status = 'awaiting_outcome';
  else if (facts.cancellationPhase === 'stopping') status = 'stopping';
  else if (facts.takeoverPhase === 'stopping') status = 'starting';
  else if (facts.superseded === true && snapshot.status !== 'completed') status = 'superseded';
  else if ((facts.phase === 'paused' || runnerStatus === 'paused') && snapshot.status !== 'completed') status = 'paused';
  // A failed delegated attempt leaves recovery with the parent, not a human pause.
  else if (interrupted && interruptionOrigin !== 'user' && delegated && runnerStatus === 'failed' && !needsUserFacts && !liveExecution) status = 'waiting_agent';
  // 未消费中断优先于 completed/结果就绪（decideGoalPlan rule 1 已按此给文案），
  // 但持久化终态（cancelled/failed）和真实验收结论先于它。
  else if (interrupted) status = 'paused';
  else if (needsUserFacts || runnerStatus === 'waiting_user') status = 'waiting_user';
  // 预算/范围耗尽是真的需要人决策（rule 5b 已给 needs_you/decide_blocked）：
  // 不能被父代理等待标记等技术阻塞吞掉，也不能让 status 落在 running，
  // 否则同一行会出现「由主 Bot 跟进 / 运行中 + 需要你决定」，真实预算决策丢失。
  // 活流（liveExecution / conversationLive）说明预算门尚未真正落下，交给既有规则。
  else if (
    runnerStatus === 'budget_exhausted' &&
    !liveExecution &&
    snapshot.conversationLive !== true
  ) status = 'waiting_user';
  // 技术阻塞是父代理的工作，不是人类问题；活流说明阻塞已过期。
  // 这里刻意保留 completed 的既有优先级：技术残留不越过完成，也不制造人类门，
  // 只有真实人类门（审批/权限/提问/预算）能越过 completed（见 lifecyclePresentation）。
  else if (
    (blockedReason === 'waiting_parent_agent' || snapshot.agentWaiting === true) &&
    facts.phase !== 'paused' &&
    facts.superseded !== true &&
    runnerStatus !== 'paused' &&
    !liveExecution
  ) status = 'waiting_agent';
  else if (verificationActive) status = 'verifying';
  else if (runnerStatus === 'blocked' && !liveExecution) status = 'waiting_agent';
  else if (snapshot.status === 'completed' && runnerStatus && ACTIVE_EXECUTION_RUNNER_STATUSES.has(runnerStatus)) status = 'running';
  // 计划已完成、但本进程仍持有执行 token（可能还没有 runner 状态字符串）。
  else if (snapshot.status === 'completed' && liveExecution) status = 'running';
  else if (snapshot.status === 'completed') status = 'result_ready';
  else if (facts.phase === 'starting') status = 'starting';
  else if (
    ['approved', 'accepted', 'paused', 'interrupted'].includes(snapshot.status) ||
    facts.phase === 'queued'
  ) status = 'queued';
  else status = 'running';

  // 五字段必须同源：状态定稿后由同一个出口给出文案/行动权/下一步/可取消。
  const presentation = lifecyclePresentation(status, decision, {
    delegated,
    accepted: accepted === true,
    takeoverStopping: facts.takeoverPhase === 'stopping',
    budgetGate:
      runnerStatus === 'budget_exhausted' &&
      !liveExecution &&
      snapshot.conversationLive !== true,
  });

  return {
    ...presentation,
    status,
    cancelable: presentation.actionRight !== 'terminal' && !NON_CANCELABLE_STATUSES.has(status),
    needsUser: status === 'waiting_user',
    verificationActive: status === 'verifying',
    ...(blockedReason ? { blockedReason } : {}),
  };
}

/**
 * 状态语义 → 同一行文案/行动权（ADR 102 §4）。
 *
 * 只覆盖"旧规则看不到这些事实"的 status；其余沿用既有文案，避免修一个坑挖一个坑。
 * 调用方（任务卡/工作会话/抽屉）必须直接消费 decideLifecycle 的返回值。
 */
function lifecyclePresentation(
  status: WorkSessionStatus,
  legacy: ProjectionDecision,
  facts: {
    readonly delegated: boolean;
    readonly accepted: boolean;
    readonly takeoverStopping: boolean;
    readonly budgetGate: boolean;
  },
): ProjectionDecision {
  switch (status) {
    case 'cancelled':
      return {
        actionRight: 'terminal',
        nextAction: 'none',
        statusLabel: '已取消',
        actionLabel: '查看 →',
      };
    case 'waiting_user':
      // completed 只说明计划已落库完成，不等于没有待你消费的决策：旧规则表把
      // completed 放在最前（rule 16），会把预算门/待确认门吞成「已完成 / terminal」。
      // 规则表已经给出 needs_you 的（审批、提问、权限、活跃计划预算）原样沿用，
      // 只补它看不到的事实，文案/下一步复用既有配对，不新发明口径。
      if (legacy.actionRight === 'needs_you') return legacy;
      return facts.budgetGate
        ? {
            actionRight: 'needs_you',
            needsYouReason: 'decision',
            nextAction: 'decide_blocked',
            statusLabel: '预算已耗尽',
            actionLabel: '决策',
          }
        : {
            actionRight: 'needs_you',
            needsYouReason: 'user_input',
            nextAction: 'answer_question',
            statusLabel: '等待你的选择',
            actionLabel: '回答 →',
          };
    case 'verifying':
      // 核验 ≠ 完成：即使 plan 已落 completed，核验在跑就是核验中。
      return {
        actionRight: 'peer_advancing',
        nextAction: 'none',
        statusLabel: '核验中',
        actionLabel: '查看 →',
      };
    case 'stopping':
      return {
        actionRight: 'peer_advancing',
        nextAction: 'none',
        statusLabel: '正在停止',
        actionLabel: '查看 →',
      };
    case 'awaiting_outcome':
      return {
        actionRight: 'peer_advancing',
        nextAction: 'none',
        statusLabel: '执行结果待核实',
        actionLabel: '查看 →',
      };
    case 'waiting_agent':
      // 技术阻塞是父代理的跟进项，不是人类待办；具体文案（等待答复/系统中断）沿用旧规则。
      return legacy.actionRight === 'needs_you' || (facts.delegated && legacy.actionRight === 'paused')
        ? {
            actionRight: 'peer_advancing',
            nextAction: 'none',
            statusLabel: '由主 Bot 跟进',
            actionLabel: '查看 →',
          }
        : legacy;
    case 'starting':
      return facts.takeoverStopping
        ? {
            actionRight: 'peer_advancing',
            nextAction: 'none',
            statusLabel: '正在接手',
            actionLabel: '查看 →',
          }
        : legacy;
    case 'result_ready':
      // 委派结果必须等真实验收：完成 ≠ 已验收（ADR 102 O4.2）。
      // 非委派历史数据沿用既有完成契约（rule 6），不强制进入验收卡点。
      return facts.delegated && !facts.accepted
        ? {
            actionRight: 'result_ready',
            nextAction: 'review_result',
            statusLabel: '等待验收',
            actionLabel: '验收 →',
          }
        : legacy;
    default:
      return legacy;
  }
}

/**
 * 公开唯一出口：先取既有生命周期结论，再补同一份事实算出的跟进责任（ADR 110）。
 * 适配器只读 `followUp`，不得按 `status` 自行再判一次列表归属与责任人。
 */
export function decideLifecycle(
  snapshot: GoalPlanProjectionSnapshot,
  facts: LifecycleFacts = {},
): LifecycleDecision {
  const core = decideLifecycleCore(snapshot, facts);
  // 与核心同一表达式的读取：不新增事实来源，也不引入第二套规则。
  const ownership: ExecutionOwnership = facts.executionOwnership ?? snapshot.executionOwnership ?? 'unknown';
  return { ...core, followUp: decideFollowUp(core, { ...facts,
    interrupted: facts.interrupted ?? snapshot.interrupted,
    interruptionOrigin: facts.interruptionOrigin ?? snapshot.interruptionOrigin,
  }, ownership) };
}

/** Conversation → 无计划讨论态（工作台动线 §15）。 */
/**
 * 会话是否对首页「正在讨论」可见（未读）。
 * - 无 updatedAt：不可见
 * - 无 lastReadAt：视为未读（兼容旧数据；打开后写入水位）
 * - updatedAt > lastReadAt：未读
 */
export function isConversationUnreadForDiscussion(
  snapshot: Pick<ConversationProjectionSnapshot, 'updatedAt' | 'lastReadAt'>,
): boolean {
  const updatedAt =
    typeof snapshot.updatedAt === 'string' && snapshot.updatedAt.trim()
      ? snapshot.updatedAt.trim()
      : '';
  if (!updatedAt) return false;
  const updatedMs = Date.parse(updatedAt);
  if (!Number.isFinite(updatedMs)) return false;
  const lastReadAt =
    typeof snapshot.lastReadAt === 'string' && snapshot.lastReadAt.trim()
      ? snapshot.lastReadAt.trim()
      : '';
  if (!lastReadAt) return true;
  const readMs = Date.parse(lastReadAt);
  if (!Number.isFinite(readMs)) return true;
  return updatedMs > readMs;
}

export function projectConversation(
  snapshot: ConversationProjectionSnapshot,
): TaskOverviewItem {
  const modelLabel =
    typeof snapshot.modelLabel === 'string' && snapshot.modelLabel.trim()
      ? snapshot.modelLabel.trim()
      : undefined;
  const providerLabel =
    typeof snapshot.providerLabel === 'string' && snapshot.providerLabel.trim()
      ? snapshot.providerLabel.trim()
      : undefined;
  const unread = isConversationUnreadForDiscussion(snapshot);
  return {
    taskId: snapshot.conversationId,
    source: 'conversation',
    actionRight: 'paused',
    nextAction: 'continue_task',
    title: snapshot.title,
    ...(snapshot.workspaceLabel ? { workspaceLabel: snapshot.workspaceLabel } : {}),
    // 已读水位只改变状态，不应把会话从历史投影中删除。
    statusLabel: unread ? '有未读' : '已读',
    isUnread: unread,
    ...(snapshot.updatedAt ? { lastActiveAt: snapshot.updatedAt } : {}),
    ...(modelLabel ? { modelLabel } : {}),
    ...(providerLabel ? { providerLabel } : {}),
    actionLabel: '打开',
    conversationId: snapshot.conversationId,
  };
}

/**
 * GoalPlan 行动权投影（§11.3 rule 1-16 的 GoalPlan/Runner 分支）。
 *
 * 判定顺序（首个命中生效），Plan 态优先于 Runner 态（§11.4 决策 1）：
 *  1. plan awaiting_approval → needs_you/plan_approval
 *  2. plan drafting → needs_you/plan_approval
 *  4. runner waiting_user → needs_you/user_input
 *  5. runner blocked | budget_exhausted → needs_you/decision
 *  6. plan completed：
 *       - 合回进行中 → peer_advancing；合回失败 → needs_you/decision
 *       - 否则直接 terminal（不再因未验收 / 自检缺口进入 result_ready）
 *  8. plan executing → peer_advancing
 *  9. runner running/compacting/resuming/exploring → peer_advancing
 * 11. plan approved/accepted（Runner 未启动）→ peer_advancing
 * 12. plan paused → paused
 * 13. runner paused → paused
 * 14. runner idle 且 plan executing → paused（异常态，提示诊断）
 * 16. plan cancelled/failed → terminal
 *
 * 注意 rule 14 在 rule 8 之前不会命中（executing 已被 rule 8 拦截），
 * 因此实现时将 rule 14 放在 rule 8 之后、仅当 runner 显式 idle 时生效。
 */
export function projectGoalPlan(
  snapshot: GoalPlanProjectionSnapshot,
  options?: { readonly nowMs?: number },
): TaskOverviewItem {
  const decision = decideLifecycle(snapshot);
  const projectedTiming = projectGoalTiming(snapshot.timing, options?.nowMs);
  const durationMs =
    typeof projectedTiming?.activeMs === 'number' && Number.isFinite(projectedTiming.activeMs)
      ? Math.max(0, Math.floor(projectedTiming.activeMs))
      : undefined;
  const modelLabel =
    typeof snapshot.modelLabel === 'string' && snapshot.modelLabel.trim()
      ? snapshot.modelLabel.trim()
      : undefined;
  const providerLabel =
    typeof snapshot.providerLabel === 'string' && snapshot.providerLabel.trim()
      ? snapshot.providerLabel.trim()
      : undefined;
  // 完成时间：优先 timing.completedAt；终态计划缺省时回落 updatedAt，供待验收卡片展示。
  const completedAtFromTiming =
    typeof projectedTiming?.completedAt === 'string' && projectedTiming.completedAt
      ? projectedTiming.completedAt
      : typeof snapshot.timing?.completedAt === 'string' && snapshot.timing.completedAt.trim()
        ? snapshot.timing.completedAt.trim()
        : undefined;
  const isTerminalPlan =
    snapshot.status === 'completed'
    || snapshot.status === 'failed'
    || snapshot.status === 'cancelled';
  const completedAt =
    completedAtFromTiming
    ?? (isTerminalPlan && typeof snapshot.updatedAt === 'string' && snapshot.updatedAt.trim()
      ? snapshot.updatedAt.trim()
      : undefined);
  return {
    taskId: snapshot.planId,
    source: 'goal_plan',
    actionRight: decision.actionRight,
    ...(decision.needsYouReason ? { needsYouReason: decision.needsYouReason } : {}),
    nextAction: decision.nextAction,
    title: snapshot.title,
    // 目标线关系透传：缺字段的旧计划不携带这些键，UI 自然降级为平铺。
    ...(snapshot.rootPlanId ? { rootPlanId: snapshot.rootPlanId } : {}),
    ...(snapshot.parentPlanId ? { parentPlanId: snapshot.parentPlanId } : {}),
    ...(snapshot.relationType ? { relationType: snapshot.relationType } : {}),
    ...(typeof snapshot.depth === 'number' && Number.isFinite(snapshot.depth)
      ? { depth: snapshot.depth }
      : {}),
    ...(typeof snapshot.round === 'number' && Number.isFinite(snapshot.round)
      ? { round: snapshot.round }
      : {}),
    ...(snapshot.rootPlanTitle ? { rootPlanTitle: snapshot.rootPlanTitle } : {}),
    ...(snapshot.workspaceLabel ? { workspaceLabel: snapshot.workspaceLabel } : {}),
    ...(snapshot.deliveryRoute ? { deliveryRoute: snapshot.deliveryRoute } : {}),
    ...(snapshot.deliveryHandoffLabel ? { deliveryHandoffLabel: snapshot.deliveryHandoffLabel } : {}),
    ...(snapshot.deliveryHandoffStatus ? { deliveryHandoffStatus: snapshot.deliveryHandoffStatus } : {}),
    ...(snapshot.deliveryTargetBranch ? { deliveryTargetBranch: snapshot.deliveryTargetBranch } : {}),
    ...(snapshot.deliveryHandoffStoppedReason
      ? { deliveryHandoffStoppedReason: snapshot.deliveryHandoffStoppedReason }
      : {}),
    ...(snapshot.blockedPlanIds?.length ? { blockedPlanIds: snapshot.blockedPlanIds } : {}),
    ...(snapshot.blockedPlanTitles?.length ? { blockedPlanTitles: snapshot.blockedPlanTitles } : {}),
    ...(snapshot.deliveryWorkspacePath ? { deliveryWorkspacePath: snapshot.deliveryWorkspacePath } : {}),
    ...(snapshot.deliveryHandoffVerdict ? { deliveryHandoffVerdict: snapshot.deliveryHandoffVerdict } : {}),
    ...(snapshot.deliveryHandoffConflicts?.length
      ? { deliveryHandoffConflicts: snapshot.deliveryHandoffConflicts }
      : {}),
    ...(snapshot.requiresQualityReview ? { requiresQualityReview: true } : {}),
    ...(snapshot.qualityReviewStatus ? { qualityReviewStatus: snapshot.qualityReviewStatus } : {}),
    ...(snapshot.qualityChecks?.length ? { qualityChecks: snapshot.qualityChecks } : {}),
    statusLabel: decision.statusLabel,
    ...(decision.actionRight === 'paused' && snapshot.interruptionReason
      ? { issueDetail: snapshot.interruptionReason }
      : {}),
    ...(snapshot.progress ? { planProgress: snapshot.progress } : {}),
    ...(snapshot.planSteps && snapshot.planSteps.length > 0
      ? { planSteps: snapshot.planSteps }
      : {}),
    ...(snapshot.updatedAt ? { lastActiveAt: snapshot.updatedAt } : {}),
    ...(completedAt ? { completedAt } : {}),
    ...(durationMs !== undefined ? { durationMs } : {}),
    ...(projectedTiming?.startedAt ? { startedAt: projectedTiming.startedAt } : {}),
    ...(projectedTiming?.isLive && snapshot.timing?.activeSegmentStartedAt
      ? { activeSegmentStartedAt: snapshot.timing.activeSegmentStartedAt }
      : {}),
    ...(modelLabel ? { modelLabel } : {}),
    ...(providerLabel ? { providerLabel } : {}),
    cancelable: decision.cancelable,
    actionLabel: decision.actionLabel,
    ...(snapshot.conversationId ? { conversationId: snapshot.conversationId } : {}),
  };
}

function isDigestibleHandoffVerdict(verdict: string | undefined): boolean {
  return verdict === 'AUTO_CLEAN' || verdict === 'STALE';
}

function decideGoalPlan(snapshot: GoalPlanProjectionSnapshot): ProjectionDecision {
  const { status, runnerStatus, interrupted, deliveryHandoffStatus, deliveryHandoffVerdict } = snapshot;

  // 未消费的网络/流式中断是当前行动权事实，优先于 completed/result_ready。
  // 用户显式 resume 后 store 会原子清除此事实，再按正常计划状态投影。
  if (interrupted === true) {
    return {
      actionRight: 'paused',
      nextAction: 'resume',
      statusLabel: '执行中断',
      actionLabel: '继续 →',
    };
  }

  // request_user_input 是明确的当前行动权事实。即使旧记录或竞态窗口里
  // plan 已先写成 completed，只要 Runner 仍在 waiting_user，就必须先让用户回答，
  // 不能把尚未消费的问题误投影成结果待验收。
  if (status === 'completed' && runnerStatus === 'waiting_user') {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'user_input',
      nextAction: 'answer_question',
      statusLabel: '等待你的选择',
      actionLabel: '回答 →',
    };
  }

  // rule 16 first: 其他终态计划优先于 runner 残留态
  // （历史 failed/cancelled/completed 上的 runner.blocked 不得再进 needs_you）
  // Goal 完成不再卡「待用户验收」；Evidence / criteria 仍在完成闸门约束。
  if (status === 'completed') {
    if (deliveryHandoffStatus && deliveryHandoffStatus !== 'delivered') {
      if (deliveryHandoffStatus === 'stopped') {
        // ADR 69：空壳/过时由系统消化，不再占「需要你」。
        if (isDigestibleHandoffVerdict(deliveryHandoffVerdict)) {
          return {
            actionRight: 'terminal',
            nextAction: 'none',
            statusLabel: '已完成',
            actionLabel: '查看 →',
          };
        }
        return {
          actionRight: 'needs_you',
          needsYouReason: 'decision',
          nextAction: 'decide_blocked',
          statusLabel: handoffReason(snapshot.deliveryHandoffStoppedReason) === 'conflict' ? '存在合并冲突' : '合回已暂停',
          actionLabel: '查看进度',
        };
      }
      // 只有真实合回进行中才占工作台。仅有 deliveryRoute 不算正在合进。
      if (deliveryHandoffStatus === 'delivering' || deliveryHandoffStatus === 'idle') {
        return {
          actionRight: 'peer_advancing',
          nextAction: 'none',
          statusLabel: '正在合回',
          actionLabel: '查看 →',
        };
      }
    }
    // 计划已完成但本进程仍持有真实执行 token：不得投影为终态/已完成。
    if (snapshot.liveExecution === true) {
      return {
        actionRight: 'peer_advancing',
        nextAction: 'none',
        statusLabel: 'Peer 正在推进',
        actionLabel: '查看 →',
      };
    }
    return {
      actionRight: 'terminal',
      nextAction: 'none',
      statusLabel: '已完成',
      actionLabel: '查看 →',
    };
  }
  if (status === 'cancelled' || status === 'failed') {
    return {
      actionRight: 'terminal',
      nextAction: 'none',
      statusLabel: status === 'cancelled' ? '已取消' : '已失败',
      actionLabel: '查看 →',
    };
  }
  // rule 1: 计划审批门
  if (status === 'awaiting_approval') {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'plan_approval',
      nextAction: 'approve_plan',
      statusLabel: '待批准计划',
      actionLabel: '批准 →',
    };
  }
  // rule 2: intake 未决
  if (status === 'drafting') {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'plan_approval',
      nextAction: 'confirm_scope',
      statusLabel: '待确认目标',
      actionLabel: '确认 →',
    };
  }
  const planStillActive =
    status === 'executing' || status === 'accepted' || status === 'approved';
  const conversationLive = snapshot.conversationLive === true;
  if (snapshot.agentWaiting && runnerStatus !== 'waiting_user' && ['executing', 'completed'].includes(status)) {
    return { actionRight: 'peer_advancing', nextAction: 'none', statusLabel: '等待主 Bot 答复', actionLabel: '' };
  }
  const recoverableSystemBlocked = runnerStatus === 'blocked'
    && snapshot.systemBlocked === true;
  // System infrastructure failures are not user decisions. A foreground turn may
  // take over this blocker; until then expose an inspectable interruption.
  // A live foreground stream already holds execution — do not keep asking the user.
  if (planStillActive && recoverableSystemBlocked && !conversationLive) {
    return {
      actionRight: 'paused',
      nextAction: 'inspect',
      statusLabel: '系统执行中断',
      actionLabel: '诊断 →',
    };
  }
  // rule 4: Runner 已明确把行动权交给用户，不再展示为“Peer 正在推进”。
  // waiting_user is a precise question; a live stream must not swallow it.
  if (planStillActive && runnerStatus === 'waiting_user') {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'user_input',
      nextAction: 'answer_question',
      statusLabel: '等待你的选择',
      actionLabel: '回答 →',
    };
  }
  // rule 5: 仅活跃计划上的 Runner 实时求助才进 needs_you
  // （plan 必须仍在推进：executing/accepted/approved；历史僵尸 blocked 不进）
  // 同一会话已有前台活流时，执行权在会话里，不要把过期 blocked 投成决策卡。
  if (
    planStillActive &&
    !conversationLive &&
    (runnerStatus === 'blocked' || runnerStatus === 'budget_exhausted')
  ) {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'decision',
      nextAction: 'decide_blocked',
      statusLabel: runnerStatus === 'budget_exhausted' ? '预算已耗尽' : '执行受阻',
      actionLabel: '决策',
    };
  }
  // rule 12: 计划暂停（先于 runner 态判断，用户主动暂停优先）
  if (status === 'paused') {
    return {
      actionRight: 'paused',
      nextAction: 'resume',
      statusLabel: '已暂停',
      actionLabel: '继续 →',
    };
  }
  // rule 14: 异常态 —— runner 空闲但计划仍在 executing（Runner 崩溃/丢消息）
  if (status === 'executing' && runnerStatus === 'idle') {
    return {
      actionRight: 'paused',
      nextAction: 'inspect',
      statusLabel: '推进中断',
      actionLabel: '诊断 →',
    };
  }
  // rule 13: Runner 暂停
  if (runnerStatus === 'paused') {
    return {
      actionRight: 'paused',
      nextAction: 'resume',
      statusLabel: '已暂停',
      actionLabel: '继续 →',
    };
  }
  // rule 9: Runner 活跃中
  if (
    runnerStatus === 'running' ||
    runnerStatus === 'compacting_context' ||
    runnerStatus === 'resuming_after_compaction' ||
    runnerStatus === 'exploring'
  ) {
    return {
      actionRight: 'peer_advancing',
      nextAction: 'none',
      statusLabel: 'Peer 正在推进',
      actionLabel: '查看 →',
    };
  }
  // rule 8: 计划已批准正在推进（runner 态缺失时的兜底）
  if (status === 'executing') {
    return {
      actionRight: 'peer_advancing',
      nextAction: 'none',
      statusLabel: 'Peer 正在推进',
      actionLabel: '查看 →',
    };
  }
  // rule 11: 已批准/已接受，Runner 未启动
  if (status === 'approved' || status === 'accepted') {
    return {
      actionRight: 'peer_advancing',
      nextAction: 'none',
      statusLabel: '排队待执行',
      actionLabel: '查看 →',
    };
  }
  // 兜底：未知组合视为 peer_advancing（防御性，不阻塞首页渲染）
  return {
    actionRight: 'peer_advancing',
    nextAction: 'none',
    statusLabel: 'Peer 正在推进',
    actionLabel: '查看 →',
  };
}

/**
 * Automation 行动权投影（§11.3 rule 3-4/7/10/15/17/18，Definition 与 Run 联合判断）。
 *
 * 判定顺序（首个命中生效）：
 *  3. run waiting_permission → needs_you/user_input（授权权限）
 *  4. run waiting_user → needs_you/user_input（回答问题）
 *  7. 产品方案 A：run succeeded → terminal（定时/触发成功默认归档，不进工作台）
 * 15. definition paused/disabled → paused
 * 10. run scheduled/queued/preparing/running → peer_advancing
 * 17. run 终态（succeeded/failed/cancelled/skipped/timed_out/blocked）→ terminal
 * 18. definition completed/archived → terminal
 *
 * 说明：Goal 完成即终态，Automation 成功也直接终态。
 * Automation 仅在 needs_you（权限/提问）时必须进工作台。
 */
export function projectAutomationRun(
  snapshot: AutomationProjectionSnapshot,
): TaskOverviewItem {
  const decision = decideAutomation(snapshot);
  return {
    taskId: snapshot.runId ?? snapshot.automationId,
    source: 'automation',
    actionRight: decision.actionRight,
    ...(decision.needsYouReason ? { needsYouReason: decision.needsYouReason } : {}),
    nextAction: decision.nextAction,
    title: snapshot.title,
    ...(snapshot.workspaceLabel ? { workspaceLabel: snapshot.workspaceLabel } : {}),
    statusLabel: decision.statusLabel,
    ...(snapshot.updatedAt ? { lastActiveAt: snapshot.updatedAt } : {}),
    actionLabel: decision.actionLabel,
    ...(snapshot.conversationId ? { conversationId: snapshot.conversationId } : {}),
  };
}

/**
 * 后台 shell 线程 → 工作台「Peer 正在推进」卡片。
 * 运行中进 peer_advancing；已结束但短暂可观察时仍投影为 terminal，供右侧面板回看。
 */
export function projectShellBackgroundTask(
  snapshot: ShellBackgroundProjectionSnapshot,
): TaskOverviewItem {
  const command = String(snapshot.command ?? '').trim() || '后台 shell 任务';
  const title = command.length > 72 ? `${command.slice(0, 71)}…` : command;
  const status = String(snapshot.status ?? '').trim().toLowerCase();
  const running = status === 'running' || status === '';
  const lastActiveAt =
    (typeof snapshot.completedAt === 'string' && snapshot.completedAt) ||
    (typeof snapshot.startedAt === 'string' && snapshot.startedAt) ||
    undefined;

  return {
    taskId: `shell:${snapshot.taskId}`,
    source: 'shell_background',
    actionRight: running ? 'peer_advancing' : 'terminal',
    nextAction: 'open_background_thread',
    title,
    ...(snapshot.workspaceLabel ? { workspaceLabel: snapshot.workspaceLabel } : {}),
    statusLabel: running ? '后台线程运行中' : shellBackgroundTerminalLabel(status),
    ...(lastActiveAt ? { lastActiveAt } : {}),
    actionLabel: running ? '查看线程 →' : '查看 →',
    ...(snapshot.conversationId ? { conversationId: snapshot.conversationId } : {}),
  };
}

function shellBackgroundTerminalLabel(status: string): string {
  switch (status) {
    case 'completed':
      return '后台线程已完成';
    case 'failed':
      return '后台线程失败';
    case 'cancelled':
      return '后台线程已停止';
    case 'timed_out':
      return '后台线程超时';
    default:
      return '后台线程';
  }
}

function decideAutomation(snapshot: AutomationProjectionSnapshot): ProjectionDecision {
  const { definitionStatus, runStatus, accepted } = snapshot;

  // rule 3: 等待权限
  if (runStatus === 'waiting_permission') {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'user_input',
      nextAction: 'grant_permission',
      statusLabel: '等待权限',
      actionLabel: '授权 →',
    };
  }
  // rule 4: 等待用户回答
  if (runStatus === 'waiting_user') {
    return {
      actionRight: 'needs_you',
      needsYouReason: 'user_input',
      nextAction: 'answer_question',
      statusLabel: '等待回答',
      actionLabel: '处理 →',
    };
  }
  // rule 7（方案 A）：运行成功 → 直接终态，不进工作台「结果待验收」。
  // Goal 的一键验收闭环不适用于 Automation；成功即视为已结束/可进历史。
  if (runStatus === 'succeeded') {
    return {
      actionRight: 'terminal',
      nextAction: 'none',
      statusLabel: '已完成',
      actionLabel: '查看 →',
    };
  }
  // rule 15: 定义级暂停/禁用
  if (definitionStatus === 'paused' || definitionStatus === 'disabled') {
    return {
      actionRight: 'paused',
      nextAction: 'enable',
      statusLabel: definitionStatus === 'paused' ? '已暂停' : '已禁用',
      actionLabel: '启用 →',
    };
  }
  // rule 10: 运行推进中
  if (
    runStatus === 'scheduled' ||
    runStatus === 'queued' ||
    runStatus === 'preparing' ||
    runStatus === 'running'
  ) {
    return {
      actionRight: 'peer_advancing',
      nextAction: 'none',
      statusLabel: 'Peer 正在推进',
      actionLabel: '查看 →',
    };
  }
  // rule 17: Run 终态（succeeded 已在 rule 7 提前 return）
  if (
    runStatus === 'failed' ||
    runStatus === 'cancelled' ||
    runStatus === 'skipped' ||
    runStatus === 'timed_out' ||
    runStatus === 'blocked'
  ) {
    return {
      actionRight: 'terminal',
      nextAction: 'none',
      statusLabel: automationTerminalLabel(runStatus),
      actionLabel: '查看 →',
    };
  }
  // rule 18: 定义级终态
  if (definitionStatus === 'completed' || definitionStatus === 'archived') {
    return {
      actionRight: 'terminal',
      nextAction: 'none',
      statusLabel: definitionStatus === 'completed' ? '已完成' : '已归档',
      actionLabel: '查看 →',
    };
  }
  // 定义 active/draft 且尚无 Run：待机调度中
  return {
    actionRight: 'peer_advancing',
    nextAction: 'none',
    statusLabel: '调度待机',
    actionLabel: '查看 →',
  };
}

function automationTerminalLabel(
  status: Exclude<AutomationRunStatus, 'scheduled' | 'queued' | 'preparing' | 'running' | 'waiting_permission' | 'waiting_user'>,
): string {
  switch (status) {
    case 'succeeded':
      return '已完成';
    case 'failed':
      return '已失败';
    case 'cancelled':
      return '已取消';
    case 'skipped':
      return '已跳过';
    case 'timed_out':
      return '已超时';
    case 'blocked':
      return '已阻塞';
  }
}

/**
 * live `durationMs` 每次投影都会变。比较「任务身份」时忽略它，
 * 这样一路任务的秒数/流式刷新不会把其余卡片判定为脏数据。
 */
function taskOverviewIdentity(item: TaskOverviewItem): unknown {
  const { durationMs: _durationMs, ...rest } = item;
  return rest;
}

export function areTaskOverviewItemsEqual(
  current: TaskOverviewItem,
  next: TaskOverviewItem,
  options?: { readonly ignoreLiveClock?: boolean },
): boolean {
  if (current === next) return true;
  if (!current || !next) return false;
  if (current.taskId !== next.taskId) return false;
  if (options?.ignoreLiveClock) {
    return JSON.stringify(taskOverviewIdentity(current)) === JSON.stringify(taskOverviewIdentity(next));
  }
  return JSON.stringify(current) === JSON.stringify(next);
}

/**
 * 按 taskId 复用未变卡片的对象身份。
 * 首页无 conversationId，只能整表重拉；复用后单路进度不会拖垮其余卡。
 */
export function reuseUnchangedTaskOverviewItems(
  current: readonly TaskOverviewItem[],
  next: readonly TaskOverviewItem[],
): TaskOverviewItem[] {
  if (current === next) return current as TaskOverviewItem[];
  if (!Array.isArray(next) || next.length === 0) return next as TaskOverviewItem[];
  if (!Array.isArray(current) || current.length === 0) return next as TaskOverviewItem[];

  const previousById = new Map<string, TaskOverviewItem>();
  for (const item of current) {
    if (item && typeof item.taskId === 'string') previousById.set(item.taskId, item);
  }

  let unchanged = current.length === next.length;
  const reused = next.map((item, index) => {
    const previous = item && typeof item.taskId === 'string' ? previousById.get(item.taskId) : undefined;
    if (previous && areTaskOverviewItemsEqual(previous, item, { ignoreLiveClock: true })) {
      if (previous !== current[index]) unchanged = false;
      return previous;
    }
    unchanged = false;
    return item;
  });

  if (unchanged) {
    for (let index = 0; index < current.length; index += 1) {
      if (current[index] !== reused[index]) {
        unchanged = false;
        break;
      }
    }
    if (unchanged) return current as TaskOverviewItem[];
  }
  return reused;
}
