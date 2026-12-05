import type { I18nRuntime } from '@peer-agent/i18n';
import type { PeerIconName } from '../../ui/icons';
import { directActionForCapability, directActionTitle } from '../state/botDirectSteps.ts';

type Tone = 'warning' | 'danger' | 'info';
type Copy = readonly [zh: string, en: string];

const browserActions = {
  click: ['点击元素', 'Click an element'],
  canvas_click: ['点击画布', 'Click the canvas'],
  double_click: ['双击元素', 'Double-click an element'],
  type: ['输入内容', 'Enter text'],
  submit: ['提交表单', 'Submit a form'],
  navigate: ['访问页面', 'Open a page'],
  observe: ['查看页面', 'View the page'],
  scroll: ['滚动页面', 'Scroll the page'],
  hover: ['悬停于元素', 'Hover over an element'],
  wait: ['等待页面更新', 'Wait for the page'],
  key: ['按键', 'Press a key'],
  check: ['切换勾选', 'Toggle a checkbox'],
  select: ['选择选项', 'Select an option'],
  drag: ['拖动元素', 'Drag an element'],
  accept: ['确认对话框', 'Accept the dialog'],
  dismiss: ['关闭对话框', 'Dismiss the dialog'],
  upload: ['上传文件', 'Upload a file'],
  download: ['下载文件', 'Download a file'],
  publish_download: ['保存下载文件', 'Save the download'],
  open: ['打开浏览器会话', 'Open a browser session'],
  attach: ['连接浏览器会话', 'Attach to a browser session'],
  close: ['关闭浏览器会话', 'Close the browser session'],
  pause: ['暂停浏览器会话', 'Pause the browser session'],
  resume: ['恢复浏览器会话', 'Resume the browser session'],
} as const satisfies Record<string, Copy>;

const reasonKeys = {
  hook_ask: 'projectAgent.direct.hookAsk',
  ask_before_local: 'projectAgent.direct.askAccess',
} as const;

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function string(value: unknown) {
  return typeof value === 'string' ? value : '';
}

function readReview(raw: string) {
  try { return JSON.parse(raw) as unknown; } catch { return undefined; }
}

function httpTarget(value: string) {
  try {
    const url = new URL(value);
    return ['http:', 'https:'].includes(url.protocol)
      ? { prefix: url.protocol + '//', target: url.host + (url.pathname === '/' ? '' : url.pathname) + url.search + url.hash }
      : undefined;
  } catch {
    return undefined;
  }
}

function within(path: string, root: string) {
  const normalize = (value: string) => value.replaceAll('\\', '/').replace(/\/+$/, '');
  const base = normalize(root);
  const target = normalize(path);
  if (!base || !/^(\/|[A-Za-z]:\/)/.test(target) || /(?:^|\/)\.\.?(?:\/|$)/.test(target)) return undefined;
  return target === base || target.startsWith(base + '/');
}

export interface ApprovalPresentation {
  readonly title: string;
  readonly subtitle: string;
  readonly icon: PeerIconName;
  readonly tone: Tone;
  readonly badges: readonly { label: string; tone: Tone }[];
  readonly target?: string;
  readonly prefix?: string;
  readonly action?: string;
  readonly metadata: readonly string[];
  readonly parameters: string;
}

