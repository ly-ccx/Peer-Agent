import assert from 'node:assert/strict';
import path from 'node:path';
import { BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import { selectBotByName } from './bot-reply-details-checks.mjs';

export function replyTraceHistory(workspacePath) {
  const origin = Date.parse('2026-12-03T05:00:00.000Z');
  const at = ms => new Date(origin + ms).toISOString();
  const tool = (id, name, started, duration, input, result, trace) => ({
    toolCallId: id, name, input, result, startedAtMs: origin + started, endedAtMs: origin + started + duration, durationMs: duration,
    effectStatus: result.ok ? 'success' : 'failed', trace,
  });
  const turns = [
    tool('shell-fail', 'bash', 8_000, 320,
      { command: "git worktree list --porcelain && git status -sb" },
      { ok: false, exitCode: 128, stderr: 'fatal: invalid reference: feat/workflow-run-mode' },
      { verb: 'bash', commandPreview: 'git worktree list --porcelain && git status -sb', errorCode: 'exit 128', errorSummary: 'fatal: invalid reference: feat/workflow-run-mode' }),
    tool('read', 'read_file', 10_000, 60,
      { path: `${workspacePath}/crates/peer-project-agent/src/supervisor.rs`, startLine: 412 },
      { ok: true, content: 'pub fn reconcile_execution_outcome(...)' }, { verb: 'read', targetSummary: 'crates/peer-project-agent/src/supervisor.rs:412' }),
    tool('spawn', 'spawn_session', 13_500, 60,
      { title: '核对项目说明', worktree: 'new-child' },
      { ok: false, error: { code: 'MATTER_REQUIRED', message: '独立委派任务必须先建立归属事项。' } },
      { verb: 'spawn', targetSummary: 'title="核对项目说明"', errorCode: 'MATTER_REQUIRED', errorSummary: '独立委派任务必须先建立归属事项。' }),
    tool('grep', 'grep_search', 54_100, 2_100, { query: 'reconcile_execution_outcome' },
      { ok: true, matchCount: 4 }, { verb: 'grep', targetSummary: '"reconcile_execution_outcome"', matchCount: 4 }),
    tool('log', 'read_file', 56_300, 2_080,
      { path: '/Users/admin/.peer-agent/project-runtime/kxt/inbox.jsonl' }, { ok: true, lines: 40 }, { verb: 'read', targetSummary: '.peer-agent/project-runtime/kxt/inbox.jsonl' }),
    tool('fetch-fail', 'bash', 128_000, 400, { command: 'git fetch origin feat/workflow-run-mode' },
      { ok: false, exitCode: 1, stderr: ["fatal: couldn't find remote ref feat/workflow-run-mode",
        ...Array.from({ length: 16 }, (_, index) => `retry ${index + 1}: remote ref unavailable`),
        'fetch failed after final retry'].join('\n') },
      { verb: 'bash', commandPreview: 'git fetch origin feat/workflow-run-mode', errorCode: 'exit 1' }),
    tool('status', 'bash', 132_000, 680,
      { command: 'git worktree list --porcelain && git status --short --branch && git for-each-ref --format="%(refname:short)" refs/heads refs/remotes/origin' },
      { ok: true }, { verb: 'bash', commandPreview: 'git worktree list --porcelain && git status --short --branch && git for-each-ref --format="%(refname:short)" refs/heads refs/remotes/origin' }),
  ];
  const model = (from, to, text) => ({ startedAtMs: origin + from, endedAtMs: origin + to, durationMs: to - from, ...(text ? { text } : {}) });
  return [
    { id: 'trace-pure-input', kind: 'user_input', role: 'user', content: '日常开发从哪条分支开工？', createdAt: at(-50_000) },
    { id: 'trace-pure-reply', kind: 'agent_reply', role: 'assistant', content: '从当前 RC 集成分支开工，每项变更单独发 PR。', replyTo: ['trace-pure-input'], createdAt: at(-45_000) },
    { id: 'trace-tool-input', kind: 'user_input', role: 'user', content: '核对刚才的独立工作树和子任务。', createdAt: at(0) },
    { id: 'trace-fixture-turn', kind: 'agent_turn', role: 'assistant', turnId: 'trace-fixture-turn', turnKind: 'user', content: '',
      createdAt: at(193_000), replyTo: ['trace-tool-input'], rounds: [{ text: 'PRIVATE_REASONING_MUST_NOT_RENDER', toolCalls: turns }],
      meta: {
        traceSummary: { steps: turns.length, failures: 3, totalDurationMs: 193_000, modelDurationMs: 168_500, toolDurationMs: 5700 },
        diagnosticTiming: { startedAt: at(0), durationMs: 193_000, modelSpans: [
          model(0, 8_000, '先核对创建与取消回执，确认工作树在哪。'),
          model(14_000, 54_000, '基线分支不存在，接下来核对 inbox 与任务归属。'),
          model(58_500, 127_700),
          model(133_000, 184_300, '工具回执和 Git 状态已对齐，准备说明真实结果。'),
        ] },
      } },
    { id: 'trace-tool-reply', kind: 'agent_reply', role: 'assistant', turnId: 'trace-fixture-turn',
      content: 'Git 里没有目标基线分支，独立工作树尚未创建。任务建立前还需要一个归属事项。', replyTo: ['trace-tool-input'], createdAt: at(193_000),
      meta: { surfacing: 'interrupt' } },
  ];
}

export async function auditReplyTrace({ page, report, captureDirectory }) {
  await page.setViewportSize({ width: 1280, height: 850 });
  await selectBotByName(page, 'project-000');
  const pure = page.locator('#bot-msg-trace-pure-reply');
  const pureAction = pure.locator('.bot-message-action-details');
  const tool = page.locator('#bot-msg-trace-tool-reply');
  const inline = tool.locator('.bot-trace-inline');
  const details = page.locator('.bot-reply-details');
  const narrow = details.locator('.bot-trace-panel');
  const expand = narrow.getByRole('button', { name: '宽画布展开' });
  const wide = page.getByRole('dialog', { name: '查看完整回复过程' });
  const closeDetails = page.locator(BOT_DETAIL_CLOSE);
  const geometry = [];
  await inline.waitFor();
  assert.equal(await pure.locator('.bot-trace-inline, .bot-turn-process').count(), 0);
  assert.equal(await pureAction.count(), 1);
  assert.match(await inline.textContent(), /7 步.*3m 13s.*3 处异常.*查看过程记录/);
  for (const theme of ['light', 'dark']) {
    await page.setViewportSize({ width: 1280, height: 850 });
    await page.evaluate(theme => {
      document.documentElement.dataset.theme = theme;
      document.documentElement.dataset.palette = 'frost';
    }, theme);
    await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `l0-inline-${theme}.png`) });
    const footer = await inline.evaluate(node => {
      const css = getComputedStyle(node);
      return {
        scrollWidth: node.scrollWidth, clientWidth: node.clientWidth, fontSize: css.fontSize,
        height: node.getBoundingClientRect().height, focusVisible: node.matches(':focus-visible'),
        outlineOffset: css.outlineOffset, paddingInline: css.paddingInlineStart,
        marginInlineStart: css.marginInlineStart,
      };
    });
    assert.ok(footer.scrollWidth <= footer.clientWidth && footer.fontSize === '12px', JSON.stringify(footer));
    assert.equal(footer.paddingInline, '6px');
    assert.equal(footer.marginInlineStart, '-6px');
    if (theme === 'dark') {
      assert.equal(footer.focusVisible, true);
      assert.equal(footer.outlineOffset, '0px');
    }
    geometry.push({ theme, view: 'inline', ...footer });
    await page.setViewportSize({ width: 1178, height: 920 });
    await inline.click();
    await narrow.waitFor();
    const callRecordLabel = /^(完整调用记录|Full call record)$/i;
    const removedCallRecord = {
      label: await details.getByText(callRecordLabel).count(),
      trigger: await details.locator('summary, button').filter({ hasText: callRecordLabel }).count(),
      legacyProcess: await details.locator('.bot-reply-rounds, .bot-process').count(),
    };
    assert.deepEqual(removedCallRecord, { label: 0, trigger: 0, legacyProcess: 0 });
    assert.equal(await details.locator('.bot-reply-delivery').textContent(), '通知方式：即时提醒');
    const waterfall = narrow.locator('.bot-trace-waterfall');
    assert.equal(await waterfall.isVisible(), true);
    assert.deepEqual(await waterfall.locator('.bot-trace-lane-label').allTextContents(), ['模型2m 48s', '工具5.7s']);
    for (const lane of ['model', 'tool']) {
      assert.equal(await waterfall.locator(`[data-lane="${lane}"]`).first().isVisible(), true);
    }
    await page.waitForFunction(() => !document.querySelector('.resource-workspace')?.getAnimations().some(animation =>
      animation.playState === 'running' && Number.isFinite(animation.effect?.getComputedTiming().endTime)));
    await narrow.getByText('MATTER_REQUIRED', { exact: true }).click();
    await narrow.locator('.bot-trace-step[open] .bot-trace-preview[data-error="true"]').waitFor();
    const block = narrow.locator('.bot-trace-step[open] .bot-trace-preview pre').last();
    // Capture after native details and its content-height animation finish.
    const preview = await inspectPreview(block);
    assert.equal(preview.scrollHeight, preview.clientHeight);
    await closeDetails.waitFor();
    assert.equal(await narrow.locator('.bot-trace-close').count(), 0);
    const header = await narrow.locator('.bot-trace-heading').evaluate(node => {
      const selectors = ['.bot-trace-status > span', 'strong', '.bot-trace-heading-meta'];
      return selectors.map(selector => {
        const item = node.querySelector(selector);
        return { text: item.textContent.trim(), scrollWidth: item.scrollWidth, clientWidth: item.clientWidth };
      });
    });
    assert.deepEqual(header.map(item => item.text), ['有异常', 'project-000', '· 7 步 · 3m 13s']);
    assert.ok(header.every(item => item.scrollWidth <= item.clientWidth), JSON.stringify(header));
    geometry.push({ theme, view: 'narrow', header, preview, removedCallRecord, ...await inspectTrace(narrow) });
    await narrow.locator('.bot-trace-step[open] > summary').click();
    await narrow.locator('.bot-trace-step[open]').waitFor({ state: 'detached' });
    await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `narrow-${theme}.png`) });
    await page.setViewportSize({ width: 1178, height: 850 });
    await expand.click();
    await wide.waitFor();
    assert.equal(await wide.getAttribute('aria-modal'), 'true');
    assert.equal(await wide.locator('.bot-trace-close').count(), 1);
    assert.equal(await wide.getByRole('radio', { name: '全部事件' }).getAttribute('aria-checked'), 'true');
    assert.equal(await wide.locator('.bot-trace-burst').count(), 0);
    await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `wide-${theme}.png`) });
    geometry.push({ theme, view: 'wide', ...await inspectTrace(wide.locator('.bot-trace-panel')) });
    await page.keyboard.press('Escape');
    await wide.waitFor({ state: 'hidden' });
    await page.waitForFunction(node => node === document.activeElement, await expand.elementHandle());
    // Use the same keyboard closure as the wide canvas; the narrow trigger returns to the footnote.
    await page.keyboard.press('Escape');
    await narrow.waitFor({ state: 'hidden' });
    await page.waitForFunction(node => node === document.activeElement, await inline.elementHandle());
  }
  await inline.click();
  await narrow.waitFor();
  assert.doesNotMatch(await details.innerText(), /PRIVATE_REASONING_MUST_NOT_RENDER/);
  await narrow.getByRole('button', { name: '4 条命令和任务安排' }).click();
  assert.equal(await narrow.locator('.bot-trace-step').count(), 4);
  await narrow.getByRole('button', { name: '3 处失败' }).click();
  assert.equal(await narrow.locator('.bot-trace-step').count(), 3);
  await narrow.getByRole('searchbox').fill('exit 128');
  assert.equal(await narrow.locator('.bot-trace-step').count(), 1);
  const segment = narrow.locator('.bot-trace-segment[data-lane="tool"][data-failed="true"]').first();
  await segment.focus();
  await segment.press('Enter');
  const positioned = narrow.locator('[data-highlighted="true"] > summary');
  await positioned.waitFor();
  assert.equal(await positioned.evaluate(node => node === document.activeElement), true);
  assert.equal(await narrow.getByRole('searchbox').inputValue(), '');
  assert.equal(await narrow.getByRole('radio', { name: '全部事件' }).getAttribute('aria-checked'), 'true');
  await narrow.getByRole('radio', { name: '概要折叠' }).click();
  await narrow.locator('.bot-trace-burst > summary').click();
  await narrow.locator('.bot-trace-target').getByText('.peer-agent/project-runtime/kxt/inbox.jsonl', { exact: true }).waitFor();
  const longStep = narrow.locator('[data-trace-key="tool:fetch-fail"]');
  await longStep.locator('summary').click();
  const longBlock = longStep.locator('.bot-trace-preview pre').last();
  const longPreview = await inspectPreview(longBlock);
  assert.ok(longPreview.scrollHeight > longPreview.clientHeight && longPreview.clientHeight <= 220, JSON.stringify(longPreview));
  await longStep.locator('summary').click();
  await expand.click();
  await wide.waitFor();
  await page.mouse.click(35, 35);
  await wide.waitFor({ state: 'hidden' });
  await page.waitForFunction(node => node === document.activeElement, await expand.elementHandle());
  await closeDetails.click();
  await narrow.waitFor({ state: 'hidden' });
  await page.waitForFunction(node => node === document.activeElement, await inline.elementHandle());
  await pureAction.focus();
  await pureAction.press('Enter');
  await details.waitFor();
  assert.equal(await details.locator('.bot-trace-close').count(), 0);
  await page.keyboard.press('Escape');
  await details.waitFor({ state: 'hidden' });
  await page.waitForFunction(node => node === document.activeElement, await pureAction.elementHandle());
  report.replyTrace = { geometry, longPreview, keyboard: true, outerClose: true, pureClose: true, failureFilter: true, waterfallFocus: true, backdrop: true };
}

