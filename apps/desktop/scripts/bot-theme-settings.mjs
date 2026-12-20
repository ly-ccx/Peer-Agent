const themeLabels = {
  light: /^(浅色|Light)$/,
  dark: /^(深色|Dark)$/,
  system: /^(跟随系统|System)$/,
};

export function botThemeOption(page, mode) {
  return page.getByRole('radiogroup', { name: /^(主题模式|Theme mode)$/ })
    .getByRole('radio', { name: themeLabels[mode] });
}

export async function setBotTheme(page, mode) {
  await page.locator('.bot-settings-button').click();
  await botThemeOption(page, mode).click();
  await page.waitForFunction(expected => document.documentElement.dataset.theme === (
    expected === 'system' ? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light') : expected
  ), mode);
  await page.locator('.settings-nav-header button').click();
  await page.locator('.app-settings-page').waitFor({ state: 'detached' });
}
