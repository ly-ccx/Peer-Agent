import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import test from 'node:test';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const repoRoot = path.resolve(desktop, '../..');
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.join(repoRoot, 'target/debug/peer-native');
const fixtureVault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(repoRoot, 'target/debug/examples/vault-fixture');
const assets = path.join(desktop, 'dist/assets');
const captureDir = process.env.PEER_WAVE_E1_SCREENSHOTS || null;
const size = { width: 1440, height: 900 };
const hash = bytes => createHash('sha256').update(bytes).digest('hex');

const THINKING_1_A = '正在分析目录结构 ';
const THINKING_1_B = '🔍…';
const THINKING_2 = '工具已返回，整理最终结论 🧠';
const TEXT_1_A = '第一步：清理缓存目录 🚀';
const TEXT_1_B = '✨，预计释放 ';
const TEXT_2 = '12.4 GB 空间。🎉';
const EXPECTED_P1_TEXT = `${TEXT_1_A}${TEXT_1_B}`.trim();
const EXPECTED_FULL_TEXT = `${TEXT_1_A}${TEXT_1_B}${TEXT_2}`;
const SECRET_BEARER = 'eyJ_E1_VISUAL_SECRET_BEARER_999';
const SECRET_API_KEY = 'sk-1234567890abcdefghijklmnop';

const RAW_ENUM_RE = /\b(effect_unknown|verification_failed|no_code_changes|dirty_worktree|reconcile_unknown|legacy_compat|in_place|git_worktree|obligation_store_unreadable)\b/;
const UNICODE_ICON_RE = /[\u{1F300}-\u{1FAFF}\u2600-\u27BF]/u;

function buildClaudeVisualFixture(gateDir) {
  return `#!/usr/bin/env python3
import http.client, json, os, sys, time
from pathlib import Path

GATE_DIR = Path(${JSON.stringify(gateDir)})

def wait_gate(name):
    p = GATE_DIR / name
    deadline = time.time() + 45.0
    while not p.exists():
        if time.time() > deadline:
            sys.exit(2)
        time.sleep(0.02)

args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)

sid = None
if "--session-id" in args:
    sid = args[args.index("--session-id") + 1]
elif "--resume" in args:
    sid = args[args.index("--resume") + 1]

def send(obj):
    if sid and "session_id" not in obj and obj.get("type") != "control_response":
        obj["session_id"] = sid
    print(json.dumps(obj, ensure_ascii=False), flush=True)

def call_hook(tool_name, tool_use_id, tool_input):
    port = int(os.environ["PEER_CLAUDE_HOOK_PORT"])
    token = os.environ["PEER_CLAUDE_HOOK_TOKEN"]
    body = json.dumps({
        "hook_event_name": "PreToolUse",
        "session_id": sid,
        "tool_name": tool_name,
        "tool_use_id": tool_use_id,
        "tool_input": tool_input,
        "cwd": os.getcwd(),
    }).encode("utf-8")
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    conn.request("POST", "/pre-tool-use", body, {
        "Content-Type": "application/json",
        "Authorization": f"Bearer {token}",
    })
    resp = conn.getresponse()
    data = json.loads(resp.read().decode("utf-8"))
    conn.close()
    return data

for raw in sys.stdin:
    frame = json.loads(raw)
    if frame.get("type") == "control_request":
        send({"type": "control_response", "response": {"subtype": "success", "request_id": frame["request_id"], "response": {}}})
        continue
    if frame.get("type") != "user":
        continue
    send({"type": "system", "subtype": "init", "model": "claude-sonnet-4-5"})
    send({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_1"}}})
    send({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": ${JSON.stringify(THINKING_1_A)}}}})
    send({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": ${JSON.stringify(THINKING_1_B)}}}})
    send({"type": "stream_event", "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": ${JSON.stringify(TEXT_1_A)}}}})
    send({"type": "stream_event", "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": ${JSON.stringify(TEXT_1_B)}}}})
    wait_gate("gate_1")
    tool_input = {"command": "df -h"}
    send({"type": "assistant", "message": {"id": "msg_1", "content": [
        {"type": "thinking", "thinking": ${JSON.stringify(THINKING_1_A + THINKING_1_B)}},
        {"type": "text", "text": ${JSON.stringify(TEXT_1_A + TEXT_1_B)}},
        {"type": "tool_use", "id": "tool_e1_visual_1", "name": "Bash", "input": tool_input},
    ]}})
    hook_res = call_hook("Bash", "tool_e1_visual_1", tool_input)
    assert hook_res.get("hookSpecificOutput", {}).get("permissionDecision") == "allow", hook_res
    wait_gate("gate_2")
    send({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": "tool_e1_visual_1", "is_error": False, "content": "Filesystem /dev/disk3 42% used Authorization: Bearer ${SECRET_BEARER} key=${SECRET_API_KEY}"}]},
        "tool_use_result": {"stdout": "Filesystem /dev/disk3 42% used Authorization: Bearer ${SECRET_BEARER} key=${SECRET_API_KEY}", "exitCode": 0},
    })
    send({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_2"}}})
    send({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": ${JSON.stringify(THINKING_2)}}}})
    send({"type": "stream_event", "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": ${JSON.stringify(TEXT_2)}}}})
    send({"type": "assistant", "message": {"id": "msg_2", "content": [
        {"type": "thinking", "thinking": ${JSON.stringify(THINKING_2)}},
        {"type": "text", "text": ${JSON.stringify(TEXT_2)}},
    ]}})
    wait_gate("gate_3")
    send({"type": "result", "subtype": "success", "is_error": False, "result": ${JSON.stringify(TEXT_2)}})
`;
}

