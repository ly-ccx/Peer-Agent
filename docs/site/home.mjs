import { desktopScenarios, stories, t } from './copy.mjs';
import { androidApkUrl, iosSourceUrl } from './mobile-download.mjs';
import { currentLanguage, onLanguage } from './site.mjs';

let activeStage = 'desktop';
let activeScenario = 'decision';
let selectedStory = 0;

const stageTabs = [...document.querySelectorAll('[data-stage-tab]')];
const stagePanels = [...document.querySelectorAll('[data-stage-panel]')];
const scenarioButtons = [...document.querySelectorAll('[data-scenario]')];
const simBotButtons = [...document.querySelectorAll('[data-sim-bot]')];
const scenarioWrap = document.getElementById('stage-scenarios');

function pick(pair, lang) {
  return pair[lang === 'zh' ? 1 : 0];
}

function renderStage() {
  const lang = currentLanguage();
  stageTabs.forEach(tab => {
    const on = tab.dataset.stageTab === activeStage;
    tab.setAttribute('aria-selected', String(on));
    tab.tabIndex = on ? 0 : -1;
  });
  stagePanels.forEach(panel => {
    panel.hidden = panel.dataset.stagePanel !== activeStage;
  });
  if (scenarioWrap) scenarioWrap.hidden = activeStage !== 'desktop';

  const caption = document.getElementById('stage-caption');
  if (caption) {
    caption.textContent = t(activeStage === 'capture' ? 'stage.caption.capture' : 'stage.caption.interactive', lang);
  }

  renderScenario(lang);
}

function renderScenario(lang) {
  const sc = desktopScenarios[activeScenario];
  if (!sc) return;

  scenarioButtons.forEach(btn => {
    btn.setAttribute('aria-pressed', String(btn.dataset.scenario === activeScenario));
  });
  simBotButtons.forEach(btn => {
    btn.setAttribute('aria-selected', String(btn.dataset.simBot === sc.botId));
  });

  const setText = (id, text) => {
    const el = document.getElementById(id);
    if (el) el.textContent = text;
  };

  setText('sim-thread-title', pick(sc.title, lang));
  setText('sim-thread-sub', pick(sc.sub, lang));
  setText('sim-user-msg', pick(sc.user, lang));
  setText('sim-reply-body', pick(sc.reply, lang));
  setText('sim-card-title', pick(sc.cardTitle, lang));
  setText('sim-card-tag', pick(sc.focus, lang));
  setText('sim-card-detail', pick(sc.cardDetail, lang));
  setText('sim-composer-text', pick(sc.composer, lang));
  setText('sim-wp-focus-label', pick(sc.focus, lang));
  setText('sim-wp-focus-text', pick(sc.matter, lang));

  setText('sim-matter-name', pick(sc.matter, lang));
  setText('sim-matter-status', pick(sc.status, lang));
  setText('sim-delivery', `${pick(sc.focus, lang)} · ${pick(sc.matter, lang)}`);
  document.getElementById('sim-delivery').hidden = activeScenario !== 'verified';
  document.getElementById('sim-card-tag').hidden = activeScenario !== 'decision';

  const actionsEl = document.getElementById('sim-card-actions');
  if (actionsEl) {
    actionsEl.replaceChildren();
    actionsEl.hidden = sc.cardActions.length === 0;
    sc.cardActions.forEach((labelPair, index) => {
      const span = document.createElement('span');
      span.className = 'sim-btn-mini' + (index === 0 ? ' primary' : '');
      span.textContent = pick(labelPair, lang);
      actionsEl.appendChild(span);
    });
  }

  const agentsEl = document.getElementById('sim-wp-agents');
  if (agentsEl) {
    agentsEl.replaceChildren();
    sc.runs.forEach(([title, status]) => {
      const item = document.createElement('div');
      item.className = 'sim-task-item';
      const top = document.createElement('div');
      top.className = 'sim-task-top';
      const name = document.createElement('span');
      name.textContent = pick(title, lang);
      const st = document.createElement('span');
      st.className = 'cli-muted';
      st.textContent = pick(status, lang);
      top.append(name, st);
      item.appendChild(top);
      agentsEl.appendChild(item);
    });
  }

  const matEl = document.getElementById('sim-wp-materials');
  if (matEl) {
    matEl.replaceChildren();
    matEl.closest('.sim-wp-section').hidden = !sc.files.length;
    sc.files.forEach(file => {
      const row = document.createElement('div');
      row.className = 'sim-material-row';
      const name = document.createElement('span');
      name.textContent = file;
      const hint = document.createElement('span');
      hint.textContent = lang === 'zh' ? '预览' : 'Preview';
      row.append(name, hint);
      matEl.appendChild(row);
    });
  }
}

