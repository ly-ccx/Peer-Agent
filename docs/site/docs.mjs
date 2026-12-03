import { docsCopy } from './docs-copy.mjs';
import { referenceCopy } from './reference-copy.mjs';
import { registerCopy, onLanguage } from './site.mjs';

const english = new Map([...document.querySelectorAll('[data-ref-key]')].map(el => [el.dataset.refKey, el.innerHTML]));
const decisionKeys = document.querySelector('[data-i18n="docs.cli.key.choose"]')?.previousElementSibling;
if (decisionKeys) decisionKeys.textContent = '1–5 · Ctrl+R';
const matterComposer = document.querySelector('[data-i18n="docs.cli.key.comment"]')?.previousElementSibling;
if (matterComposer) matterComposer.textContent = 'Enter · Ctrl+N';
const commands = document.querySelector('#cli-shell + pre code');
if (commands) commands.textContent = [
  'peer matter list --json',
  'peer matter show "#12" --json',
  'peer matter send "#12" --text "Keep the public API unchanged."',
  'peer group list --json',
  'peer page list --kind canvas --json',
  'peer routine list --json',
  'peer vault summary --json',
  'peer skills save-from-prompt --help',
].join('\n');
registerCopy(docsCopy);
onLanguage(lang => {
  document.title = (lang === 'zh' ? 'Peer 使用文档' : 'Peer documentation');
  document.querySelectorAll('[data-ref-key]').forEach(el => {
    const key = el.dataset.refKey;
    // Both dictionaries are bundled project copy; external content never enters this path.
    el.innerHTML = referenceCopy[lang]?.[key] ?? english.get(key) ?? el.innerHTML;
  });
});
document.querySelectorAll('[data-page-link]').forEach(link => {
  link.href = '#' + link.dataset.pageLink;
});
