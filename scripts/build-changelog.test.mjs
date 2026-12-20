import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import test from 'node:test';

const root = new URL('../', import.meta.url);
const readText = (path) => readFile(new URL(path, root), 'utf8');
const readJson = async (path) => JSON.parse(await readText(path));

test('v0.0.3 changelog data preserves release-note heading hierarchy', async () => {
  const entry = await readJson('docs/changelog-data/v0.0.3.json');
  const sectionTitles = entry.zh.map((section) => section.title);
  assert.deepEqual(sectionTitles, ['说明', '主要变化', '升级建议']);

  const highlights = entry.zh.find((section) => section.title === '主要变化');
  assert.deepEqual(
    highlights.subsections.map((subsection) => subsection.title),
    ['Agent 任务流', 'Workbench 与交互', '发布与文档'],
  );
  assert.equal(highlights.items.length, 0);
  assert.equal(
    highlights.subsections.some((subsection) =>
      subsection.items.some((item) => item.includes(`**${subsection.title}**`)),
    ),
    false,
  );

  const englishTitles = entry.en.map((section) => section.title);
  assert.deepEqual(englishTitles, ['Overview', 'Highlights', 'Upgrade']);
  assert.deepEqual(
    entry.en.find((section) => section.title === 'Highlights').subsections.map(({ title }) => title),
    ['Agent workflow', 'Workbench and interaction', 'Release and documentation'],
  );
});

test('legacy release notes without subheadings remain list sections', async () => {
  const entry = await readJson('docs/changelog-data/v0.0.4.json');
  assert(entry.zh.length > 0);
  assert(entry.zh.some((section) => section.items.length > 0));
  for (const section of entry.zh) assert.equal(section.subsections, undefined);
});

test('changelog data keeps stable releases separate from the beta channel', async () => {
  const manifest = await readJson('docs/changelog-data/manifest.json');
  const version = (await readText('VERSION')).trim();
  const candidateVersion = `v${version}`;
  const isPrerelease = /-(?:alpha|beta|rc)\.\d+$/.test(version);
  assert.deepEqual(Object.keys(manifest.channels).sort(), ['beta', 'stable']);
  if (isPrerelease) {
    assert.equal(manifest.latest.beta, candidateVersion);
    assert.equal(manifest.channels.beta[0].version, candidateVersion);
  } else {
    assert.equal(manifest.latest.stable, candidateVersion);
    assert.equal(manifest.channels.stable[0].version, candidateVersion);
    assert.equal(manifest.latest.beta, manifest.channels.beta[0]?.version ?? null);
  }
  assert.ok(manifest.channels.stable.every((entry) => entry.channel === 'stable'));
  assert.ok(manifest.channels.beta.every((entry) => entry.channel === 'beta'));
  assert.ok(manifest.channels.beta.some((entry) => entry.version === 'v0.1.0-beta.1'));
  assert.ok(manifest.channels.beta.some((entry) => entry.version === 'v0.0.5-beta.4'));
});

test('v0.1.0 GA release note is published on the stable channel and draft notes stay excluded', async () => {
  const gaNote = await readText('release-notes/v0.1.0.md');
  assert.doesNotMatch(gaNote, /^<!--\s*release-status:draft\s*-->$/m);
  const manifest = await readJson('docs/changelog-data/manifest.json');
  assert.equal(manifest.latest.stable, 'v0.1.0');
  assert.ok(manifest.channels.stable.some(entry => entry.version === 'v0.1.0'));
  const files = await readdir(new URL('docs/changelog-data', root));
  assert.ok(files.includes('v0.1.0.json'));
  const gaEntry = await readJson('docs/changelog-data/v0.1.0.json');
  assert.equal(gaEntry.channel, 'stable');
  assert.ok(gaEntry.zh.length > 0 && gaEntry.en.length > 0);

  const noteFiles = (await readdir(new URL('release-notes', root))).filter(name => name.endsWith('.md'));
  for (const name of noteFiles) {
    const content = await readText(`release-notes/${name}`);
    if (/^<!--\s*release-status:draft\s*-->$/m.test(content)) {
      const ver = name.slice(0, -3);
      assert.ok(!manifest.channels.stable.some(entry => entry.version === ver));
      assert.ok(!manifest.channels.beta.some(entry => entry.version === ver));
      assert.ok(!files.includes(`${ver}.json`));
    }
  }
});

test('prerelease notes are published on the beta channel', async () => {
  const beta = await readJson('docs/changelog-data/v0.1.0-beta.1.json');
  assert.equal(beta.channel, 'beta');
  assert.ok(beta.zh.some((section) => section.title === '已知限制'));
  assert.ok(beta.en.some((section) => section.title === 'Known limits'));
  const files = await readdir(new URL('docs/changelog-data', root));
  assert.ok(files.includes('v0.0.5-beta.4.json'));
});

test('web changelog renders original section titles and nested subsections', async () => {
  const html = await readText('docs/changelog.html');
  assert.match(html, /h3\.textContent = sec\.title \|\|/);
  assert.match(html, /\(sec\.subsections \|\| \[\]\)\.forEach/);
  assert.match(html, /h4\.textContent = subsection\.title/);
  assert.doesNotMatch(html, /h3\.textContent = \(LABELS\[state\.lang\]/);
  assert.match(html, /channel-beta/);
  assert.match(html, /预发布/);
  assert.match(html, /latest\.beta/);
});

test('changelog manifest carries a real generatedAt, never the epoch placeholder', async () => {
  const manifest = await readJson('docs/changelog-data/manifest.json');
  assert.notEqual(manifest.generatedAt, '1970-01-01T00:00:00.000Z');
  assert.ok(!Number.isNaN(Date.parse(manifest.generatedAt)), `generatedAt is not a valid timestamp: ${manifest.generatedAt}`);
});
