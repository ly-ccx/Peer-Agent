import assert from 'node:assert/strict';

async function expandedGeometry(page) {
  return page.locator('.bot-shell').evaluate(shell => {
    const rect = selector => shell.querySelector(selector).getBoundingClientRect();
    const center = box => (box.left + box.right) / 2;
    const row = rect('.bot-row.is-open');
    const main = rect('.bot-main');
    const handle = rect('.bot-column-resizer');
    const left = shell.getBoundingClientRect().left;
    const midpoint = (left + main.left) / 2;
    const roster = shell.querySelector('.ws-roster');
    return {
      leftGap: row.left - left,
      rightGap: main.left - row.right,
      avatarOffset: center(rect('.ws-pins[data-single="true"] .ws-pin .bot-avatar')) - midpoint,
      pinsOffset: center(rect('.ws-pins')) - midpoint,
      footerOffset: center(rect('.bot-column-footer')) - midpoint,
      toolbarOffset: center(rect('.bot-sidebar-utilbar')) - midpoint,
      handleOffset: center(handle) - (row.right + main.left) / 2,
      scrollbarInset: rect('.ws-roster').width - roster.clientWidth,
    };
  });
}

function assertSymmetry(geometry) {
  const { leftGap, rightGap, ...offsets } = geometry;
  assert.ok(Math.abs(leftGap - rightGap) <= 1, `row gutters: ${leftGap}px / ${rightGap}px`);
  assert.ok(Math.abs(leftGap - 10) <= 1 && Math.abs(rightGap - 10) <= 1, 'row gutters are 10 CSS px');
  for (const [label, offset] of Object.entries(offsets)) {
    assert.ok(Math.abs(offset) <= 1, `${label}: ${offset} CSS px`);
  }
}

export async function checkBotSidebarGeometry(page) {
  const column = page.locator('.bot-column');
  const roster = column.locator('.ws-roster');
  const rail = page.locator('.bot-collapsed-chrome-bar');
  const collapse = column.locator('.bot-sidebar-utilbar > button');
  const expand = rail.locator(':scope > button');
  await column.locator('.bot-row.is-open').waitFor();
  await column.locator('.ws-pins[data-single="true"] .ws-pin .bot-avatar').waitFor();
  const expanded = await expandedGeometry(page);
  assertSymmetry(expanded);

  // Shorten just the scrollport so the same roster exercises overflow at either viewport.
  const previousScroll = await roster.evaluate(node => node.scrollTop);
  const shortRoster = await page.addStyleTag({ content: '.ws-roster { max-height: 180px; }' });
  let overflowing;
  try {
    await roster.evaluate(node => { node.scrollTop = 0; });
    assert.ok(await roster.evaluate(node => node.scrollHeight > node.clientHeight), 'fixture roster overflows');
    overflowing = await expandedGeometry(page);
    assertSymmetry(overflowing);
    const { x, y, width, height } = await roster.boundingBox();
    await page.mouse.move(x + width / 2, y + height - 10);
    await page.mouse.wheel(0, 90);
    await page.waitForFunction(() => document.querySelector('.ws-roster').scrollTop > 0);
  } finally {
    await shortRoster.evaluate(node => node.remove());
    await roster.evaluate((node, top) => { node.scrollTop = top; }, previousScroll);
  }

  const handle = column.getByRole('separator');
  const originalWidth = Number(await handle.getAttribute('aria-valuenow'));
  const maxWidth = Number(await handle.getAttribute('aria-valuemax'));
  const delta = originalWidth + 16 <= maxWidth ? 16 : -16;
  const { x, y, width, height } = await handle.boundingBox();
  const handleX = x + width / 2;
  const handleY = y + height / 2;
  await page.mouse.move(handleX, handleY);
  await page.mouse.down();
  try {
    assert.equal(await handle.getAttribute('data-active'), 'true', 'glass seam accepts pointer resize');
    await page.mouse.move(handleX + delta, handleY);
    await page.waitForFunction(width => Number(document.querySelector('.bot-column-resizer').getAttribute('aria-valuenow')) === width, originalWidth + delta);
    await page.keyboard.press('Escape');
  } finally {
    await page.mouse.up();
  }
  assert.equal(await handle.getAttribute('data-active'), null);
  assert.equal(Number(await handle.getAttribute('aria-valuenow')), originalWidth, 'Escape restores sidebar width');
  await page.mouse.move(handleX, handleY);

  await collapse.click();
  await rail.waitFor();
  await page.waitForFunction(() => document.querySelector('.bot-column').getBoundingClientRect().width === 0);
  // Column width can reach zero while the rail is still translating into place.
  await rail.evaluate(node => Promise.all(node.getAnimations().map(animation => animation.finished)));
  const collapsed = await page.locator('.bot-shell').evaluate(shell => {
    const outer = shell.getBoundingClientRect();
    const rail = shell.querySelector('.bot-collapsed-chrome-bar');
    const bar = rail.getBoundingClientRect();
    const main = shell.querySelector('.bot-main').getBoundingClientRect();
    return {
      rail: [bar.left - outer.left, outer.right - bar.right, bar.top - outer.top, bar.height],
      panelInsets: [main.top - outer.top, main.left - outer.left, outer.right - main.right, outer.bottom - main.bottom],
      buttons: Array.from(rail.querySelectorAll('button'), button => {
        const { width, height, top } = button.getBoundingClientRect();
        return [width, height, top - bar.top + height / 2];
      }),
      columnInert: shell.querySelector('.bot-column').inert,
    };
  });
  assert.deepEqual(collapsed.rail, [0, 0, 0, 38]);
  assert.deepEqual(collapsed.panelInsets, [38, 8, 8, 8]);
  const buttonCenter = process.platform === 'darwin' ? 22 : 19;
  assert.equal(collapsed.buttons.length, 5);
  for (const [width, height, center] of collapsed.buttons) {
    assert.deepEqual([width, height], [28, 28]);
    assert.ok(Math.abs(center - buttonCenter) <= 0.5, `collapsed tool center ${center}, expected ${buttonCenter}`);
  }
  assert.equal(collapsed.columnInert, true);

  await expand.click();
  await page.waitForFunction(width => document.querySelector('.bot-column').getBoundingClientRect().width === width, originalWidth);
  assertSymmetry(await expandedGeometry(page));
  return { expanded, overflowing, collapsed, resizeCancelled: true };
}
