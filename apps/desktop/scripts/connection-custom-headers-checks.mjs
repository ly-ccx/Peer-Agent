import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import http from 'node:http';
import path from 'node:path';

/**
 * Connection-level custom headers in the real settings renderer, preload IPC, store and request path.
 *
 * Runs inside the isolated smoke home: credentials live in the fixture vault and the only provider
 * requests go to a loopback server started here. The fixture connection is restored before leaving.
 */
export async function checkConnectionCustomHeaders(context) {
  try {
    await run(context);
  } catch (error) {
    // A dirty settings form arms beforeunload; discard it so the smoke can still close the app and report.
    await discardOpenForms(context.page).catch(() => {});
    throw error;
  }
}

async function discardOpenForms(page) {
  const openForms = [
    { form: page.getByRole('dialog', { name: '获取模型列表', exact: true }), cancel: '取消' },
    { form: page.getByRole('dialog', { name: /^连接 / }), cancel: '取消' },
    { form: page.getByRole('dialog', { name: '添加模型连接', exact: true }), cancel: '关闭' },
  ];
  for (const { form, cancel } of openForms) {
    if (!(await form.isVisible().catch(() => false))) continue;
    await discardForm(page, form, cancel);
  }
  const serviceCatalog = page.getByRole('dialog', { name: '添加提供商', exact: true });
  if (await serviceCatalog.isVisible().catch(() => false)) {
    await page.locator('.provider-catalog-modal').getByRole('button', { name: '关闭', exact: true }).click();
    await serviceCatalog.waitFor({ state: 'hidden' });
  }
  const editor = page.locator('.provider-connection-editor');
  if (await editor.isVisible()) {
    await page.getByRole('tab', { name: /^模型/ }).click();
    const leave = page.getByRole('dialog', { name: '还有未保存的修改', exact: true });
    if (await leave.isVisible()) await leave.getByRole('button', { name: '舍弃修改', exact: true }).click();
  }
}

// Cancel a settings form and confirm the in-app "unsaved changes" prompt when it has one.
async function discardForm(page, form, cancel) {
  await form.getByRole('button', { name: cancel, exact: true }).click();
  const leave = page.getByRole('dialog', { name: '还有未保存的修改', exact: true });
  await leave.waitFor({ state: 'visible', timeout: 5000 }).catch(() => {});
  if (await leave.isVisible()) {
    await leave.getByRole('button', { name: '舍弃修改', exact: true }).click();
  }
  await form.waitFor({ state: 'hidden' });
}

// WCAG contrast of the hint against what is actually painted behind it, ancestors composited.
const HINT_CONTRAST = (node) => {
  const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
  const context = canvas.getContext('2d');
  const over = (color, backdrop) => {
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = backdrop; context.fillRect(0, 0, 1, 1);
    context.fillStyle = color; context.fillRect(0, 0, 1, 1);
    const pixel = context.getImageData(0, 0, 1, 1).data;
    return `rgb(${pixel[0]}, ${pixel[1]}, ${pixel[2]})`;
  };
  const ancestors = []; for (let el = node; el; el = el.parentElement) ancestors.unshift(el);
  let background = 'rgb(255, 255, 255)';
  for (const el of ancestors) background = over(getComputedStyle(el).backgroundColor, background);
  const luminance = (rgb) => rgb.match(/\d+/g).slice(0, 3).map(Number).map((value) => {
    value /= 255; return value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  }).reduce((sum, value, index) => sum + value * [0.2126, 0.7152, 0.0722][index], 0);
  const [high, low] = [luminance(over(getComputedStyle(node).color, background)), luminance(background)].sort((a, b) => b - a);
  return Math.round(((high + 0.05) / (low + 0.05)) * 100) / 100;
};

// Scroll the dialog body to its end and report whether the last hint clears the footer with the header still in place.
const SCROLLED_END = (dialog) => {
  const body = dialog.querySelector('.llm-modal-body');
  body.scrollTop = body.scrollHeight;
  const hint = dialog.querySelector('textarea[aria-label="自定义 Header"]').closest('label').querySelector('.llm-field-hint');
  const hintBottom = hint.getBoundingClientRect().bottom;
  const footerTop = dialog.querySelector('.llm-modal-footer').getBoundingClientRect().top;
  return {
    gap: Math.round(footerTop - hintBottom),
    // A body that cannot scroll makes focus scroll the whole panel instead, pushing the header out of view.
    headerInset: Math.round(dialog.querySelector('.llm-modal-header').getBoundingClientRect().top - dialog.getBoundingClientRect().top),
    scrolled: body.scrollTop > 0,
  };
};