async function startLeadBotModelFixture(instanceId) {
  let dispatched = false;
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', c => chunks.push(c));
    req.on('end', () => {
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      const messages = body.messages ?? [];
      const last = messages.at(-1);
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
      const send = (delta, finish_reason = null, usage = undefined) => {
        res.write(`data: ${JSON.stringify({ id: 'e1-lead', choices: [{ index: 0, delta, finish_reason }], usage })}\n\n`);
      };
      const finish = (reason = 'stop') => {
        send({}, reason, { prompt_tokens: 20, completion_tokens: 12, total_tokens: 32 });
        res.end('data: [DONE]\n\n');
      };

      const hasMatterDispatch = Array.isArray(body.tools) && body.tools.some(t => t.function?.name === 'matter_dispatch');
      if (!dispatched && hasMatterDispatch && last?.role !== 'tool') {
        dispatched = true;
        send({
          role: 'assistant',
          tool_calls: [{
            index: 0,
            id: 'call_e1_dispatch',
            type: 'function',
            function: {
              name: 'matter_dispatch',
              arguments: JSON.stringify({
                operationId: 'e1-visual-op-1',
                title: '缓存目录流式诊断',
                goal: '分析本地目录并实时输出中文与表情符号流式结论。',
                doneMeans: '完成巡检并给出完整中文结论。',
                deliveryContract: 'conditional_fix',
                isolation: 'none',
                requireIndependentVerifier: false,
                specBody: '执行磁盘巡检并逐字输出思考与结果。',
                runtimeSpec: { instanceId },
              }),
            },
          }],
        });
        finish('tool_calls');
        return;
      }

      if (last?.role === 'tool') {
        send({ role: 'assistant', content: '已派发给 Claude Code 外部引擎，可在任务工作台实时查看逐字流式与思考过程。' });
        finish('stop');
        return;
      }

      send({ role: 'assistant', content: 'NO_REPLY' });
      finish('stop');
    });
  });

  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  return {
    url: `http://127.0.0.1:${addr.port}/v1`,
    close: () => new Promise(resolve => server.close(resolve)),
  };
}