async function inspectPreview(preview) {
  const node = await preview.elementHandle();
  await preview.page().waitForFunction(element => {
    const step = element.closest('.bot-trace-step');
    return step.open && element.getBoundingClientRect().bottom <= step.getBoundingClientRect().bottom
      && !step.getAnimations({ subtree: true }).some(animation => animation.playState === 'running');
  }, node);
  const measured = await preview.evaluate(element => {
    element.scrollTop = element.scrollHeight;
    const range = document.createRange();
    range.selectNodeContents(element);
    const lastLine = [...range.getClientRects()].at(-1);
    const style = getComputedStyle(element);
    return {
      scrollHeight: element.scrollHeight, clientHeight: element.clientHeight, overflow: style.overflowY, scrollTop: element.scrollTop,
      scrollWidth: element.scrollWidth, clientWidth: element.clientWidth,
      blockBottom: element.getBoundingClientRect().bottom, lastLineBottom: lastLine.bottom,
      stepBottom: element.closest('.bot-trace-step').getBoundingClientRect().bottom,
    };
  });
  assert.ok(measured.overflow === 'auto' && measured.blockBottom <= measured.stepBottom
    && measured.lastLineBottom <= measured.blockBottom + 1 && measured.scrollWidth <= measured.clientWidth, JSON.stringify(measured));
  return measured;
}