async function run({ page, until, report, captureDirectory, providersFile }) {
  const channel = 'RC synthetic channel';
  const headerValue = 'rc-tenant-header-value';
  const headerLine = `X-Tenant-Token: ${headerValue}`;
  const readChannels = () => JSON.parse(readFileSync(providersFile, 'utf8')).channels;
  const readChannel = () => readChannels().find((item) => item.name === channel) || {};
  // Clearing persists an empty object on the channel record; report that as "no headers".
  const readChannelHeaders = () => {
    const headers = readChannel().customHeaders;
    return headers && Object.keys(headers).length ? headers : null;
  };
  const channelCount = readChannels().length;

  // A gateway that lists one model and, when it rejects a chat request, echoes the tenant token and the key.
  const requests = [];
  const server = http.createServer((request, response) => {
    requests.push({ method: request.method, url: request.url, headers: request.headers });
    if (request.method === 'GET') {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ object: 'list', data: [{ id: 'rc-local-model', object: 'model' }] }));
      return;
    }
    const key = String(request.headers.authorization || '').replace(/^Bearer /, '');
    response.writeHead(403, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      error: { message: `tenant token ${request.headers['x-tenant-token']} rejected for key ${key}`, type: 'tenant_rejected' },
    }));
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const baseUrl = `http://127.0.0.1:${server.address().port}/v1`;
  const echoedError = 'HTTP 403: {"error":{"message":"tenant token [redacted] rejected for key [redacted]","type":"tenant_rejected"}}';
  try {
    await runChecks({ page, until, report, captureDirectory, channel, headerValue, headerLine, baseUrl, requests, echoedError, readChannels, readChannel, readChannelHeaders, channelCount });
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
}

