import { BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import { scrollToBotMessage } from './bot-reply-details-checks.mjs';
import assert from 'node:assert/strict';
import path from 'node:path';
import { BOT_AVATAR_COLORS } from '@peer-agent/protocol';
import { resolveCatAvatarConfig, resolveCatTheme } from '../renderer/src/project-agent/botCatParts.ts';

/** Change the real isolated bot profile, then inspect production message paint. */
export async function checkBotMessageColors({ page, until, report, captureDirectory }) {
  const workspaceId = (await page.locator('.bot-row.is-open').getAttribute('id')).slice('bot-row-'.length);
  const originalRow = page.locator(`#bot-row-${workspaceId}`);
  const original = await page.evaluate(async workspaceId => ({
    avatar: (await window.peerAgent.projectAgentGet({ workspaceId })).item.profile.avatar,
    theme: document.documentElement.dataset.theme, palette: document.documentElement.dataset.palette,
    reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
  }), workspaceId);
  const { coat } = resolveCatAvatarConfig(original.avatar, workspaceId);
  const updateHead = head => page.evaluate(async ({ workspaceId, head }) => {
    const result = await window.peerAgent.projectAgentUpdateProfile({ workspaceId, avatarParts: { head } });
    return result.ok;
  }, { workspaceId, head });
  const reply = page.locator('#bot-msg-rc-message-9999');
  const changeColor = async color => {
    await page.getByRole('button', { name: '机器人设置', exact: true }).click();
    await page.getByRole('tab', { name: '通用', exact: true }).click();
    await page.getByRole('button', { name: '更换形象', exact: true }).click();
    const workshop = page.getByRole('dialog', { name: '小猫形象工坊' });
    const swatch = workshop.locator('.bot-avatar-color');
    const index = BOT_AVATAR_COLORS.indexOf(color);
    assert.ok(index >= 0);
    await swatch.nth(index).click();
    await until(() => page.evaluate(async id => (
      await window.peerAgent.projectAgentGet({ workspaceId: id })
    ).item.profile.avatar.color, workspaceId), value => value === color);
    await until(() => swatch.nth(index).getAttribute('aria-pressed'), value => value === 'true');
    await workshop.getByRole('button', { name: '完成', exact: true }).click();
    await workshop.waitFor({ state: 'detached' });
    await page.locator(BOT_DETAIL_CLOSE).click();
    await until(() => page.locator('.bot-convo').evaluate(node => node.style.getPropertyValue('--bot-message-accent')), value => value === resolveCatTheme(color).accent);
  };
  const cases = [];
  try {
    assert.equal(await updateHead('beret'), true);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    for (const color of BOT_AVATAR_COLORS) {
      const selection = resolveCatTheme(color);
      await changeColor(color);
      await scrollToBotMessage(page, reply);
      for (const palette of ['frost', 'catppuccin']) for (const theme of ['dark', 'light']) {
        await page.evaluate(async ({ palette, theme }) => {
          document.documentElement.dataset.palette = palette; document.documentElement.dataset.theme = theme;
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
          await Promise.all(document.getAnimations().filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity)
            .map(animation => animation.finished.catch(() => {})));
        }, { palette, theme });
        const sample = await reply.evaluate((node, theme) => {
          const bubble = node.querySelector('.bot-reply-body'), style = getComputedStyle(bubble);
          const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
          const ctx = canvas.getContext('2d', { willReadFrequently: true });
          const rgb = color => { ctx.fillStyle = color; ctx.fillRect(0, 0, 1, 1); return [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3); };
          const lum = color => rgb(color).map(x => x / 255).map(x => x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4)
            .reduce((total, x, i) => total + x * [0.2126, 0.7152, 0.0722][i], 0);
          const contrast = foreground => {
            const values = [lum(foreground), lum(style.backgroundColor)].sort((a, b) => b - a);
            return (values[0] + 0.05) / (values[1] + 0.05);
          };
          const user = document.querySelector('.bot-user-content');
          const body = bubble.getBoundingClientRect(), column = node.getBoundingClientRect();
          const pool = document.createElement('div');
          const convo = node.closest('.bot-convo');
          pool.style.backgroundColor = `color-mix(in srgb, var(--bot-message-accent) ${theme === 'dark' ? 22 : 16}%, var(--paper-hover))`;
          convo.append(pool);
          const expectedBackground = getComputedStyle(pool).backgroundColor;
          pool.remove();
          const avatar = node.closest('.bot-thread-row').querySelector('.bot-message-author .bot-avatar');
          return { accent: node.closest('.bot-convo').style.getPropertyValue('--bot-message-accent'),
            avatarBreed: avatar.dataset.avatarBreed,
            avatarBackground: getComputedStyle(avatar.querySelector('.bot-avatar-backdrop')).fill,
            accessoryAccent: getComputedStyle(avatar.querySelector('[data-avatar-head="beret"]')).fill,
            background: style.backgroundColor, expectedBackground, bodyColor: style.color,
            quoteColor: getComputedStyle(node.querySelector('.bot-reply-bar-excerpt')).color,
            secondaryColor: style.getPropertyValue('--bot-reply-secondary'), bodyContrast: contrast(style.color),
            quoteContrast: contrast(getComputedStyle(node.querySelector('.bot-reply-bar-excerpt')).color),
            userBackground: user ? rgb(getComputedStyle(user).backgroundColor) : null,
            neutralBackground: rgb(getComputedStyle(node).getPropertyValue('--paper-hover')),
            fits: body.left >= column.left && body.right <= column.right };
        }, theme);
        assert.equal(sample.accent, selection.accent);
        assert.equal(sample.background, sample.expectedBackground);
        const rgb = hex => `rgb(${hex.match(/[0-9a-f]{2}/gi).map(channel => parseInt(channel, 16)).join(', ')})`;
        assert.equal(sample.accessoryAccent, rgb(selection.accent));
        assert.equal(sample.avatarBreed, coat.id);
        const background = theme === 'dark' ? selection.bgDark : selection.bgLight;
        assert.equal(sample.avatarBackground, rgb(background));
        assert.ok(sample.bodyContrast >= 4.5 && sample.quoteContrast >= 4.5, JSON.stringify({ color, palette, theme, ...sample }));
        assert.ok(sample.fits);
        if (sample.userBackground) assert.deepEqual(sample.userBackground, sample.neutralBackground);
        cases.push({ color, palette, theme, ...sample });
        const names = { '#a884e5': 'purple', '#e774ad': 'pink', '#61b68c': 'green' };
        if (captureDirectory && palette === 'frost' && names[color]) {
          await reply.locator('..').screenshot({ animations: 'disabled', path: path.join(captureDirectory, `bot-message-${names[color]}-${theme}.png`) });
        }
      }
    }
    const firstColor = await page.locator('.bot-convo').evaluate(node => node.style.getPropertyValue('--bot-message-accent'));
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-001' }) }).click();
    await until(() => page.locator('.bot-main-title').innerText(), name => name === 'project-001');
    const switchedId = (await page.locator('.bot-row.is-open').getAttribute('id')).slice('bot-row-'.length);
    const switched = await page.locator('.bot-convo').evaluate(async (node, workspaceId) => ({
      accent: node.style.getPropertyValue('--bot-message-accent'),
      avatar: (await window.peerAgent.projectAgentGet({ workspaceId })).item.profile.avatar,
      breed: document.querySelector('.bot-main-head .bot-avatar').dataset.avatarBreed,
    }), switchedId);
    const expected = resolveCatAvatarConfig(switched.avatar, switchedId);
    assert.equal(switched.accent, expected.theme.accent);
    assert.equal(switched.breed, expected.coat.id);
    await originalRow.click();
    await until(() => page.locator('.bot-convo').evaluate(node => node.style.getPropertyValue('--bot-message-accent')), color => color === firstColor);
    report.botMessageColors = { cases, identitySwitch: true, savedColorApplied: true, accessoryColorApplied: true };
  } finally {
    if (!await originalRow.evaluate(node => node.classList.contains('is-open'))) await originalRow.click();
    await changeColor(original.avatar.color);
    assert.equal(await updateHead(original.avatar.head ?? 'none'), true);
    await page.getByRole('button', { name: '机器人设置', exact: true }).click();
    await page.getByRole('tab', { name: '通用', exact: true }).click();
    await page.locator(BOT_DETAIL_CLOSE).click();
    await page.evaluate(original => {
      for (const key of ['theme', 'palette']) if (original[key] === undefined) delete document.documentElement.dataset[key]; else document.documentElement.dataset[key] = original[key];
    }, original);
    await page.emulateMedia({ reducedMotion: original.reducedMotion ? 'reduce' : 'no-preference' });
  }
}
