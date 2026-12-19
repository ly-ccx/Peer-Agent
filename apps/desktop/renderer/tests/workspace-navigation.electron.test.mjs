import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { desktopFixture, names, until } from './desktop-test-fixture.mjs';

test('work directories and permissions settings are available through the current desktop routes', { timeout: 120_000 }, async t => {
  const { bots, home, launch, errors } = await desktopFixture(t);
  const settingsFile = path.join(home, 'settings.json');
  const initial = JSON.parse(await readFile(settingsFile, 'utf8'));
  initial.appearance.mode = 'system';
  await writeFile(settingsFile, JSON.stringify(initial));
  await mkdir(path.join(home, 'vault'), { recursive: true });
  await writeFile(path.join(home, 'vault', 'GLOBAL_RULES.md'), '交还工作时说明已核对的结果。');

  const { page } = await launch();
  const button = name => page.getByRole('button', { name, exact: true });
  const work = page.locator('.bot-work-panel');
  const settings = page.locator('.settings-content');
  const rules = page.locator('.settings-permissions');
  const botRules = page.locator('.ws-bot-rules');
  const project = i => page.locator('[data-entry="bot:' + bots[i] + '"]');
  const scope = name => page.getByRole('group', { name: '项目范围' }).getByRole('button', { name, exact: true });
  const output = process.env.PEER_IA_SCREENSHOTS;
  const metrics = {};
  const request = async (method, params) => {
    const result = await page.evaluate(([method, params]) => window.peerAgent.projectAgentWorkspaceRequest(method, params), [method, params]);
    assert.equal(result.ok, true, method + ' ' + result.code);
    return result;
  };
  async function theme(mode) {
    await page.emulateMedia({ colorScheme: mode, reducedMotion: 'reduce' });
    await page.waitForFunction(mode => document.documentElement.dataset.theme === mode, mode);
  }
  async function capture(name, target) {
    await target.waitFor();
    metrics[name] = await target.evaluate(el => {
      const measured = node => {
        const rect = node.getBoundingClientRect();
        return { x: rect.x, y: rect.y, width: rect.width, height: rect.height, scrollWidth: node.scrollWidth, clientWidth: node.clientWidth };
      };
      const browser = el.querySelector('.ws-browser-fields');
      return {
        theme: document.documentElement.dataset.theme,
        window: [innerWidth, innerHeight],
        documentOverflow: document.documentElement.scrollWidth - innerWidth,
        target: measured(el),
        overflowY: getComputedStyle(el.parentElement).overflowY,
        headingVisible: el.querySelector('h2,h3')?.getBoundingClientRect().top >=
          (el.closest('.settings-content,.bot-drawer-body')?.getBoundingClientRect().top ?? 0),
        approvalFilterHeight: el.querySelector('.ws-approval-filter')?.getBoundingClientRect().height,
        footer: measured(document.querySelector('.bot-column-footer')),
        browser: browser && {
          ...measured(browser),
          padding: [getComputedStyle(browser).paddingTop, getComputedStyle(browser).paddingBottom],
          gap: browser.getBoundingClientRect().top - browser.previousElementSibling.getBoundingClientRect().bottom,
          verticalOverflow: browser.scrollHeight - browser.clientHeight,
          fullyVisible: browser.getBoundingClientRect().top >= 0 &&
            browser.getBoundingClientRect().bottom <= (el.closest('.settings-content,.bot-drawer-body')?.getBoundingClientRect().bottom ?? innerHeight),
        },
      };
    });
    assert.equal(metrics[name].documentOverflow, 0);
    assert.ok(metrics[name].target.scrollWidth <= metrics[name].target.clientWidth);
    if (metrics[name].browser) {
      assert.equal(metrics[name].headingVisible, true, JSON.stringify(metrics[name]));
      assert.ok(metrics[name].approvalFilterHeight <= 26, 'the approval history filter stays on one line');
      const browser = metrics[name].browser;
      assert.deepEqual(browser.padding, ['13px', '13px']);
      assert.equal(browser.gap, 12);
      assert.ok(browser.scrollWidth <= browser.clientWidth);
      assert.equal(browser.verticalOverflow, 0);
      assert.equal(browser.fullyVisible, true);
    }
    if (output) {
      await mkdir(output, { recursive: true });
      await page.screenshot({ path: path.join(output, name + '.png'), scale: 'css' });
      await writeFile(path.join(output, 'geometry.json'), JSON.stringify(metrics, null, 2));
    }
  }
  let otherProjectRule;
  for (const [i, title] of ['当前项目文档', '其他项目文档'].entries()) {
    const { record } = await request('page.create', {
      operationId: randomUUID(), ownerBotId: bots[i], title, format: 'markdown', content: title,
    });
    if (i === 1) {
      const { rule } = await request('vault.rules.upsert', {
        operationId: randomUUID(),
        rule: { botScope: { kind: 'bot', botId: bots[i] }, capability: 'local.page.update',
          scopeConstraint: { kind: 'page_id', pageId: record.id }, decision: 'allow_always' },
      });
      otherProjectRule = rule;
    }
    await request('routine.create', {
      operationId: randomUUID(),
      definition: { name: title.replace('文档', '自动化'), prompt: '检查本项目进展', targetKind: 'bot', targetId: bots[i],
        enabled: true, trigger: { kind: 'manual' }, outputMode: 'chat_only', misfirePolicy: 'skip_to_next' },
    });
  }
  await project(0).click();
  await page.locator('.bot-work-panel-toggle[aria-expanded="false"]').click();
  await work.getByRole('heading', { name: '工作现场' }).waitFor();
  assert.equal(await page.locator('.ws-utils').count(), 0);
  const footer = page.locator('.bot-column-footer');
  assert.equal(await footer.locator('.bot-settings-button').count(), 1);
  assert.equal(await footer.locator('.ws-footer-version').count(), 1);
  assert.equal(await footer.locator('.bot-usage-button').count(), 1);
  assert.equal(await footer.getByRole('button').count(), 3, 'the footer actions are Settings, usage, and mobile remote');
  assert.equal(await footer.getByRole('button', { name: '手机远程连接', exact: true }).count(), 1);
  const docEntry = work.getByRole('button', { name: '产出与文档', exact: true });
  const automationEntry = work.getByRole('button', { name: '自动任务与事件提醒', exact: true });
  await docEntry.waitFor();
  await automationEntry.waitFor();
  for (const mode of ['light', 'dark']) {
    await theme(mode);
    await capture('sidebar-clean-' + mode, page.locator('.bot-shell'));
  }
  const composer = page.locator('.bot-composer textarea');
  await composer.fill('切换目录应保留这份草稿');
  const identity = await composer.elementHandle();
  await docEntry.click();
  assert.equal(await scope('当前项目').getAttribute('aria-pressed'), 'true');
  await button('当前项目文档').waitFor();
  assert.equal(await button('其他项目文档').count(), 0);
  await scope('全部项目').click();
  await button('其他项目文档').waitFor();
  await page.keyboard.press('Escape');
  await until(() => docEntry.evaluate(el => el === document.activeElement), 'return focus to documents entry');
  assert.equal(await composer.inputValue(), '切换目录应保留这份草稿');
  assert.equal(await composer.evaluate((el, original) => el === original, identity), true);
  await composer.fill('');

  await automationEntry.click();
  const currentRoutine = page.locator('.ws-routine-name').filter({hasText:'当前项目自动化'});
  const otherRoutine = page.locator('.ws-routine-name').filter({hasText:'其他项目自动化'});
  assert.equal(await scope('当前项目').getAttribute('aria-pressed'), 'true');
  await currentRoutine.waitFor();
  assert.equal(await otherRoutine.count(), 0);
  await scope('全部项目').click();
  await otherRoutine.waitFor();
  await button('返回工作现场').click();
  await until(() => automationEntry.evaluate(el => el === document.activeElement), 'return focus to automations entry');

  await page.locator('.ws-pins [data-entry^="bot:"]').first().click();
  if (await page.locator('.bot-work-panel-toggle').getAttribute('aria-expanded') === 'false')
    await page.locator('.bot-work-panel-toggle').click();
  await docEntry.click();
  assert.equal(await scope('全部项目').getAttribute('aria-pressed'), 'true');
  await button('其他项目文档').waitFor();
  await button('返回工作现场').click();
  await automationEntry.click();
  assert.equal(await scope('全部项目').getAttribute('aria-pressed'), 'true');
  await currentRoutine.waitFor();
  await otherRoutine.waitFor();
  await button('返回工作现场').click();

  await page.setViewportSize({ width: 1440, height: 1080 });
  await page.locator('.bot-settings-button').click();
  await button('个性化').click();
  const legacyRules = settings.getByRole('region', { name: '旧版全局规则' });
  await legacyRules.getByRole('button', { name: '编辑规则' }).click();
  const editor = legacyRules.getByRole('textbox', { name: '旧版全局规则' });
  await editor.fill('交还工作时说明已核对的结果和待确认事项。');
  await legacyRules.getByRole('button', { name: '保存设置', exact: true }).click();
  await until(async () => (await request('vault.global_rules.get', {})).content === await editor.inputValue(),
    'global rules commit through the existing Core record');
  await settings.getByRole('switch', { name: '启用个人长期记忆' }).waitFor();
  await page.locator('.settings-nav-header button').click();

  // The selected Bot owns its browser profile and sharing controls.
  await project(0).click();
  const profile = button('机器人设置');
  await profile.click();
  const permissions = page.getByRole('tab', { name: '权限与授权', exact: true });
  await permissions.click();
  const pane = page.getByRole('tabpanel', { name: '权限与授权' });
  await botRules.getByRole('heading', { name: /^当前机器人长期批准/ }).waitFor();
  await botRules.getByRole('button', { name: '浏览器会话与配置' }).click();
  await botRules.getByRole('status').filter({ hasText: '未连接' }).waitFor();
  await botRules.getByText('命名配置', { exact: true }).click();
  await botRules.getByRole('textbox', { name: '新配置名称' }).fill('项目研究');
  await botRules.getByRole('button', { name: '创建', exact: true }).click();
  await botRules.getByText('项目研究', { exact: true }).waitFor();
  await botRules.getByText('命名配置', { exact: true }).click();
  const detail = await page.evaluate(workspaceId => window.peerAgent.projectAgentGet({ workspaceId }), bots[0]);
  const { profiles } = await request('browser.control', {
    workspaceId: bots[0], conversationId: detail.item.profile.agentConversationId, action: 'profiles',
  });
  const profileId = profiles.find(profile => profile.name === '项目研究').profileId;
  const browserOrigin = 'https://research.example.test:443';
  const { rule: browserRule } = await request('vault.rules.upsert', {
    operationId: randomUUID(),
    rule: { botScope: { kind: 'bot', botId: bots[0] }, capability: 'local.browser.observe',
      scopeConstraint: { kind: 'browser_origin', scheme: 'https', host: 'research.example.test', port: 443,
        targetKind: 'managed_isolated', profileId }, decision: 'allow_always' },
  });

  const access = page.locator('.bot-composer .bot-access-picker .pa-dropdown-trigger');
  const ask = pane.getByRole('radio', { name: '每次询问' });
  const approve = pane.getByRole('radio', { name: '帮我批准' });
  await until(() => approve.isEnabled(), 'the default access tier loads in the drawer');
  await pane.getByText('帮我批准', { exact: true }).click();
  await until(async () => await approve.isChecked() && (await access.innerText()).includes('帮我批准'),
    'a drawer change immediately appears in the composer');
  await access.click();
  await page.getByRole('option', { name: /每次询问/ }).click();
  await until(() => ask.isChecked(), 'a composer change immediately appears in the drawer');

  await botRules.getByText('命名配置', { exact: true }).click();
  await botRules.getByText('项目研究', { exact: true }).waitFor();
  await botRules.getByText('命名配置', { exact: true }).click();
  const ownRule = botRules.locator('.ws-line').filter({ hasText: browserOrigin });
  const otherRule = botRules.locator('.ws-line').filter({ hasText: otherProjectRule.scopeConstraint.pageId });
  await ownRule.waitFor();
  assert.equal(await otherRule.count(), 0);
  for (const mode of ['light', 'dark']) {
    await theme(mode);
    await botRules.scrollIntoViewIfNeeded();
    await capture('bot-settings-rules-' + mode, botRules);
  }
  const globalLink = botRules.getByRole('button', { name: '查看全部长期授权' });
  await globalLink.click();
  await rules.waitFor();
  assert.equal(await button('授权与权限').getAttribute('aria-current'), 'page');
  await rules.locator('#vault-rule-' + otherProjectRule.id).waitFor();
  const globalRule = rules.locator('#vault-rule-' + browserRule.id);
  await globalRule.locator('.ws-approval-scope').filter({ hasText: '网站 · ' + browserOrigin + ' · 配置 ' + profileId }).waitFor();
  assert.equal(await rules.locator('.ws-browser-controls, textarea').count(), 0);
  assert.equal(await rules.getByText('共享模板', { exact: true }).count(), 0);
  for (const mode of ['light', 'dark']) {
    await theme(mode);
    await capture('settings-rules-' + mode, rules);
  }
  const outer = await settings.evaluate(el => ({
    overflowY: getComputedStyle(el).overflowY, scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
  }));
  assert.equal(outer.overflowY, 'auto');
  assert.equal(outer.scrollWidth, outer.clientWidth);
  await page.locator('.settings-nav-header button').click();
  await until(() => globalLink.evaluate(el => el === document.activeElement), 'restore focus to the Bot settings link');
  await ownRule.getByRole('button', { name: '撤销授权', exact: true }).click();
  await ownRule.waitFor({ state: 'detached' });
  const { items } = await request('vault.rules.list', { includeRevoked: true });
  assert.ok(items.find(rule => rule.id === browserRule.id)?.revokedAt);
  assert.equal(items.find(rule => rule.id === otherProjectRule.id)?.revokedAt, undefined);
  await page.keyboard.press('Escape');
  await until(() => profile.evaluate(el => el === document.activeElement), 'restore focus to Bot identity');
  await project(1).click();
  await profile.click();
  await permissions.click();
  await pane.locator('.ws-bot-rules').getByRole('button', { name: '浏览器会话与配置' }).click();
  await botRules.getByRole('status').filter({ hasText: '未连接' }).waitFor();
  assert.equal(await botRules.getByText('项目研究', { exact: true }).count(), 0);
  await otherRule.waitFor();
  assert.equal(await ownRule.count(), 0);
  assert.deepEqual(errors, []);
});
