import assert from 'node:assert/strict';

export function measureFrostPanel(panel) {
  return panel.evaluate(node => {
    const document = node.querySelector('.resource-document[data-active="true"]');
    const rail = node.querySelector('.resource-workspace-header');
    const controls = document.querySelector('.resource-document-header');
    const modes = document.querySelector('.resource-document-modes');
    const heading = document.querySelector('.workbench-document h1');
    const bullet = document.querySelector('.workbench-document ul > li');
    const gate = document.querySelector('.resource-preview-gate-card');
    const shield = gate?.querySelector('.resource-preview-gate-shield');
    const sourceGutter = document.querySelector('.source-gutter');
    const diffToolbar = document.querySelector('.resource-document-diff-toolbar');
    const bounds = element => element?.getBoundingClientRect();
    const rgb = element => element ? getComputedStyle(element).backgroundColor.match(/\d+/g).map(Number).slice(0, 3) : null;
    const marker = bullet ? getComputedStyle(bullet, '::before') : null;
    return {
      drawerWidth: bounds(node).width,
      l1Height: bounds(rail).height,
      l2Height: bounds(controls).height,
      segmentTrackHeight: bounds(modes).height,
      segmentButtonHeight: bounds(modes.querySelector('button')).height,
      fixedHeaderHeight: bounds(controls).bottom - bounds(rail).top,
      h1FontSize: heading ? getComputedStyle(heading).fontSize : null,
      h1FontWeight: heading ? getComputedStyle(heading).fontWeight : null,
      ulMarkerVisible: Boolean(marker && marker.content !== 'none' && marker.display !== 'none' && marker.visibility === 'visible'
        && parseFloat(marker.width) >= 4.5 && marker.backgroundColor !== 'rgba(0, 0, 0, 0)'),
      ulMarkerSize: marker?.width ?? null,
      backgrounds: { rail: rgb(rail), controls: rgb(controls), modes: rgb(modes), confirmCard: rgb(gate) },
      backgroundTransitions: [...rail.querySelectorAll('button, .resource-tab'), ...controls.querySelectorAll('button'), ...document.querySelectorAll('.resource-preview-gate-card button')]
        .filter(element => /(?:^|,\s*)(?:all|background(?:-color)?)(?:,|$)/.test(getComputedStyle(element).transitionProperty)).length,
      runningRefreshRotations: controls.getAnimations({ subtree: true }).filter(animation =>
        animation.animationName === 'motion-spin' && animation.playState === 'running').length,
      prefersReducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
      sourceGutterWidth: bounds(sourceGutter)?.width ?? null,
      diffToolbarHeight: bounds(diffToolbar)?.height ?? null,
      diffStats: document.querySelector('.resource-document-diff-stats')?.textContent ?? null,
      diffSigns: ['add', 'del'].map(kind => {
        const line = document.querySelector(`.diff-line--${kind} .diff-line-text`);
        return line ? getComputedStyle(line, '::before').content.replaceAll('"', '') : null;
      }),
      shieldWidth: bounds(shield)?.width ?? null,
      shieldHeight: bounds(shield)?.height ?? null,
      gateWidth: bounds(gate)?.width ?? null,
    };
  });
}

export function assertFrostTheme(metrics, theme) {
  for (const [layer, channels] of Object.entries(metrics.backgrounds)) {
    if (!channels) continue;
    assert.ok(channels.length === 3 && channels.every(value => theme === 'dark' ? value < 60 : value > 235),
      `${theme} ${layer} uses the expected RGB range: ${channels}`);
  }
  assert.equal(metrics.backgroundTransitions, 0);
}

