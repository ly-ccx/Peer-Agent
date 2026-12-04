import assert from 'node:assert/strict';
import path from 'node:path';

/** Source labels, saved facts and missing content through the real read-evidence IPC. */
export async function checkBotEvidence({ page, until, report, captureDirectory, context }) {
  const viewport = page.viewportSize() ?? await page.evaluate(()=>({width:innerWidth,height:innerHeight}));
  const theme = await page.locator('html').getAttribute('data-theme');
  const list = context.locator('.bot-evidence-list');
  const resizeEvidence = async (size, appearance) => {
    await page.setViewportSize(size);
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
    await page.waitForFunction(() => {
      const layout = document.querySelector('.bot-resource-layout');
      return layout?.dataset.resourceMeasuredWidth === String(layout?.clientWidth);
    });
    const returnToResource = page.getByRole('button', { name: '返回资源', exact: true }).and(page.locator('.resource-switcher'));
    if (await returnToResource.isVisible()) await returnToResource.click();
  };
  await until(() => list.locator('strong').nth(1).textContent(), value => value === '查看工作会话');
  assert.equal(await list.locator('li').count(),20);
  assert.match(await list.innerText(), /读取文件[\s\S]*10月7日/);
  const layouts = [];
  for (const width of [1280, 760]) for (const appearance of ['dark', 'light']) {
    await resizeEvidence({ width, height: 820 }, appearance);
    await list.waitFor();
    const layout = await list.evaluate(node => {
      const rows = [...node.querySelectorAll('button')].slice(0, 2);
      const [first, second] = rows.map(row => row.getBoundingClientRect());
      const [icon, copy, arrow] = [...rows[0].children].map(child => child.getBoundingClientRect());
      return { height: first.height, gap: second.top - first.bottom,
        horizontal: icon.right <= copy.left && copy.right <= arrow.left,
        centered: Math.abs(icon.top + icon.height / 2 - first.top - first.height / 2) < 1
          && Math.abs(arrow.top + arrow.height / 2 - first.top - first.height / 2) < 1,
        fits: node.scrollWidth <= node.clientWidth + 1, scrollable: node.scrollHeight > node.clientHeight };
    });
    assert.ok(layout.height >= 48 && layout.height <= 56, `evidence rows stay compact at ${width}px (${appearance}): ${JSON.stringify(layout)}`);
    assert.ok(layout.gap >= 8, 'evidence cards have visible separation');
    assert.ok(layout.horizontal && layout.centered && layout.fits && layout.scrollable, 'evidence row geometry');
    layouts.push({ width, appearance, ...layout });
  }
  await resizeEvidence(viewport, theme);
  await page.locator('.bot-drawer-body').screenshot({animations:'disabled',path:path.join(captureDirectory,'evidence-list-dark.png')});
  const view = page.locator('.bot-evidence-view');
  const back = page.getByRole('button',{name:'返回回复详情',exact:true});
  const open = async index => {
    await list.locator('button').nth(index).click();
    await view.waitFor();
    await view.locator('.bot-evidence-content, .bot-evidence-empty, .bot-command-output').first().waitFor();
    assert.equal(await view.locator('details[open]').count(),0);
    assert.doesNotMatch(await view.innerText(), /tool-result:\/\/|NOT_FOUND|BODY_NOT_SAVED/);
  };
  const restore = async () => {
    await back.click(); await context.waitFor({state:'visible'});
    try { await until(()=>context.evaluate(node=>node.contains(document.activeElement)),Boolean); } catch (error) {
      report.evidenceReturnFocus = await context.evaluate(node => ({ active: document.activeElement?.outerHTML?.slice(0, 700), controls: [...node.querySelectorAll('button, summary')].slice(0, 8).map(item => ({ text: item.textContent?.slice(0, 80), rects: item.getClientRects().length, hidden: item.closest('[hidden],[inert],[aria-hidden="true"]')?.className })), layout: document.querySelector('.bot-resource-layout')?.dataset }));
      throw error;
    }
  };
  await open(0);
  assert.equal(await view.getAttribute('data-availability'),'available');
  assert.match(await view.locator('.bot-evidence-content').innerText(), /README.md[\s\S]*验证结果/);
  await page.locator('.bot-drawer-body').screenshot({animations:'disabled',path:path.join(captureDirectory,'evidence-file-dark.png')});
  await restore(); await open(1);
  assert.match(await view.innerText(), /当时保存[\s\S]*只读熟悉 Peer-Agent[\s\S]*执行受阻/);
  await page.locator('.bot-drawer-body').screenshot({animations:'disabled',path:path.join(captureDirectory,'evidence-history-dark.png')});
  await restore(); await open(2);
  assert.equal(await view.getAttribute('data-availability'),'metadata_only');
  assert.match(await view.innerText(), /保留了来源，未保存详细内容[\s\S]*无法用于核对结论[\s\S]*返回回复详情/);
  await page.locator('.bot-drawer-body').screenshot({animations:'disabled',path:path.join(captureDirectory,'evidence-missing-dark.png')});
  await resizeEvidence({ width: 760, height: 820 }, 'light');
  await view.waitFor();
  await until(()=>page.locator('html').getAttribute('data-theme'),value=>value==='light');
  const fits=await view.evaluate(node=>node.scrollWidth<=node.clientWidth+1);
  assert.equal(fits,true);
  await page.screenshot({animations:'disabled',path:path.join(captureDirectory,'evidence-missing-760-light.png')});
  await resizeEvidence(viewport, theme);
  await until(()=>page.locator('html').getAttribute('data-theme'),value=>value===theme);
  await restore(); await open(3);
  assert.equal(await view.getAttribute('data-availability'),'not_found');
  assert.match(await view.innerText(),/这条来源记录未找到/);
  await restore(); await open(4);
  assert.equal(await view.locator('.bot-command-output[data-stream="stdout"] pre').innerText(),'回归通过：5 项检查完成。');
  await view.locator('summary').click();
  // Opening the native disclosure precedes its content-visibility commit.
  assert.match(await until(()=>view.innerText(),text=>/rc-evidence-4/.test(text)),/rc-evidence-4/);
  await restore();
  report.evidenceSources={namedSources:true,savedFile:true,exactHistory:true,missingBodyExplained:true,
    unknownRefDistinct:true,diagnosticsCollapsed:true,commandReadable:true,narrowFits:fits,layouts};
}