async function inspectTrace(panel) {
  const measured = await panel.evaluate(node => {
    const bounds = node.getBoundingClientRect();
    const body = node.querySelector('.bot-trace-body');
    const stream = node.querySelector('.bot-trace-stream');
    const visible = selector => [...node.querySelectorAll(selector)].filter(item => item.checkVisibility());
    const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
    const rgba = color => {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      return [...ctx.getImageData(0, 0, 1, 1).data];
    };
    const luminance = pixel => pixel.slice(0, 3).reduce((sum, c, index) => {
      const v = c / 255;
      return sum + [0.2126, 0.7152, 0.0722][index] * (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    }, 0);
    const blend = (top, base) => top.slice(0, 3).map((channel, index) => channel * top[3] / 255 + base[index] * (1 - top[3] / 255));
    const contrast = selector => {
      const item = visible(selector)[0];
      const css = getComputedStyle(item);
      const fallback = rgba(css.getPropertyValue('--paper-raised').trim());
      let background = fallback;
      const ancestry = [];
      for (let parent = item; parent && parent !== document.body; parent = parent.parentElement) ancestry.unshift(parent);
      for (const parent of ancestry) background = blend(rgba(getComputedStyle(parent).backgroundColor), background);
      const a = luminance(blend(rgba(css.color), background)), b = luminance(background);
      return Number(((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)).toFixed(2));
    };
    return {
      width: bounds.width, height: bounds.height,
      headerHeight: node.querySelector('.bot-trace-header')?.getBoundingClientRect().height ?? null,
      cardHeadHeight: node.querySelector('.bot-trace-card-head')?.getBoundingClientRect().height ?? null,
      widths: [node, body, stream].map(element => ({ scrollWidth: element.scrollWidth, clientWidth: element.clientWidth })),
      rowHeights: visible('.bot-trace-row').map(el => el.getBoundingClientRect().height),
      contrast: { command: contrast('.bot-trace-target'), error: contrast('.bot-trace-error'), timing: contrast('.bot-trace-duration') },
    };
  });
  assert.ok(measured.widths.every(({ scrollWidth, clientWidth }) => scrollWidth <= clientWidth), JSON.stringify(measured));
  assert.ok(measured.rowHeights.every(height => height >= 32 && height <= 44), JSON.stringify(measured));
  if (measured.headerHeight === null) {
    assert.ok(measured.cardHeadHeight !== null && measured.cardHeadHeight < 40, JSON.stringify(measured));
  } else {
    assert.equal(measured.headerHeight, 48);
  }
  assert.ok(Object.values(measured.contrast).every(ratio => ratio >= 4.5), JSON.stringify(measured));
  return measured;
}
