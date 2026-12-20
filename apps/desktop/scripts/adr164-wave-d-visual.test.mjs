import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath, pathToFileURL } from 'node:url';
import test from 'node:test';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.resolve(desktop, '../../target/debug/peer-native');
const credentialHelper = path.resolve(desktop, '../../target/debug/peer-credential-helper');
const assets = path.join(desktop, 'dist/assets');
const captureDir = process.env.PEER_WAVE_D_SCREENSHOTS || null;
const size = { width: 1440, height: 900 };
const hash = bytes => createHash('sha256').update(bytes).digest('hex');

const RAW_ENUM_RE = /\b(effect_unknown|verification_failed|no_code_changes|dirty_worktree|reconcile_unknown|legacy_compat|in_place|git_worktree|obligation_store_unreadable)\b/;
const UNICODE_ICON_RE = /[\u{1F300}-\u{1FAFF}\u2600-\u27BF]/u;

function seedLegacyMattersIntoLiveDb(dbPath, workspaceId) {
  const db = new DatabaseSync(dbPath);
  try {
    const conv = db.prepare(
      'SELECT bot_id, logical_conversation_id FROM logical_conversations WHERE workspace_id = ? LIMIT 1',
    ).get(workspaceId);
    assert.ok(conv, `logical_conversations row missing for ${workspaceId}`);
    const { bot_id: botId, logical_conversation_id: logicalId } = conv;
    const nowMs = Date.now();
    const iso11 = new Date(nowMs - 300_000).toISOString();
    const iso12 = new Date(nowMs - 120_000).toISOString();

    db.exec('BEGIN IMMEDIATE');
    db.prepare(
      'INSERT INTO matter_numbers(scope, last_number) VALUES(?, 12) ON CONFLICT(scope) DO UPDATE SET last_number = MAX(last_number, 12)',
    ).run(workspaceId);

    // Matter #11: Migrated legacy task without spec.md or report.md (must default to timeline, hide empty Spec/Report/Diff tabs).
    const brief11 = JSON.stringify({
      matterId: 'm-wave-d-11',
      number: 11,
      title: '旧版无规格历史任务排查',
      goal: '迁移自 v9 的非 Git 历史任务，无 spec.md 与 report.md，需直接平滑浏览时间轴动态。',
      status: 'in_progress',
      revision: 1,
      briefRevision: 1,
      lastEffectiveChangeAt: iso11,
      createdAt: iso11,
      updatedAt: iso11,
      needsYou: false,
      cancelSettling: false,
      doneMeans: [{ id: 'c-11', text: '完成历史日志梳理与结论归档', status: 'open' }],
      origin: { kind: 'bot_chat', ref: 'seed-user' },
      deliveryHistory: [],
    });
    db.prepare(
      `INSERT INTO matters(
        matter_id, scope, owner_bot_id, logical_conversation_id, number, brief_revision,
        brief_json, status, delivery_contract, revision, changed_at, created_at, activity_seq
      ) VALUES(?, ?, ?, ?, 11, 1, ?, 'in_progress', 'conditional_fix', 1, ?, ?, 2)`,
    ).run('m-wave-d-11', workspaceId, botId, logicalId, brief11, nowMs - 300_000, nowMs - 300_000);
    db.prepare('INSERT INTO matter_session_owners(scope, session_id, matter_id) VALUES(?, ?, ?)').run(
      workspaceId, 's-wave-d-11', 'm-wave-d-11',
    );
    db.prepare(
      `INSERT INTO matter_runs(
        run_id, scope, matter_id, brief_revision, session_id, epoch, attempt_no,
        execution_mode, isolation, delivery_contract, contract_json, contract_digest,
        state, started_at, ended_at
      ) VALUES('r-wave-d-11', ?, 'm-wave-d-11', 1, 's-wave-d-11', 0, 1,
               'read_only', 'none', 'research_report', '{}', 'legacy-empty-11',
               'settled', ?, ?)`,
    ).run(workspaceId, nowMs - 360_000, nowMs - 300_000);
    db.prepare(
      `INSERT INTO run_resources(run_id, resource_revision, worktree_cleanup_state, receipt_ref, resource_json)
       VALUES('r-wave-d-11', 1, 'none', 'self-heal:non-worktree', '{}')`,
    ).run();
    db.prepare(
      `INSERT INTO matter_activities(activity_id, matter_id, seq, kind, actor_kind, body, payload_json, operation_id, created_at, projection_kind)
       VALUES('act-11-1', 'm-wave-d-11', 1, 'created', 'user', '创建了旧版历史任务并同步排查日志目录。', '{}', 'op-11-1', ?, NULL)`,
    ).run(iso11);
    db.prepare(
      `INSERT INTO matter_activities(activity_id, matter_id, seq, kind, actor_kind, body, payload_json, operation_id, created_at, projection_kind)
       VALUES('act-11-2', 'm-wave-d-11', 2, 'comment', 'main_bot', '已整理全部历史时间轴记录，可直接在此继续核查或引用到主聊推进。', '{}', 'op-11-2', ?, NULL)`,
    ).run(new Date(nowMs - 240_000).toISOString());
    db.prepare(
      `INSERT INTO matter_events(matter_id, seq, event_id, kind, author_role, author_id, run_id, body, payload_json, created_at)
       VALUES('m-wave-d-11', 1, 'evt-wave-d-11-1', 'progress', 'worker', 's-wave-d-11', 'r-wave-d-11', '已完成旧版历史运行记录归档（无 spec.md / report.md），时间轴完整可查。', '{}', ?)`,
    ).run(new Date(nowMs - 260_000).toISOString());

    // Matter #12: Migrated effect_unknown legacy task (before & after one-click "核对并关闭").
    const brief12 = JSON.stringify({
      matterId: 'm-wave-d-12',
      number: 12,
      title: '迁移遗留待对账任务',
      goal: '旧版执行中途失联导致状态未确认，需支持在详情页一键核对并关闭。',
      status: 'in_progress',
      revision: 1,
      briefRevision: 1,
      lastEffectiveChangeAt: iso12,
      createdAt: iso12,
      updatedAt: iso12,
      needsYou: false,
      cancelSettling: false,
      doneMeans: [{ id: 'c-12', text: '人工确认执行影响并安全结案', status: 'open' }],
      origin: { kind: 'bot_chat', ref: 'seed-user' },
      deliveryHistory: [],
    });
    db.prepare(
      `INSERT INTO matters(
        matter_id, scope, owner_bot_id, logical_conversation_id, number, brief_revision,
        brief_json, status, delivery_contract, revision, changed_at, created_at, activity_seq
      ) VALUES(?, ?, ?, ?, 12, 1, ?, 'in_progress', 'code_patch', 1, ?, ?, 1)`,
    ).run('m-wave-d-12', workspaceId, botId, logicalId, brief12, nowMs - 120_000, nowMs - 120_000);
    db.prepare('INSERT INTO matter_session_owners(scope, session_id, matter_id) VALUES(?, ?, ?)').run(
      workspaceId, 's-wave-d-12', 'm-wave-d-12',
    );
    db.prepare(
      `INSERT INTO matter_runs(
        run_id, scope, matter_id, brief_revision, session_id, epoch, attempt_no,
        execution_mode, isolation, delivery_contract, contract_json, contract_digest,
        state, started_at
      ) VALUES('r-wave-d-12', ?, 'm-wave-d-12', 1, 's-wave-d-12', 0, 1,
               'write', 'none', 'code_patch', '{}', 'legacy-empty-12',
               'effect_unknown', ?)`,
    ).run(workspaceId, nowMs - 120_000);
    db.prepare(
      `INSERT INTO run_resources(run_id, resource_revision, worktree_cleanup_state, receipt_ref, resource_json)
       VALUES('r-wave-d-12', 1, 'none', NULL, '{}')`,
    ).run();
    db.prepare(
      `INSERT INTO matter_results(
        result_id, workspace_id, matter_id, brief_revision, run_id, session_id, epoch, attempt_no,
        evidence_digest, ended_at, execution_outcome, verification_status, verification_json,
        finalization_status, timeline_delivery_status
      ) VALUES('res-wave-d-12', ?, 'm-wave-d-12', 1, 'r-wave-d-12', 's-wave-d-12', 0, 1,
               'ev-12', ?, 'unknown', 'unknown', '{}', 'unknown', 'unknown')`,
    ).run(workspaceId, nowMs - 110_000);
    db.prepare(
      `INSERT INTO control_operations(scope, principal, operation_id, method, fingerprint, state, subject_id, receipt_json, updated_at_ms)
       VALUES(?, 'legacy-migration', 'legacy-ctrl-12', 'dispatch_run', 'fp-12', 'unknown', 'm-wave-d-12', NULL, ?)`,
    ).run(workspaceId, nowMs - 110_000);
    db.prepare(
      `INSERT INTO matter_activities(activity_id, matter_id, seq, kind, actor_kind, body, payload_json, operation_id, created_at, projection_kind)
       VALUES('act-12-1', 'm-wave-d-12', 1, 'created', 'user', '从旧版迁移过来的待对账任务记录。', '{}', 'op-12-1', ?, NULL)`,
    ).run(iso12);

    db.prepare('UPDATE workspace_writer SET projection_seq = projection_seq + 1 WHERE workspace_id = ?').run(workspaceId);
    db.exec('COMMIT');
  } finally {
    db.close();
  }
}