// Presentation only. Scope labels describe existing host facts and never control the available decisions.
export function approvalPresentation(
  capability: string, raw: string, i18n: I18nRuntime,
  context: { readonly worktreePath?: string; readonly workspacePath?: string } = {},
): ApprovalPresentation {
  const zh = i18n.locale.startsWith('zh');
  const say = (zhCopy: string, enCopy: string) => zh ? zhCopy : enCopy;
  const review = record(readReview(raw));
  const args = record(review.arguments);
  const scope = record(review.approvalScope);
  const selection = record(record(scope.arguments).userSelection);
  const text = (key: string) => string(args[key]);
  const reasonCode = string(review.reasonCode);
  const local = (scope.localPreview ?? args.localPreview) === true;
  const risk = string(review.riskLevel);
  const browser = capability.startsWith('local.browser.');
  const operation = capability.slice('local.browser.'.length);
  const browserAction = args.submit === true ? 'submit'
    : text('action') || string(scope.action) || operation;
  const danger = review.riskClass === 'external_mutation' || /^L[45]_/.test(risk) || (!browser && /^L3_/.test(risk))
    || (browser && !local && ['submit', 'upload', 'publish_download'].includes(browserAction));
  const action = directActionForCapability(capability);
  const path = string(review.targetPath) || text('path');
  const fileWrite = action === 'write_file' || action === 'edit_file' || capability === 'local.fs.write';
  const protectedFile = fileWrite && ['scoped_revision_review', 'protected_file', 'protected_path'].includes(reasonCode);
  const worktree = context.worktreePath || string(scope.executionRoot);
  const workspace = worktree || string(scope.workspacePath) || context.workspacePath || '';
  const outside = ['outside_workspace_read', 'outside_workspace_write'].includes(reasonCode)
    || (fileWrite && within(path, workspace) === false);
  const tone: Tone = danger ? 'danger' : outside || protectedFile ? 'info' : 'warning';
  const badges: { label: string; tone: Tone }[] = [];
  if (danger) badges.push({ label: say('高风险', 'High risk'), tone: 'danger' });
  const metadata: string[] = [];
  const tool = string(review.tool);
  const parameters = [capability && `Capability: ${capability}`, raw].filter(Boolean).join('\n');
  const shared = { tone, badges, metadata, parameters };

  if (browser) {
    const endpoint = httpTarget(text('url') || text('origin') || string(scope.browserOrigin) || string(selection.origin));
    const label = Object.hasOwn(browserActions, browserAction)
      ? browserActions[browserAction as keyof typeof browserActions][zh ? 0 : 1]
      : say('浏览器操作', 'Browser action');
    if (local) {
      badges.push({ label: say('本地预览', 'Local preview'), tone: 'warning' });
      metadata.push(say('受管本地预览会话', 'Managed local preview session'), say('不离开本机网络', 'Stays on the local network'));
    }
    if (scope.browserOrigin) metadata.push(say('嵌入页面或重定向站点', 'Embedded page or redirect site'));
    if (typeof selection.targetKind === 'string') {
      metadata.push(selection.profileCategory === 'external'
        ? say('外部登录态 · 外部 Chrome 配置', 'External sign-in · External Chrome profile')
        : say('命名持久配置', 'Named persistent profile'));
      const lifetime = Number(selection.ttlSeconds);
      const targetName = string(record(selection.profile).name) || string(selection.targetId);
      if (targetName) metadata.push(targetName);
      if (selection.ownerBotId) metadata.push(say(`机器人 ${selection.ownerBotId}`, `Bot ${selection.ownerBotId}`));
      if (selection.conversationId) metadata.push(say(`会话 ${selection.conversationId}`, `Conversation ${selection.conversationId}`));
      if (lifetime > 0) metadata.push(
        say(`有效期 ${lifetime}s · 连接代次 ${Number(selection.connectionGeneration) || 0}`,
          `Lifetime ${lifetime}s · Connection generation ${Number(selection.connectionGeneration) || 0}`));
    }
    if (typeof args.ref === 'string') metadata.push(say(`目标元素 ${args.ref}`, `Target element ${args.ref}`));
    const place = local ? '本地预览页' : '外部站点';
    const location = local ? 'the local preview' : 'an external site';
    const titles: Record<string, string> = {
      click: say(`在${place}执行点击`, `Click on ${location}`),
      type: say(`在${place}输入内容`, `Enter text on ${location}`),
      submit: say(`在${place}提交内容`, `Submit content on ${location}`),
      navigate: local ? say('访问本地预览页', 'Open the local preview')
        : endpoint ? say('访问外部页面', 'Open an external page') : say('访问浏览器页面', 'Open a browser page'),
      observe: local ? say('查看本地预览页', 'View the local preview')
        : endpoint ? say('查看外部页面', 'View an external page') : say('查看浏览器页面', 'View a browser page'),
    };
    return { ...shared, ...endpoint, icon: danger ? 'shieldAlert' : operation === 'interact' ? 'hand' : 'globe',
      title: Object.hasOwn(titles, browserAction) ? titles[browserAction]!
        : Object.hasOwn(browserActions, browserAction) ? label : say('操作浏览器页面', 'Operate the browser'),
      subtitle: browserAction === 'click' ? say('页面将触发一次按钮点击交互', 'Click an element on the page')
        : browserAction === 'submit' && !local ? say('提交内容会发送到目标站点', 'The submitted content will be sent to the site')
        : endpoint ? say('操作将在下方页面执行', 'The action applies to the page below') : '',
      action: label };
  }

  const reason = Object.hasOwn(reasonKeys, reasonCode)
    ? i18n.t(reasonKeys[reasonCode as keyof typeof reasonKeys]) : string(review.reason);
  if (action === 'run_command') {
    const unboxed = reasonCode === 'approval_required_no_os_sandbox'
      || scope.enforcement === 'approval_required_no_os_sandbox';
    const cwd = text('cwd');
    const inWorktree = within(cwd, worktree) === true;
    if (unboxed) badges.push({ label: say('无 OS 沙箱', 'No OS sandbox'), tone: danger ? 'danger' : 'warning' });
    if (inWorktree) badges.push({ label: say('工作树内', 'In worktree'), tone: 'info' });
    if (raw) metadata.push(say(`目录：${cwd || i18n.t('projectAgent.direct.defaultDirectory')}`,
      `Directory: ${cwd || i18n.t('projectAgent.direct.defaultDirectory')}`));
    return { ...shared, icon: 'terminal', title: say('运行本地终端命令', 'Run a local terminal command'),
      subtitle: unboxed
        ? say('命令将在没有系统级文件隔离的进程中执行', 'The command runs without OS filesystem isolation')
        : inWorktree ? say('在当前任务工作树目录中执行命令', 'Run the command in the task worktree')
        : raw ? say('在指定目录中执行命令', 'Run the command in the specified directory') : '',
      prefix: '$ ', target: text('command'), action: say('Shell 执行', 'Shell command') };
  }

  if (outside || protectedFile)
    badges.push({ label: outside ? say('跨目录访问', 'Outside workspace') : say('受保护文件', 'Protected file'), tone: 'info' });
  if (fileWrite || action === 'read_file') {
    const label = action === 'edit_file' ? say('替换文件内容', 'Replace file content')
      : fileWrite ? say('写入文件', 'Write a file') : say('读取文件', 'Read a file');
    const title = protectedFile ? say('修改受保护文件', 'Modify a protected file')
      : outside ? fileWrite ? say('写入工作区外文件', 'Write a file outside the workspace')
        : say('读取工作区外文件', 'Read a file outside the workspace') : label;
    if (text('mode') === 'append') metadata.push(say('在文件末尾追加内容', 'Append content to the file'));
    return { ...shared, icon: 'fileText', title, subtitle: reason || (fileWrite && raw
      ? say('此操作会修改下方文件', 'This operation changes the file below') : ''),
      target: path, action: label };
  }

  if (capability === 'local.page.update') {
    return { ...shared, icon: 'fileText', title: say('修改页面', 'Update the page'),
      subtitle: raw ? say('将更新下方页面的内容', 'Update content on the page below') : '',
      target: text('pageId'), action: say('更新页面', 'Update page') };
  }
  if (capability === 'local.image.read') {
    return { ...shared, icon: 'image', title: say('读取图片', 'Read an image'), subtitle: reason, target: path };
  }
  const toolLabel = string(review.displayName) || tool.replace(/^mcp__/, '').replaceAll(/[_-]+/g, ' ');
  return { ...shared, icon: action === 'run_tool' ? 'blocks' : 'fileText',
    title: action === 'run_tool' ? say('执行工具操作', 'Run a tool action') : directActionTitle(action, i18n),
    subtitle: toolLabel && action === 'run_tool' ? toolLabel : reason,
    target: path || text('url') || text('query') || text('taskId') };
}
