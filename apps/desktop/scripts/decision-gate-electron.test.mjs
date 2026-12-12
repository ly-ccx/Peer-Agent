import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'dark';
document.documentElement.dataset.palette = 'frost';
const question = { questionId: 'scope', prompt: '请选择验收范围', options: [
  { id: 'both', label: '双主题复测', recommended: true }, { id: 'single', label: '仅当前主题' },
] };
const openGate = {
  workspaceId: 'demo', matterId: 'review', gateId: 'scope', version: 1, expectedMatterVersion: 1,
  status: 'open', contextMd: '**背景**　已完成启动与历史翻页验证。请确认验收范围和下一步处理方式。',
  questions: params.get('view') === 'multi'
    ? [question, { ...question, questionId: 'notes', prompt: '补充说明' }] : [question],
};
const matter = {
  matterId: 'review', title: '桌面端回归验收', number: 421, status: 'running', lifecycleState: 'executing',
  revision: 1, briefRevision: 1, runCount: 1, latestSeq: 1, origin: {kind: 'explicit_user'},
  doneMeans: [{ id: 'screens', text: '每项结果均有复现步骤及截图。', status: 'open' }],
  deliveryHistory: [], openGate,
};
const noop = () => {};
const read = { value: { matter, activities: [], runs: [] }, messages: [], reload: noop };
window.matter = matter;
createRoot(document.getElementById('root')).render(
  <div style={{ height: '100vh', display: 'flex' }}>
    <MatterDetailView workspaceId="demo" matterId="review" read={read} i18n={createI18n('zh-CN')}
      isZh botName="Peer" workIndex={{byId:new Map(),groups:[],total:0}} onRun={noop} onEvidence={noop} />
  </div>
);
`;

function installGate() {
  window.answers = [];
  window.peerAgent = {
    onProjectAgentChanged: () => () => {},
    onProjectAgentConversationChanged: () => () => {},
    projectAgentListApprovals: async () => ({ ok: true, directCards: [] }),
    onProjectMatterChanged: () => () => {},
    projectMatter: async request => {
      const matter = window.matter;
      if (request.method === 'get') return { ok: true, matter };
      if (request.method !== 'answer_gate') return { ok: false };
      window.answers.push(request);
      if (request.expectedVersion === 1 && location.search.includes('conflict')) {
        matter.openGate = { ...matter.openGate, version: 2 };
        return { ok: false, code: 'VERSION_CONFLICT' };
      }
      return { ok: true, gate: { ...matter.openGate, status: 'answered', answers: request.answers } };
    },
  };
}

test('Matter decision Enter shares the submit lock and preserves IME, multiline and conflict drafts', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { page, open } = await openCraftFixture(t, fixture, installGate, { focusable: false });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const answers = () => page.evaluate(() => window.answers);
  const gate = page.locator('.decision-gate-card');
  const edit = async index => {
    const question = gate.locator('.decision-gate-question').nth(index);
    await question.locator('.decision-gate-link').click();
    return question.locator('textarea');
  };
  await open('conflict', 'dark');
  const fold = page.locator('.matter-card-fold summary').first();
  await page.keyboard.press('Tab');
  await fold.focus();
  assert.deepEqual(await fold.evaluate(summary => [
    summary.matches(':focus-visible'), getComputedStyle(summary).outlineStyle,
    getComputedStyle(summary.querySelector('.matter-fold-label')).outlineStyle,
  ]), [true, 'none', 'solid']);
  const input = await edit(0);
  await input.press('Enter');
  await input.fill('保留草稿');
  await input.press('Shift+Enter');
  await page.keyboard.insertText('  第二行。');
  const draft = '保留草稿\n  第二行。';
  assert.equal(await input.inputValue(), draft);
  for (const flags of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { metaKey: true }, { ctrlKey: true }]) {
    await input.dispatchEvent('keydown', { key: 'Enter', ...flags });
  }
  assert.deepEqual(await answers(), []);
  await input.press('Enter');
  await gate.locator('[role=alert]').waitFor();
  assert.equal(await input.inputValue(), draft);
  await input.press('Enter');
  assert.equal((await answers()).length, 1);
  await gate.locator('[role=alert] button').click();
  assert.equal(await input.inputValue(), draft);
  await input.press('Enter');
  await page.locator('[data-gate-id][data-status=answered]').waitFor();
  assert.deepEqual((await answers()).map(a => [a.expectedVersion, a.answers[0].text]), [[1, draft], [2, draft]]);

  await open('multi', 'light');
  const first = await edit(0);
  await first.fill('双主题');
  await first.press('Enter');
  assert.deepEqual(await answers(), []);
  assert.equal(await first.inputValue(), '双主题');
  const second = await edit(1);
  await second.fill('留存截图');
  await second.press('Enter');
  await page.locator('[data-gate-id][data-status=answered]').waitFor();
  assert.deepEqual((await answers()).map(a => a.answers.map(answer => answer.text)), [['双主题', '留存截图']]);
  assert.deepEqual(errors, []);
});