function inspectDomQuality() {
  const visibleText = document.body.innerText || '';
  const horizontalOverflow = Math.max(0, document.documentElement.scrollWidth - window.innerWidth);
  const emptyBoxes = [];
  for (const el of document.querySelectorAll('.matter-frost-card, .matter-presentation-card, .projection-history')) {
    const rect = el.getBoundingClientRect();
    if (rect.width > 40 && rect.height > 40 && !(el.textContent || '').trim()) {
      emptyBoxes.push(el.className);
    }
  }
  return {
    dpr: window.devicePixelRatio,
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    horizontalOverflow,
    emptyBoxCount: emptyBoxes.length,
    visibleText,
  };
}

function assertDomClean(metrics, label) {
  assert.equal(metrics.horizontalOverflow, 0, `${label}: horizontal overflow must be 0`);
  assert.equal(metrics.emptyBoxCount, 0, `${label}: emptyBoxCount must be 0`);
  const enumHit = metrics.visibleText.match(RAW_ENUM_RE);
  assert.equal(enumHit, null, `${label}: raw English enum leaked into visible DOM: ${enumHit?.[0]}`);
  const emojiHit = metrics.visibleText.match(UNICODE_ICON_RE);
  assert.equal(emojiHit, null, `${label}: Unicode icon/emoji leaked into visible DOM: ${emojiHit?.[0]}`);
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

test('ADR 164 Wave D · R08-v2 #5 Real peer-native + Hidden Electron dual-theme visual verification', {
  skip: (!existsSync(core) || !existsSync(assets)) && 'Build peer-native and desktop renderer first',
  timeout: 180_000,
}, async t => {
  if (captureDir) mkdirSync(captureDir, { recursive: true });
  const sandbox = mkdtempSync(path.join(tmpdir(), 'peer-wave-d-visual-'));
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
    mkdirSync(appDir, { recursive: true });
    const entry = path.join(appDir, 'entry.mjs');
    writeFileSync(path.join(appDir, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
    const home = path.join(root, 'data');
    const { bots } = seedBotShellHome({ home, scale: { bots: 2, messages: 0, inboxEvents: 0, memories: 0 } });
    for (const [index, bot] of bots.entries()) {
      const profileFile = path.join(home, 'projects', bot.workspaceId, 'profile.json');
      const profile = JSON.parse(readFileSync(profileFile, 'utf8'));
      const names = ['项目助手', '研究助手'];
      writeFileSync(profileFile, JSON.stringify({
        ...profile,
        displayName: names[index],
      }));
    }
    const createdAt = new Date().toISOString();
    writeBotShellHistory(home, bots[0].conversationId, [
      { id: 'seed-user', kind: 'user_input', role: 'user', content: '查看旧版迁移过来的任务书和历史归档。', createdAt },
      { id: 'seed-reply', kind: 'agent_reply', role: 'assistant', createdAt,
        content: '已为你整理好迁移自旧版的任务列表，可以直接在右侧工作现场查看无规格老任务，或对滞留的待对账任务一键核对并关闭。' },
    ]);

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
      NO_PROXY: '127.0.0.1,localhost',
      no_proxy: '127.0.0.1,localhost',
    };
    for (const key of ['VITE_DEV_SERVER_URL', 'ELECTRON_RUN_AS_NODE', 'PEER_CREDENTIAL_HELPER_PATH']) {
      delete env[key];
    }
    if (existsSync(credentialHelper)) env.PEER_CREDENTIAL_HELPER_PATH = credentialHelper;

    const app = await launchElectronTest({ args: [appDir], cwd: desktop, env });
    const consoleErrors = [];
    const pageErrors = [];
    const shots = {};

    try {
      const page = await app.firstWindow();
      page.setDefaultTimeout(15_000);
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

      // Create a genuine v10 Bot through REAL peer-native IPC so matters.sqlite & logical_conversations are live
      await page.waitForFunction(() => Boolean(window.peerAgent?.projectAgentCreate && window.peerAgent?.projectMatter));
      const createdBot = await page.evaluate(() => window.peerAgent.projectAgentCreate({
        kind: 'managed',
        name: '迁移验证助手',
      }));
      assert.equal(createdBot.ok, true, `real peer-native projectAgentCreate failed: ${JSON.stringify(createdBot)}`);
      const targetWorkspaceId = createdBot.workspaceId;
      const bootstrap = await page.evaluate(workspaceId => window.peerAgent.projectMatter({
        method: 'create',
        workspaceId,
        operationId: 'wave-d-bootstrap',
        brief: {
          title: '基线迁移验收记录',
          goal: '完成 v10 活库初始化并保持旧版数据只读可查。',
          doneMeans: [{ id: 'init-1', text: '活库就绪' }],
        },
      }), targetWorkspaceId);
      assert.equal(bootstrap.ok, true, `real peer-native bootstrap failed: ${JSON.stringify(bootstrap)}`);
      const dbPath = path.join(home, 'project-runtime', 'matters.sqlite');
      assert.equal(existsSync(dbPath), true, `matters.sqlite missing at ${dbPath}`);
      // Seed real legacy v9/rc.54 Matters (#11 no-spec, #12 effect_unknown) into live SQLite DB
      seedLegacyMattersIntoLiveDb(dbPath, targetWorkspaceId);
      await page.reload();
      await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
      await page.locator('.bot-shell').waitFor();
      await page.locator('[data-entry], .bot-row').filter({ hasText: '迁移验证助手' }).first().click();
      await page.locator('.bot-composer textarea').waitFor();
      // If obligation grants raced reload before core reconnected, retry once so surface is settled
      const retryObl = page.locator('button').filter({ hasText: '重试' });
      if (await retryObl.count() > 0 && (await page.locator('body').innerText()).includes('授权状态暂时读不到')) {
        await retryObl.first().click();
        await page.waitForFunction(() => !document.body.innerText.includes('授权状态暂时读不到'));
      }

      // Open Work Panel
      const workPanel = page.locator('.bot-work-panel');
      if (await workPanel.getAttribute('aria-hidden') === 'true') {
        await page.locator('.bot-work-panel-toggle').first().click();
        await page.locator('.bot-work-panel[aria-hidden="false"]').waitFor();
      }
      await page.locator('.bot-work-panel [data-matter-row="m-wave-d-11"]').waitFor();
      await page.locator('.bot-work-panel [data-matter-row="m-wave-d-12"]').waitFor();

      // Scene 1: Legacy no-spec & no-report Matter #11 -> defaults to timeline, hides empty Spec/Report/Diff tabs
      await page.locator('.bot-work-panel [data-matter-row="m-wave-d-11"]').first().click();
      await page.locator('.matter-ledger-bar nav').filter({ hasText: '#11' }).waitFor();
      await page.locator('[data-dossier-tab="timeline"][aria-selected="true"]').waitFor();
      assert.equal(await page.locator('[data-dossier-tab="spec"]').count(), 0, `${theme}: empty Spec tab must be hidden`);
      assert.equal(await page.locator('[data-dossier-tab="report"]').count(), 0, `${theme}: empty Report tab must be hidden`);
      assert.equal(await page.locator('[data-dossier-tab="diff"]').count(), 0, `${theme}: empty Diff tab must be hidden`);
      // If obligation grants raced page.reload() before core reconnected, retry once so surface is settled
      const retryOblScene1 = page.locator('button').filter({ hasText: '重试' });
      if (await retryOblScene1.count() > 0 && (await page.locator('body').innerText()).includes('授权状态暂时读不到')) {
        await retryOblScene1.first().click();
        await page.waitForFunction(() => !document.body.innerText.includes('授权状态暂时读不到'));
      }
      const m11Dom = await page.evaluate(inspectDomQuality);
      assertDomClean(m11Dom, `${theme}-scene1-nospec`);
      assert.doesNotMatch(m11Dom.visibleText, /制品不可用|未找到 spec\.md/, `${theme}: no missing artifact error`);
      shots.legacyNoSpec = await captureRetina(page, `wave-d-1-legacy-nospec-timeline-${theme}`);

      // Scene 3: Read-only legacy archive view on Matter #11 ("迁移自旧版 · 只读归档" + "在主聊引用继续") via `···` menu
      await page.locator('.matter-ledger-tools button[aria-label="更多操作"]').click();
      await page.locator('[role="menuitem"]').filter({ hasText: '历史归档' }).first().click();
      const archiveBadge = page.locator('aside.projection-history [data-archive-badge="legacy-readonly"]');
      await archiveBadge.waitFor();
      assert.match(await archiveBadge.textContent(), /迁移自旧版 · 只读归档/);
      assert.equal(await archiveBadge.locator('svg').count(), 1, `${theme}: archive badge must use PeerIcon SVG`);
      const continueBtn = page.locator('aside.projection-history [data-archive-action="continue-in-main-chat"]');
      await continueBtn.waitFor();
      assert.match(await continueBtn.textContent(), /在主聊引用继续/);
      assert.equal(await continueBtn.locator('svg').count(), 1, `${theme}: continue button must use PeerIcon SVG`);
      const archiveDom = await page.evaluate(inspectDomQuality);
      assertDomClean(archiveDom, `${theme}-scene3-archive`);
      shots.readonlyArchive = await captureRetina(page, `wave-d-3-readonly-archive-${theme}`);

      // Click "在主聊引用继续" -> prefills main chat composer, never mutates historical_session_claims
      await continueBtn.click();
      await page.waitForFunction(() => {
        const ta = document.querySelector('.bot-composer textarea');
        return ta && ta.value.includes('#11');
      });
      {
        const verifyDb = new DatabaseSync(dbPath);
        const claimCount = verifyDb.prepare('SELECT COUNT(*) AS n FROM historical_session_claims').get().n;
        verifyDb.close();
        assert.equal(claimCount, 0, `${theme}: quote-in-main-chat must never write historical_session_claims`);
      }

      // Scene 2a: Migrated effect_unknown Matter #12 BEFORE 1-click "核对并关闭"
      if (await workPanel.getAttribute('aria-hidden') === 'true') {
        await page.locator('.bot-work-panel-toggle').first().click();
        await page.locator('.bot-work-panel[aria-hidden="false"]').waitFor();
      }
      await page.locator('.bot-work-panel [data-matter-row="m-wave-d-12"]').first().click();
      await page.locator('.matter-ledger-bar nav').filter({ hasText: '#12' }).waitFor();
      const beforeCard = page.locator('[data-matter-focus-slot][data-slot-kind="reconcile"][data-phase="effect_unknown"][data-tone="warn"]');
      await beforeCard.waitFor();
      assert.match(await beforeCard.textContent(), /执行结果待对账/);
      assert.match(await page.locator('.matter-v2-status').textContent(), /待对账/);
      assert.equal(await page.locator('.matter-attention-strip').count(), 0, `${theme}: effect_unknown must fold unconfirmed stop into focus slot, never separate attention strip`);
      const closeBtn = beforeCard.locator('[data-presentation-action="close_matter"]');
      await closeBtn.waitFor();
      assert.match(await closeBtn.textContent(), /核对并关闭/);
      // Must-Fix #2 guard: detailLine appears strictly ONCE in right MatterDetailView pane (never duplicated under amber card)
      const rightPanelText = await page.locator('main.matter-detail').innerText();
      const detailLineMatches = rightPanelText.match(/执行状态未确认，需人工核对后决定后续/g) ?? [];
      assert.equal(
        detailLineMatches.length,
        1,
        `${theme}: right panel must render detailLine exactly once (got ${detailLineMatches.length})`,
      );
      const beforeDom = await page.evaluate(inspectDomQuality);
      assertDomClean(beforeDom, `${theme}-scene2a-before-close`);
      shots.effectUnknownBefore = await captureRetina(page, `wave-d-2a-effect-unknown-before-close-${theme}`);

      // Scene 2b: Click 1-click "核对并关闭" -> REAL IPC -> REAL peer-native SQLite transaction -> Cancelled!
      await closeBtn.click();
      const afterCard = page.locator('[data-matter-focus-slot][data-slot-kind="settled_strip"][data-phase="cancelled"][data-tone="neutral"]');
      await afterCard.waitFor();
      assert.match(await afterCard.textContent(), /已取消/);
      assert.equal(await afterCard.locator('[data-presentation-action="close_matter"]').count(), 0);
      assert.equal(await page.locator('.matter-attention-strip').count(), 0, `${theme}: stale unknown_stop banner must disappear after close`);
      assert.equal(await page.locator('.matter-ledger-cancel').count(), 0, `${theme}: Cancel button must disappear after close`);
      assert.equal(await page.locator('.needs-you-bar').count(), 0, `${theme}: ProjectionBar Needs You must clear after close`);
      // Must-Fix #1 guard: reconciled-cancelled #12 Receipt card must exit center thread immediately
      await page.locator('.bot-thread .projection-card').filter({ hasText: '#12' }).waitFor({ state: 'detached' });
      assert.equal(
        await page.locator('.bot-thread .projection-card').filter({ hasText: '#12' }).count(),
        0,
        `${theme}: center thread must not retain #12 Receipt after reconcile & close`,
      );
      {
        const verifyDb = new DatabaseSync(dbPath);
        const m12 = verifyDb.prepare('SELECT status FROM matters WHERE matter_id = ?').get('m-wave-d-12');
        const r12 = verifyDb.prepare('SELECT state FROM matter_runs WHERE run_id = ?').get('r-wave-d-12');
        const c12 = verifyDb.prepare('SELECT state FROM control_operations WHERE operation_id = ?').get('legacy-ctrl-12');
        verifyDb.close();
        assert.equal(m12?.status, 'cancelled', `${theme}: SQLite matter must be cancelled`);
        assert.equal(r12?.state, 'settled', `${theme}: SQLite run must be settled`);
        assert.equal(c12?.state, 'committed', `${theme}: SQLite control_op must be committed`);
      }
      const afterDom = await page.evaluate(inspectDomQuality);
      assertDomClean(afterDom, `${theme}-scene2b-after-close`);
      assert.doesNotMatch(
        afterDom.visibleText,
        /执行结果待对账/,
        `${theme}: contradictory 执行结果待对账 copy must not remain anywhere on screen after close`,
      );
      assert.doesNotMatch(
        afterDom.visibleText,
        /已有新执行接替/,
        `${theme}: false 已有新执行接替 notice must not appear on reconciled-cancelled matter`,
      );
      shots.effectUnknownAfter = await captureRetina(page, `wave-d-2b-effect-unknown-after-close-${theme}`);

      await assertHidden(app);
      assert.deepEqual(consoleErrors, [], `${theme}: console errors must be empty`);
      assert.deepEqual(pageErrors, [], `${theme}: page errors must be empty`);
      report.themes[theme] = { hiddenAndUnfocused: true, consoleErrors, pageErrors, shots };
    } finally {
      await app.close();
    }
  }

  if (captureDir) {
    writeFileSync(path.join(captureDir, 'receipt.json'), `${JSON.stringify(report, null, 2)}\n`);
  }
});