function inspectStreamingDom() {
  const root = document.querySelector('.bot-task-workspace') || document.body;
  const visibleText = document.body.innerText || '';
  const horizontalOverflow = Math.max(0, document.documentElement.scrollWidth - window.innerWidth);
  const emptyBoxes = [];
  for (const el of document.querySelectorAll('.matter-frost-card, .matter-presentation-card, .tool-call-card, .thinking-section')) {
    const rect = el.getBoundingClientRect();
    if (rect.width > 40 && rect.height > 40 && !(el.textContent || '').trim()) {
      emptyBoxes.push(el.className);
    }
  }
  // Check UI chrome outside message bodies & thinking bodies for forbidden Unicode icons
  const chromeClone = document.body.cloneNode(true);
  for (const contentEl of chromeClone.querySelectorAll('.message-content, .markdown-content, .thinking-body, .thinking-text, .tool-call-output')) {
    contentEl.remove();
  }
  const chromeText = chromeClone.textContent || '';
  const threadText = root.querySelector('.chat-thread, .readonly-conversation-thread, .conversation-thread')?.innerText
    || root.innerText || '';
  const thinkingCount = root.querySelectorAll('.thinking-section').length;
  const toolCardCount = root.querySelectorAll('.tool-call-card').length;
  const workerProgressEl = root.querySelector('.worker-progress');
  const workerProgressCount = root.querySelectorAll('.worker-progress').length;
  const workerProgressText = workerProgressEl?.innerText || '';
  const hasCounterCopy = /已接收\s*[\d,]+\s*字/.test(root.innerText || '');

  return {
    dpr: window.devicePixelRatio,
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    horizontalOverflow,
    emptyBoxCount: emptyBoxes.length,
    visibleText,
    chromeText,
    threadText,
    thinkingCount,
    toolCardCount,
    workerProgressCount,
    workerProgressText,
    hasCounterCopy,
  };
}

function countOccurrences(haystack, needle) {
  if (!needle) return 0;
  let count = 0;
  let idx = 0;
  while ((idx = haystack.indexOf(needle, idx)) !== -1) {
    count += 1;
    idx += needle.length;
  }
  return count;
}

function assertUiClean(metrics, label) {
  assert.equal(metrics.horizontalOverflow, 0, `${label}: horizontal overflow must be 0`);
  assert.equal(metrics.emptyBoxCount, 0, `${label}: emptyBoxCount must be 0`);
  assert.equal(metrics.visibleText.includes('\uFFFD'), false, `${label}: invalid UTF-8 replacement char`);
  assert.equal(metrics.visibleText.includes(SECRET_BEARER), false, `${label}: bearer secret leaked into DOM`);
  assert.equal(metrics.visibleText.includes(SECRET_API_KEY), false, `${label}: API key leaked into DOM`);
  const enumHit = metrics.visibleText.match(RAW_ENUM_RE);
  assert.equal(enumHit, null, `${label}: raw English enum leaked into visible DOM: ${enumHit?.[0]}`);
  const chromeIconHit = metrics.chromeText.match(UNICODE_ICON_RE);
  assert.equal(chromeIconHit, null, `${label}: Unicode icon leaked into UI chrome: ${chromeIconHit?.[0]}`);
}

async function assertHidden(app) {
  assert.equal(
    await app.evaluate(({ BrowserWindow }) =>
      BrowserWindow.getAllWindows().every(win => !win.isVisible() && !win.isFocused())),
    true,
    'Electron test window MUST stay hidden and unfocused',
  );
}

async function captureRetina(page, name) {
  await page.waitForFunction(() => !document.getAnimations().some(
    a => a.effect?.getTiming().iterations !== Infinity && a.playState === 'running',
  ));
  const buffer = await page.screenshot({ animations: 'disabled' });
  const width = buffer.readUInt32BE(16);
  const height = buffer.readUInt32BE(20);
  assert.deepEqual([width, height], [size.width * 2, size.height * 2], `${name}: expected 2880x1800 @2x PNG`);
  const file = `${name}.png`;
  if (captureDir) {
    writeFileSync(path.join(captureDir, file), buffer);
  }
  return { file, width, height, sha256: hash(buffer) };
}