stageTabs.forEach((tab, index) => {
  tab.disabled = false;
  tab.addEventListener('click', () => {
    activeStage = tab.dataset.stageTab;
    renderStage();
  });
  tab.addEventListener('keydown', event => {
    let next;
    if (event.key === 'ArrowRight') next = (index + 1) % stageTabs.length;
    if (event.key === 'ArrowLeft') next = (index + stageTabs.length - 1) % stageTabs.length;
    if (next !== undefined) {
      event.preventDefault();
      activeStage = stageTabs[next].dataset.stageTab;
      renderStage();
      stageTabs[next].focus();
    }
  });
});

scenarioButtons.forEach(btn => {
  btn.disabled = false;
  btn.addEventListener('click', () => {
    activeScenario = btn.dataset.scenario;
    renderScenario(currentLanguage());
  });
});

simBotButtons.forEach(btn => {
  btn.disabled = false;
  btn.addEventListener('click', () => {
    const map = { 'peer-agent': 'decision', 'docs-site': 'review', 'research': 'verified' };
    activeScenario = map[btn.dataset.simBot] || 'decision';
    renderScenario(currentLanguage());
  });
});

/* ─── 5-Step Walkthrough ─── */
const storyButtons = [...document.querySelectorAll('[data-story]')];
const storyFields = { request: 'story-request', bot: 'story-bot', owner: 'story-owner' };

function renderStory() {
  const lang = currentLanguage();
  const row = stories[selectedStory];
  if (!row) return;
  document.getElementById('story-title').textContent = t(row.title, lang);
  document.getElementById('story-panel').setAttribute('aria-labelledby', 'step-' + selectedStory);
  document.getElementById('story-version').textContent = t('story.preview', lang);
  for (const [key, id] of Object.entries(storyFields)) {
    document.getElementById(id).textContent = pick(row[key], lang);
  }
  storyButtons.forEach((button, i) => {
    button.setAttribute('aria-selected', String(i === selectedStory));
    button.tabIndex = i === selectedStory ? 0 : -1;
  });

  const visual = document.getElementById('story-visual');
  if (visual && row.visual) {
    visual.replaceChildren();
    const head = document.createElement('div');
    head.className = 'sv-head';
    const tag = document.createElement('span');
    tag.textContent = pick(row.visual.tag, lang);
    const badge = document.createElement('span');
    badge.className = 'badge';
    badge.textContent = pick(row.visual.badge, lang);
    head.append(tag, badge);
    visual.appendChild(head);

    row.visual.rows.forEach(r => {
      const box = document.createElement('div');
      box.className = 'sv-row' + (r.tone ? ' ' + r.tone : '');
      const strong = document.createElement('strong');
      strong.textContent = pick(r.title, lang);
      const sub = document.createElement('span');
      sub.textContent = pick(r.sub, lang);
      box.append(strong, sub);
      visual.appendChild(box);
    });
  }
}

function selectStory(index, focus = false) {
  selectedStory = index;
  renderStory();
  if (focus) storyButtons[index].focus();
}

storyButtons.forEach((button, index) => {
  button.disabled = false;
  button.addEventListener('click', () => selectStory(index));
  button.addEventListener('keydown', event => {
    let next;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') next = (index + 1) % storyButtons.length;
    if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') next = (index + storyButtons.length - 1) % storyButtons.length;
    if (event.key === 'Home') next = 0;
    if (event.key === 'End') next = storyButtons.length - 1;
    if (next !== undefined) {
      event.preventDefault();
      selectStory(next, true);
    }
  });
});

/* ─── CLI Channel Switcher ─── */
document.querySelectorAll('[data-cli-channel]').forEach(button => {
  button.disabled = false;
  button.addEventListener('click', () => {
    const preview = button.dataset.cliChannel === 'rc';
    document.getElementById('cli-command').textContent = 'npm install -g @peer-agent/cli' + (preview ? '@rc' : '');
    document.querySelectorAll('[data-cli-channel]').forEach(other => other.setAttribute('aria-pressed', String(other === button)));
    document.getElementById('copy-status').textContent = '';
  });
});

onLanguage(() => {
  renderStage();
  renderStory();
});

async function applyMobileDownloads() {
  const android = document.getElementById('download-android');
  const ios = document.getElementById('download-ios-source');
  try {
    const response = await fetch('./changelog-data/manifest.json');
    if (!response.ok) return;
    const manifest = await response.json();
    if (android instanceof HTMLAnchorElement) android.href = androidApkUrl(manifest);
    if (ios instanceof HTMLAnchorElement) ios.href = iosSourceUrl(manifest);
  } catch {
    // The anchors already point at the releases index and the development branch.
  }
}

void applyMobileDownloads();