async function runChecks({ page, until, report, captureDirectory, channel, headerValue, headerLine, baseUrl, requests, echoedError, readChannels, readChannel, readChannelHeaders, channelCount }) {
  // The preceding check leaves the provider page; return to it before touching connections.
  await page.locator('.settings-nav').getByRole('button', { name: '模型提供商', exact: true }).click();

  const headersField = (scope) => scope.getByLabel('自定义 Header', { exact: true });
  // The hint is the field's description: reach it through aria-describedby, never through a fixed id.
  const hintContrast = async (scope) => {
    const hintId = await headersField(scope).getAttribute('aria-describedby');
    return page.locator(`[id="${hintId}"]`).evaluate(HINT_CONTRAST);
  };
  // Measure in both appearances with transitions parked, then restore the user's appearance.
  const inThemes = async (measure) => {
    const previous = await page.evaluate(() => document.documentElement.dataset.theme);
    const parked = await page.addStyleTag({ content: '* { transition: none !important; }' });
    const results = {};
    try {
      for (const theme of ['light', 'dark']) {
        await page.evaluate((value) => { document.documentElement.dataset.theme = value; }, theme);
        results[theme] = await measure(theme);
      }
    } finally {
      await page.evaluate((value) => { document.documentElement.dataset.theme = value; }, previous);
      await parked.evaluate((node) => node.remove());
    }
    return results;
  };
  const contrast = {};
  const shot = (scope, name) => scope.screenshot({ animations: 'disabled', path: path.join(captureDirectory, name) });

  // ── Edit connection: save, real request, reject a protected header, then restore ──
  const group = page.locator('.provider-detail');
  await page.locator('.provider-directory-row').filter({ hasText: channel }).click();
  const leaveEditor = async () => {
    await group.getByRole('tab', { name: /^模型/ }).click();
    await group.locator('.provider-connection-editor').waitFor({ state: 'hidden' });
  };
  const openEdit = async () => {
    await group.getByRole('button', { name: `管理 ${channel}`, exact: true }).click();
    await page.getByRole('menuitem', { name: '编辑连接设置', exact: true }).click();
    const dialog = group.locator('.provider-connection-editor');
    await dialog.waitFor();
    return dialog;
  };
  const save = async (dialog) => {
    await dialog.getByRole('button', { name: '保存', exact: true }).click();
    await dialog.getByRole('status').filter({ hasText: '已保存' }).waitFor();
    await leaveEditor();
  };

  let dialog = await openEdit();
  assert.equal(await headersField(dialog).inputValue(), '', 'existing connection shows its current (empty) headers');
  const originalBaseUrl = await dialog.getByLabel('Base URL', { exact: true }).inputValue();
  await headersField(dialog).fill(headerLine);
  contrast.editDialog = await inThemes(async (theme) => {
    const ratio = await hintContrast(dialog);
    await shot(dialog, `connection-custom-headers-edit-${theme}.png`);
    return ratio;
  });
  assert.ok(Math.min(...Object.values(contrast.editDialog)) >= 4.5, `edit dialog hint contrast ${JSON.stringify(contrast.editDialog)}`);
  const viewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  await page.setViewportSize({ width: 760, height: 780 });
  const narrowFits = await headersField(dialog).evaluate((node) => {
    const label = node.closest('label');
    const box = label.getBoundingClientRect();
    return label.scrollWidth <= label.clientWidth && box.left >= 0 && box.right <= innerWidth;
  });
  assert.equal(narrowFits, true, 'custom header field fits a narrow window');
  await shot(dialog, 'connection-custom-headers-edit-narrow.png');
  // The full settings pane scrolls to expose the final field and save action.
  await page.setViewportSize({ width: 760, height: 520 });
  const saveAction = dialog.getByRole('button', { name: '保存', exact: true });
  await saveAction.scrollIntoViewIfNeeded();
  const editShort = await saveAction.evaluate(button => {
    const viewport = button.closest('.settings-content');
    const bounds = button.getBoundingClientRect();
    return { scrolled: viewport.scrollTop > 0, visible: bounds.bottom <= Math.min(innerHeight, viewport.getBoundingClientRect().bottom) };
  });
  assert.ok(editShort.visible && editShort.scrolled, `editor save action stays reachable in a short window: ${JSON.stringify(editShort)}`);
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'connection-custom-headers-edit-short.png') });
  await page.setViewportSize(viewport);
  // Point the connection at the loopback gateway so the real test request can be observed.
  await dialog.getByLabel('Base URL', { exact: true }).fill(baseUrl);
  await save(dialog);
  assert.deepEqual(await until(() => readChannelHeaders(), (value) => value !== null), { 'X-Tenant-Token': headerValue });

  dialog = await openEdit();
  assert.equal(await headersField(dialog).inputValue(), headerLine, 'saved headers reopen for editing');
  await leaveEditor();

  // "Test" goes through the saved credential, the merged channel headers and the real fetch path.
  const firstModel = group.locator('.llm-configured-model-row').first();
  await firstModel.getByRole('button', { name: /更多操作/ }).click();
  await page.getByRole('menuitem', { name: '测试连通性', exact: true }).click();
  await until(() => requests.filter((request) => request.method === 'POST').length, (count) => count >= 1, 30000);
  for (const request of requests.filter((entry) => entry.method === 'POST')) {
    assert.equal(request.url, '/v1/chat/completions');
    assert.equal(request.headers['x-tenant-token'], headerValue, 'chat test request carries the saved custom header');
    assert.equal(request.headers.authorization, 'Bearer rc-fixture-only-not-a-real-key', 'auth header is still managed by the channel');
  }
  // The gateway echoed the header value and the API key; neither may reach the result, the page or the stored diagnostic.
  const diagnostic = await until(() => readChannel().lastDiagnostic, (value) => Boolean(value));
  assert.equal(diagnostic.sanitizedDetail, echoedError);
  assert.equal(diagnostic.stages.find((stage) => stage.id === 'min_inference').title, echoedError);
  assert.equal(JSON.stringify(diagnostic).includes(headerValue), false);
  assert.equal(JSON.stringify(diagnostic).includes('rc-fixture-only-not-a-real-key'), false);
  assert.equal(await page.evaluate((value) => document.body.innerText.includes(value), headerValue), false, 'page never shows the raw header value');
  const result = firstModel.locator('.provider-test-feedback');
  await result.getByText('诊断详情', { exact: true }).click();
  assert.ok((await result.innerText()).includes('[redacted]'), 'test result shows the redacted gateway error');
  report.checks.push('saved custom headers are sent by the real connection test and redacted from its error');

  dialog = await openEdit();
  await headersField(dialog).fill('Authorization: Bearer x');
  await dialog.getByRole('button', { name: '保存', exact: true }).click();
  await until(() => dialog.getByRole('alert').textContent(), (text) => text.includes('authorization 这项请求头由连接设置管理'));
  assert.equal(await dialog.isVisible(), true, 'a protected header keeps the dialog open with the typed value');
  assert.deepEqual(await readChannelHeaders(), { 'X-Tenant-Token': headerValue }, 'a protected header is not saved');
  await shot(dialog, 'connection-custom-headers-protected.png');
  await headersField(dialog).fill(headerLine);
  await leaveEditor();

  dialog = await openEdit();
  await headersField(dialog).fill('');
  await dialog.getByLabel('Base URL', { exact: true }).fill(originalBaseUrl);
  await save(dialog);
  assert.equal(await until(() => readChannelHeaders(), (value) => value === null), null);
  assert.equal(await until(() => readChannel().baseUrl, (value) => value === originalBaseUrl), originalBaseUrl);
  report.checks.push('edit connection saves, reopens, rejects and clears custom headers');

  // ── New connection from the catalog: custom headers live in the collapsed advanced settings ──
  await page.locator('.llm-page-heading').getByRole('button', { name: '添加提供商', exact: true }).click();
  const catalog = page.getByRole('dialog', { name: '添加提供商', exact: true });
  await catalog.waitFor();
  await catalog.locator('.llm-service-catalog-search input').fill('zz-no-such-service');
  await catalog.getByRole('button', { name: '添加自定义兼容服务', exact: true }).click();
  const connect = page.getByRole('dialog', { name: /^连接 / });
  await connect.waitFor();
  const toggle = connect.locator('.llm-advanced-toggle');
  const panel = connect.locator('.llm-advanced-panel');
  assert.equal(await toggle.getAttribute('aria-expanded'), 'false', 'advanced settings start collapsed');
  // Collapsed content stays out of keyboard order and of programmatic focus.
  await connect.getByLabel('API Key', { exact: true }).focus();
  await page.keyboard.press('Tab');
  const landed = await page.evaluate(() => {
    const active = document.activeElement;
    return { insidePanel: Boolean(active?.closest('.llm-advanced-panel')), className: String(active?.className ?? '') };
  });
  assert.equal(landed.insidePanel, false, `Tab from API Key must skip the collapsed panel, landed on ${landed.className}`);
  assert.equal(await panel.getAttribute('inert'), '', 'collapsed panel is inert');
  assert.equal(
    await panel.locator('input').first().evaluate((node) => { node.focus(); return document.activeElement === node; }),
    false,
    'collapsed panel content ignores focus()',
  );
  // Continuing after collapsing the panel: an error about a field inside it reopens the panel and keeps the input.
  const primary = connect.locator('.llm-modal-footer button.is-primary');
  const connectError = connect.getByRole('alert');
  const collapseAndContinue = async (expected) => {
    await toggle.click();
    await until(() => toggle.getAttribute('aria-expanded'), (value) => value === 'false');
    await primary.click();
    const text = await until(() => connectError.textContent(), (value) => value.includes(expected), 5000);
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true', `an error about a field inside the panel expands it: ${text}`);
  };
  await toggle.click();
  await until(() => toggle.getAttribute('aria-expanded'), (value) => value === 'true');
  const connectHeaders = headersField(connect);
  await connectHeaders.waitFor();
  assert.equal(await connectHeaders.inputValue(), '', 'a new connection starts without custom headers');
  await connect.getByLabel('API Key', { exact: true }).fill('rc-not-a-real-key');
  await connectHeaders.fill('Authorization: Bearer x');
  await collapseAndContinue('authorization 这项请求头由连接设置管理');
  await connectHeaders.waitFor();
  assert.equal(await connectHeaders.inputValue(), 'Authorization: Bearer x', 'the rejected header stays for editing');
  await shot(connect, 'connection-custom-headers-connect-opened-by-error.png');
  await connect.getByLabel('Base URL', { exact: true }).fill('');
  await collapseAndContinue('base_url_required');
  await connect.getByLabel('Base URL', { exact: true }).fill(baseUrl);
  await connectHeaders.fill(headerLine);
  contrast.advancedPanel = await inThemes(async (theme) => {
    const ratio = await hintContrast(connect);
    await shot(connect, `connection-custom-headers-connect-${theme}.png`);
    return ratio;
  });
  assert.ok(Math.min(...Object.values(contrast.advancedPanel)) >= 4.5, `advanced panel hint contrast ${JSON.stringify(contrast.advancedPanel)}`);
  // The model catalog request is the first real request of a new connection; it must carry the header.
  await connect.getByLabel('API Key', { exact: true }).fill('rc-not-a-real-key');
  await primary.click();
  await until(() => requests.filter((request) => request.url === '/v1/models').length, (count) => count >= 1, 30000);
  const catalogRequest = requests.find((request) => request.url === '/v1/models');
  assert.equal(catalogRequest.headers['x-tenant-token'], headerValue, 'catalog request carries the custom header');
  assert.equal(catalogRequest.headers.authorization, 'Bearer rc-not-a-real-key');
  // The loopback catalog answer is what the user sees next.
  const modelCatalog = page.getByRole('dialog', { name: '获取模型列表', exact: true });
  await modelCatalog.getByText('rc-local-model', { exact: true }).first().waitFor({ timeout: 30000 });
  // Leave before choosing a model: cancelling returns to the form, and nothing may be persisted.
  await discardForm(page, modelCatalog, '取消');
  await connect.waitFor();
  await discardForm(page, connect, '取消');
  await page.locator('.provider-catalog-modal').getByRole('button', { name: '关闭', exact: true }).click();
  await catalog.waitFor({ state: 'hidden' });
  assert.equal(readChannels().length, channelCount, 'abandoned connection is not persisted');
  assert.equal(readChannel().baseUrl, originalBaseUrl, 'the fixture connection is untouched');
  report.connectionCustomHeaders = { hintContrast: contrast, scroll: { editShort } };
  report.checks.push('new connection from the catalog opens advanced settings for an error inside them and sends custom headers with the model catalog request');

  // ── Manual model connection: a new connection offers the header and sends it on test ──
  await page.locator('.llm-page-heading').getByRole('button', { name: '添加提供商', exact: true }).click();
  await catalog.getByRole('button', { name: '手动添加模型', exact: true }).click();
  const manual = page.getByRole('dialog', { name: '添加模型连接', exact: true });
  await manual.waitFor();
  await manual.getByRole('radio', { name: '自定义兼容接口', exact: true }).click();
  await manual.getByLabel('服务地址', { exact: true }).fill(baseUrl);
  await manual.getByLabel(/API Key/).fill('rc-not-a-real-key');
  await manual.getByLabel(/模型名称/).fill('rc-local-model');
  const manualAdvanced = manual.getByRole('button', { name: /兼容性与成本参数/ });
  assert.equal(await manualAdvanced.getAttribute('aria-expanded'), 'false');
  await manualAdvanced.click();
  await headersField(manual).waitFor();
  const modelRequestCount = () => requests.filter((request) => request.url === '/v1/models').length;
  const beforeTest = modelRequestCount();
  await headersField(manual).fill(headerLine);
  await shot(manual, 'connection-custom-headers-manual.png');
  // The field is last in a long scrolling section: scrolled to the end, its hint must clear the footer.
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'connection-custom-headers-manual-viewport.png') });
  // The field is last in a long scrolling form: scrolled to the end, its hint must clear the footer.
  const manualEnd = await manual.evaluate(SCROLLED_END);
  assert.ok(manualEnd.gap >= 0 && manualEnd.headerInset >= 0 && manualEnd.scrolled, `the last field's hint must be readable above the footer: ${JSON.stringify(manualEnd)}`);
  report.connectionCustomHeaders.scroll.manualEnd = manualEnd;
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'connection-custom-headers-manual-scrolled.png') });
  await manual.getByRole('button', { name: '测试连接', exact: true }).click();
  await until(() => modelRequestCount(), (count) => count >= beforeTest + 1, 30000);
  assert.equal(requests.filter((request) => request.url === '/v1/models').at(-1).headers['x-tenant-token'], headerValue, 'manual connection test carries the custom header');
  await until(() => manual.getByRole('status').textContent(), (text) => text.includes('已连接到模型目录'), 30000);
  // Leave without saving: nothing about this connection may be persisted.
  await discardForm(page, manual, '关闭');
  assert.equal(readChannels().length, channelCount, 'abandoned connections are not persisted');
  report.checks.push('manual model connection offers custom headers and sends them on test');

  // ── Add a model to an existing connection: headers are connection-level and not offered ──
  await catalog.getByRole('button', { name: '关闭', exact: true }).click();
  await group.getByRole('button', { name: '手动添加', exact: true }).click();
  const addModel = page.getByRole('dialog', { name: '添加模型连接', exact: true });
  await addModel.waitFor();
  assert.ok((await addModel.innerText()).includes('使用已保存的凭证'), 'the form targets the existing connection');
  await addModel.getByRole('button', { name: /兼容性与成本参数/ }).click();
  await addModel.getByLabel('上下文窗口', { exact: true }).waitFor();
  assert.equal(await headersField(addModel).count(), 0, 'adding a model to a connection does not offer custom headers');
  await shot(addModel, 'connection-custom-headers-add-model.png');
  await addModel.getByRole('button', { name: '关闭', exact: true }).click();
  await addModel.waitFor({ state: 'hidden' });
  report.checks.push('adding a model to a connection does not offer connection-level custom headers');

  // Leave the page as the preceding check left it.
  await page.locator('.settings-nav').getByRole('button', { name: '通用', exact: true }).click();
}