test('ADR 164 Wave E1 · E03-E1 #3 Real peer-native + Hidden Electron dual-theme streaming & Bot-switch reattach', {
  skip: (!existsSync(core) || !existsSync(fixtureVault) || !existsSync(assets))
    && 'Build peer-native, vault-fixture, and desktop renderer first',
  timeout: 240_000,
}, async t => {
  if (captureDir) mkdirSync(captureDir, { recursive: true });
  const sandbox = realpathSync(mkdtempSync(path.join(tmpdir(), 'peer-wave-e1-visual-')));
  t.after(() => rmSync(sandbox, { recursive: true, force: true }));

  const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8'));
  const report = {
    coreBinary: path.basename(core),
    coreSha256: hash(readFileSync(core)),
    themes: {},
  };

  for (const [mode, theme] of [['light', 'paper'], ['dark', 'obsidian']]) {
    const root = path.join(sandbox, theme);
    const appDir = path.join(root, 'app');
    const gateDir = path.join(root, 'gates');
    const binDir = path.join(root, 'bin');
    mkdirSync(appDir, { recursive: true });
    mkdirSync(gateDir, { recursive: true });
    mkdirSync(binDir, { recursive: true });

    const instanceId = `e1-claude-visual-${theme}`;
    const claudeBin = path.join(binDir, 'claude-e1-fixture');
    writeFileSync(claudeBin, buildClaudeVisualFixture(gateDir));
    chmodSync(claudeBin, 0o700);

    const leadModel = await startLeadBotModelFixture(instanceId);

    const entry = path.join(appDir, 'entry.mjs');
    writeFileSync(path.join(appDir, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
    const home = path.join(root, 'data');
    const { bots } = seedBotShellHome({ home, scale: { bots: 2, messages: 0, inboxEvents: 0, memories: 0 } });
    for (const [index, bot] of bots.entries()) {
      const profileFile = path.join(home, 'projects', bot.workspaceId, 'profile.json');
      const profile = JSON.parse(readFileSync(profileFile, 'utf8'));
      const names = ['项目助手', '研究助手'];
      writeFileSync(profileFile, JSON.stringify({ ...profile, displayName: names[index] }));
    }
    const createdAt = new Date().toISOString();
    writeBotShellHistory(home, bots[0].conversationId, [
      { id: 'seed-user', kind: 'user_input', role: 'user', content: '准备测试外部引擎流式输出与切页重连。', createdAt },
      { id: 'seed-reply', kind: 'agent_reply', role: 'assistant', createdAt, content: '环境已就绪，请发起外部引擎诊断任务。' },
    ]);

    // Isolated synthetic vault + mock Lead Bot model provider (zero keychain access)
    writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
    writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
    const models = createLlmConfigStore({
      configFile: path.join(home, 'llm-providers.json'),
      credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: fixtureVault, dataHome: home })),
      providerFetch: () => { throw Error('No fixture model network allowed'); },
    });
    models.addProvider({
      provider: 'openai',
      groupId: 'e1-lead-channel',
      model: 'e1-lead-gpt',
      modelLabel: 'E1 Lead Model',
      name: 'E1 Synthetic',
      apiKey: 'e1-fixture-only-not-a-real-key',
      baseUrl: leadModel.url,
      wireOverride: 'openai-chat',
      metadataSource: 'custom',
      supportsVision: false,
      supportsReasoning: true,
    });

    const configFile = path.join(home, 'settings.json');
    const settings = {
      ...JSON.parse(readFileSync(configFile, 'utf8')),
      locale: 'zh-CN',
      projectAgent: { shell: 'bots', shellIntroDismissed: true, concurrency: 2 },
      appearance: { mode, palette: 'default', windowMaterial: 'solid' },
    };
    writeFileSync(configFile, JSON.stringify(settings, null, 2));

    const chromium = path.join(root, 'chromium');
    mkdirSync(chromium);
    writeFileSync(entry, `
      import { app } from 'electron';
      process.env.CI = 'false';
      process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
      app.setPath('home', ${JSON.stringify(root)});
      app.setPath('userData', ${JSON.stringify(chromium)});
      await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
    `);

    const env = {
      ...process.env,
      PEER_AGENT_HOME: home,
      PEER_AGENT_DATA_DIR: home,
      PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
      PEER_WORKSPACE_ROOT: bots[0].path,
      PEER_CORE_ENGINE: 'rust',
      PEER_CORE_CLASSIC: '1',
      PEER_CORE_DAEMON: '0',
      PEER_CORE_BINARY_PATH: core,
      PEER_CREDENTIAL_HELPER_PATH: fixtureVault,
      NO_PROXY: '127.0.0.1,localhost',
      no_proxy: '127.0.0.1,localhost',
    };
    for (const key of ['VITE_DEV_SERVER_URL', 'ELECTRON_RUN_AS_NODE']) delete env[key];

    const app = await launchElectronTest({ args: [appDir], cwd: desktop, env });
    const consoleErrors = [];
    const pageErrors = [];
    const shots = {};

    try {
      const page = await app.firstWindow();
      page.setDefaultTimeout(25_000);
      page.on('console', msg => { if (msg.type() === 'error') consoleErrors.push(msg.text()); });
      page.on('pageerror', err => pageErrors.push(err.message));

      await assertHidden(app);
      const win = await app.browserWindow(page);
      await win.evaluate((w, viewport) => w.setContentSize(viewport.width, viewport.height), size);
      await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: mode });
      const cdp = await page.context().newCDPSession(page);
      await cdp.send('Emulation.setDeviceMetricsOverride', { ...size, deviceScaleFactor: 2, mobile: false });

      await page.locator('.bot-shell').waitFor();
      await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
      await page.waitForFunction(() => Boolean(
        window.peerAgent?.runtimeInstancesUpsert
        && window.peerAgent?.projectAgentUpdateAccessPolicy
        && window.peerAgent?.projectAgentSubmitInput,
      ));

      // 1. Create a real v10 Bot through peer-native IPC and bind it to a clean standalone workspace outside PEER_AGENT_HOME
      const createdBot = await page.evaluate(() => window.peerAgent.projectAgentCreate({
        kind: 'managed',
        name: '流式验证助手',
      }));
      assert.equal(createdBot.ok, true, `${theme}: projectAgentCreate failed: ${JSON.stringify(createdBot)}`);
      const targetWorkspaceId = createdBot.workspaceId;
      const cleanWsDir = path.join(root, 'target-workspace');
      mkdirSync(cleanWsDir, { recursive: true });
      const rebound = await page.evaluate(params => window.peerAgent.projectAgentRebindFolder(params), {
        workspaceId: targetWorkspaceId,
        workspacePath: cleanWsDir,
      });
      assert.equal(rebound.ok, true, `${theme}: projectAgentRebindFolder failed: ${JSON.stringify(rebound)}`);

      // 2. Register real Claude Code external runtime fixture via real IPC -> peer-native
      const upserted = await page.evaluate(params => window.peerAgent.runtimeInstancesUpsert(params), {
        instance: {
          instanceId,
          manifestId: 'claude_code',
          displayName: 'Claude Code',
          enabled: true,
          authMode: 'byos',
          binaryPath: claudeBin,
        },
      });
      assert.equal(upserted.ok, true, `${theme}: runtimeInstancesUpsert failed: ${JSON.stringify(upserted)}`);

      // 3. Grant full_local on the created Bot so ClaudeApprovalBridge approves df -h live
      const policyRead = await page.evaluate(ws => window.peerAgent.projectAgentReadAccessPolicy({ workspaceId: ws }), targetWorkspaceId);
      assert.equal(policyRead.ok, true, `${theme}: readAccessPolicy failed: ${JSON.stringify(policyRead)}`);
      const policyUpd = await page.evaluate(params => window.peerAgent.projectAgentUpdateAccessPolicy(params), {
        workspaceId: targetWorkspaceId,
        expectedRevision: policyRead.policy?.revision ?? 0,
        accessLevel: 'full_local',
      });
      assert.equal(policyUpd.ok, true, `${theme}: updateAccessPolicy failed: ${JSON.stringify(policyUpd)}`);

      // 4. Select 流式验证助手 & submit prompt to dispatch real Claude Code external worker
      await page.locator('[data-entry], .bot-row').filter({ hasText: '流式验证助手' }).first().click();
      await page.locator('.bot-composer textarea').waitFor();
      const submitted = await page.evaluate(ws => window.peerAgent.projectAgentSubmitInput({
        workspaceId: ws,
        inputId: `e1-visual-input-${Date.now()}`,
        text: '请立即用外部引擎诊断本地缓存目录并实时输出进度。',
        surface: 'desktop',
      }), targetWorkspaceId);
      assert.equal(submitted.ok, true, `${theme}: submitInput failed: ${JSON.stringify(submitted)}`);

      // 5. Wait for the running task row in sidebar, open TaskWorkspaceView -> verify Phase 1 live stream
      const sidebarTask = page.locator('.bot-sidebar-task').filter({ hasText: '缓存目录流式诊断' }).first();
      await sidebarTask.waitFor({ timeout: 25_000 });
      await sidebarTask.click();
      await page.locator('.bot-task-workspace').waitFor();

      await page.waitForFunction(expected => (document.querySelector('.bot-task-workspace')?.innerText || '').includes(expected), EXPECTED_P1_TEXT, { timeout: 20_000 });
      const phase1Metrics = await page.evaluate(inspectStreamingDom);
      assert.equal(phase1Metrics.workerProgressCount, 0, `${theme} phase1: WorkerProgress must auto-hide during real streaming (got: ${JSON.stringify(phase1Metrics.workerProgressText)})`);
      assert.equal(phase1Metrics.hasCounterCopy, false, `${theme} phase1: "已接收 X 字" counter must auto-hide`);
      assert.ok(phase1Metrics.thinkingCount >= 1, `${theme} phase1: Thinking block must be visible`);

      // 6. Switch away to 研究助手 while external engine advances into Phase 2 (running tool)
      await page.locator('[data-entry], .bot-row').filter({ hasText: '研究助手' }).first().click();
      await page.locator('.bot-task-workspace').waitFor({ state: 'detached' });
      writeFileSync(path.join(gateDir, 'gate_1'), 'go');
      await new Promise(r => setTimeout(r, 450));

      // 7. Switch BACK to 流式验证助手 & re-open running TaskWorkspace -> triggers REAL chat:stream:reattach!
      await page.locator('[data-entry], .bot-row').filter({ hasText: '流式验证助手' }).first().click();
      await sidebarTask.waitFor();
      await sidebarTask.click();
      await page.locator('.bot-task-workspace').waitFor();
      await page.locator('.bot-task-workspace .tool-call-card').first().waitFor({ timeout: 20_000 });

      // Ensure Thinking section is expanded so Thinking Chinese + Emoji content is visible in DOM & screenshot
      const midThinkingToggle = page.locator('.bot-task-workspace .thinking-toggle').first();
      if (await midThinkingToggle.getAttribute('aria-expanded') === 'false') {
        await midThinkingToggle.click();
      }
      await page.waitForFunction(() => (document.querySelector('.bot-task-workspace')?.innerText || '').includes('正在分析目录结构'));

      const midMetrics = await page.evaluate(inspectStreamingDom);
      assertUiClean(midMetrics, `${theme}-midstream-reattach`);
      assert.equal(countOccurrences(midMetrics.threadText, EXPECTED_P1_TEXT), 1, `${theme} midstream: Phase 1 text must appear strictly ONCE (0 dupes)`);
      assert.equal(midMetrics.toolCardCount, 1, `${theme} midstream: exactly 1 deduplicated tool-call card`);
      assert.equal(midMetrics.workerProgressCount, 0, `${theme} midstream: WorkerProgress must stay hidden after reattach`);
      assert.equal(midMetrics.hasCounterCopy, false, `${theme} midstream: "已接收 X 字" must stay hidden after reattach`);
      shots.midstreamReattach = await captureRetina(page, `wave-e1-1-midstream-reattach-${theme}`);

      // 8. Release gate_2 (tool settles + second Thinking + second Text), then switch Bot a SECOND time & reattach!
      writeFileSync(path.join(gateDir, 'gate_2'), 'go');
      await page.waitForFunction(expected => (document.querySelector('.bot-task-workspace')?.innerText || '').includes(expected), TEXT_2);

      await page.locator('[data-entry], .bot-row').filter({ hasText: '研究助手' }).first().click();
      await page.locator('.bot-task-workspace').waitFor({ state: 'detached' });
      await page.locator('[data-entry], .bot-row').filter({ hasText: '流式验证助手' }).first().click();
      await sidebarTask.waitFor();
      await sidebarTask.click();
      await page.locator('.bot-task-workspace').waitFor();
      await page.waitForFunction(expected => (document.querySelector('.bot-task-workspace')?.innerText || '').includes(expected), TEXT_2);

      // Expand thinking section(s) so both Thinking phases are visibly verifiable in the screenshot
      const toggles = page.locator('.bot-task-workspace .thinking-toggle');
      const toggleCount = await toggles.count();
      for (let i = 0; i < toggleCount; i += 1) {
        const btn = toggles.nth(i);
        if (await btn.getAttribute('aria-expanded') === 'false') {
          await btn.click();
        }
      }
      await page.waitForFunction(() => (document.querySelector('.bot-task-workspace')?.innerText || '').includes('工具已返回，整理最终结论'));
      await page.waitForFunction(() => document.querySelectorAll('.bot-task-workspace .worker-progress').length === 0, undefined, { timeout: 5_000 });

      const postToolMetrics = await page.evaluate(inspectStreamingDom);
      assertUiClean(postToolMetrics, `${theme}-post-tool-reattach`);
      assert.equal(countOccurrences(postToolMetrics.threadText, EXPECTED_P1_TEXT), 1, `${theme} post-tool: Phase 1 text must appear strictly ONCE`);
      assert.equal(countOccurrences(postToolMetrics.threadText, TEXT_2), 1, `${theme} post-tool: Phase 3 text must appear strictly ONCE`);
      assert.ok(postToolMetrics.threadText.includes(EXPECTED_P1_TEXT) && postToolMetrics.threadText.includes(TEXT_2), `${theme} post-tool: full Chinese+Emoji text must be intact`);
      assert.equal(postToolMetrics.toolCardCount, 1, `${theme} post-tool: tool card must remain deduplicated (count === 1)`);
      assert.equal(postToolMetrics.workerProgressCount, 0, `${theme} post-tool: WorkerProgress must remain hidden (got: ${JSON.stringify(postToolMetrics.workerProgressText)})`);
      assert.equal(postToolMetrics.hasCounterCopy, false, `${theme} post-tool: "已接收 X 字" must remain hidden`);
      shots.postToolReattach = await captureRetina(page, `wave-e1-2-post-tool-reattach-${theme}`);

      // 8. Release gate_3 -> stream finishes -> smooth transition to persisted disk history (zero flash-empty, zero duplicates)
      writeFileSync(path.join(gateDir, 'gate_3'), 'go');
      await page.waitForFunction(() => !document.querySelector('.bot-task-workspace .thinking-section.active'), undefined, { timeout: 20_000 });
      await new Promise(r => setTimeout(r, 400));
      const settledMetrics = await page.evaluate(inspectStreamingDom);
      assertUiClean(settledMetrics, `${theme}-settled`);
      assert.equal(countOccurrences(settledMetrics.threadText, EXPECTED_P1_TEXT), 1, `${theme} settled: Phase 1 text preserved with 0 duplicates after disk reload`);
      assert.equal(countOccurrences(settledMetrics.threadText, TEXT_2), 1, `${theme} settled: Phase 3 text preserved with 0 duplicates after disk reload`);
      assert.equal(settledMetrics.toolCardCount, 1, `${theme} settled: persisted tool card count === 1`);

      await assertHidden(app);
      assert.deepEqual(consoleErrors, [], `${theme}: console errors must be empty`);
      assert.deepEqual(pageErrors, [], `${theme}: page errors must be empty`);
      report.themes[theme] = {
        hiddenAndUnfocused: true,
        consoleErrors,
        pageErrors,
        midstream: {
          thinkingCount: midMetrics.thinkingCount,
          toolCardCount: midMetrics.toolCardCount,
          workerProgressCount: midMetrics.workerProgressCount,
          horizontalOverflow: midMetrics.horizontalOverflow,
          emptyBoxCount: midMetrics.emptyBoxCount,
        },
        postTool: {
          thinkingCount: postToolMetrics.thinkingCount,
          toolCardCount: postToolMetrics.toolCardCount,
          workerProgressCount: postToolMetrics.workerProgressCount,
          horizontalOverflow: postToolMetrics.horizontalOverflow,
          emptyBoxCount: postToolMetrics.emptyBoxCount,
        },
        shots,
      };
    } finally {
      await app.close();
      await leadModel.close();
    }
  }

  if (captureDir) {
    writeFileSync(path.join(captureDir, 'receipt.json'), `${JSON.stringify(report, null, 2)}\n`);
  }
});