export async function captureDocumentFrost({ page, reply, panel, activeDocument, theme, selectMode, shot, audit, commit }) {
  await theme('dark');
  await reply.locator('.bot-reply-context > button').first().press('Enter');
  const replyDetails = panel.locator('.bot-reply-details');
  const returnPill = panel.locator('.resource-return-detail');
  await replyDetails.waitFor();
  assert.equal(await panel.locator('.resource-detail-heading button').count(), 0, 'the root reply has no return arrow');
  const openEvidenceDocument = async () => {
    await replyDetails.locator('.bot-evidence-list button').first().click();
    const evidence = panel.locator('.bot-evidence-view');
    await evidence.getByText('本次交付', { exact: true }).click();
    await evidence.getByRole('button', { name: '打开当前文件', exact: true }).click();
    await activeDocument.getByRole('heading', { name: '抽屉导航验收记录', exact: true }).waitFor();
  };
  await openEvidenceDocument();
  assert.equal(await returnPill.textContent(), '返回依据');
  assert.equal(await returnPill.getAttribute('title'), '返回回复依据');
  const launcher = panel.getByRole('button', { name: '新标签页', exact: true });
  await launcher.click();
  await panel.getByRole('tab', { name: '新标签页', exact: true }).waitFor();
  assert.equal(await returnPill.count(), 0, 'launcher does not inherit an evidence return');
  await panel.getByRole('tab', { name: '验收记录.md', exact: true }).click();
  await returnPill.click();
  await replyDetails.waitFor();
  assert.equal(await panel.locator('.resource-detail-heading button').count(), 0, 'return consumes the evidence trail');
  await openEvidenceDocument();

  const pathButton = activeDocument.locator('.resource-document-crumb');
  await pathButton.click();
  await activeDocument.getByRole('button', { name: '复制路径', exact: true }).waitFor();
  await pathButton.click();
  const history = activeDocument.locator('.resource-document-history-popover summary');
  await history.click();
  const historyPanel = activeDocument.locator('.resource-document-history-panel');
  await historyPanel.getByRole('textbox', { name: '完整提交 SHA' }).fill(commit);
  assert.equal(await historyPanel.getByRole('button', { name: '打开历史版本' }).isEnabled(), true);
  const popover = await historyPanel.boundingBox(), drawer = await panel.boundingBox();
  assert.ok(popover.x >= drawer.x && popover.x + popover.width <= drawer.x + drawer.width && popover.y + popover.height <= drawer.y + drawer.height);
  await historyPanel.getByRole('textbox').press('Escape');
  await historyPanel.waitFor({ state: 'hidden' });
  await activeDocument.locator('.workbench-document h1').click();

  const captureMarkdown = async (mode, filename) => {
    const metrics = await measureFrostPanel(panel);
    assertFrostTheme(metrics, mode);
    assert.ok(Math.abs(metrics.drawerWidth - 420) <= 1, `420px drawer: ${metrics.drawerWidth}`);
    assert.ok(Math.abs(metrics.l1Height - 38) <= 2);
    assert.ok(Math.abs(metrics.l2Height - 40) <= 2);
    assert.ok(metrics.fixedHeaderHeight <= 82);
    assert.equal(metrics.segmentTrackHeight, 26);
    assert.equal(metrics.segmentButtonHeight, 20);
    assert.equal(await returnPill.textContent(), '返回依据');
    assert.equal(metrics.h1FontSize, '20px');
    assert.equal(metrics.h1FontWeight, '600');
    assert.equal(metrics.ulMarkerVisible, true);
    assert.equal(metrics.runningRefreshRotations, 0);
    assert.equal(await activeDocument.locator('.resource-document-delivery-disclosure').evaluate(node => node.getBoundingClientRect().height), 0);
    await shot(filename);
    return metrics;
  };
  audit.darkMarkdown = await captureMarkdown('dark', '01-dark-md-preview.png');
  await theme('light');
  audit.lightMarkdown = await captureMarkdown('light', '02-light-md-preview.png');
  await theme('dark');

  await selectMode('源码');
  await activeDocument.getByRole('button', { name: '交付依据', exact: true }).click();
  await activeDocument.getByRole('region', { name: '关联交付记录', exact: true }).getByText('验收记录.md', { exact: true }).waitFor();
  await activeDocument.locator('.source-gutter').first().waitFor();
  audit.darkSourceDelivery = await measureFrostPanel(panel);
  assert.equal(audit.darkSourceDelivery.sourceGutterWidth, 38);
  await shot('03-dark-md-source-and-delivery.png');
  await activeDocument.getByRole('button', { name: '交付依据', exact: true }).click();
  await selectMode('Diff');
  await activeDocument.locator('.diff-line--add').first().waitFor();
  await activeDocument.locator('.diff-line--del').first().waitFor();
  audit.darkDiff = await measureFrostPanel(panel);
  assert.equal(audit.darkDiff.diffToolbarHeight, 34);
  assert.equal(audit.darkDiff.diffStats, '+2−1');
  assert.deepEqual(audit.darkDiff.diffSigns, ['+', '−']);
  await shot('04-dark-md-diff.png');

  const measureBusyRefresh = () => activeDocument.evaluate(node => new Promise((resolve, reject) => {
    const body = node.querySelector('.resource-document-body');
    const button = node.querySelector('.resource-document-actions > button:last-child');
    const observer = new MutationObserver(() => {
      if (body.getAttribute('aria-busy') !== 'true') return;
      clearTimeout(timeout);
      observer.disconnect();
      resolve({
        busy: true,
        prefersReducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
        runningRefreshRotations: button.getAnimations({ subtree: true }).filter(animation =>
          animation.animationName === 'motion-spin' && animation.playState === 'running').length,
      });
    });
    const timeout = setTimeout(() => {
      observer.disconnect();
      reject(new Error('Refresh did not enter its busy state'));
    }, 5000);
    observer.observe(body, { attributes: true, attributeFilter: ['aria-busy'] });
    button.click();
  }));
  audit.busyRefresh = await measureBusyRefresh();
  assert.equal(audit.busyRefresh.runningRefreshRotations, 1);
  await activeDocument.locator('.resource-document-body[aria-busy="false"]').waitFor();
  await page.emulateMedia({ reducedMotion: 'reduce' });
  audit.reducedMotion = await measureBusyRefresh();
  assert.equal(audit.reducedMotion.prefersReducedMotion, true);
  assert.equal(audit.reducedMotion.runningRefreshRotations, 0);
  await page.emulateMedia({ reducedMotion: 'no-preference' });
}
