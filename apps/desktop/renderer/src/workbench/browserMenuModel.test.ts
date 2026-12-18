import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  BROWSER_MENU_P0_ENABLED_IDS,
  buildBrowserOverflowMenu,
} from './browserMenuModel.ts';

describe('buildBrowserOverflowMenu', () => {
  it('omits retired Chrome Cookie session import and password manager entries', () => {
    const en = buildBrowserOverflowMenu(false);
    const zh = buildBrowserOverflowMenu(true);
    const enActions = en.filter((i) => i.kind === 'action');
    const zhActions = zh.filter((i) => i.kind === 'action');

    assert.equal(enActions.some((i) => /import|password/i.test(i.id)), false);
    assert.equal(enActions.some((i) => /import site session|password manager/i.test(i.label)), false);
    assert.equal(zhActions.some((i) => /导入站点会话|密码管理/.test(i.label)), false);
  });

  it('enables only active P0 actions (screenshot and clear_site_data)', () => {
    const items = buildBrowserOverflowMenu(false).filter((i) => i.kind === 'action');
    assert.deepEqual([...BROWSER_MENU_P0_ENABLED_IDS].sort(), ['clear_site_data', 'screenshot']);
    for (const item of items) {
      if (BROWSER_MENU_P0_ENABLED_IDS.has(item.id)) {
        assert.equal(item.enabled, true, item.id);
      } else {
        assert.equal(item.enabled, false, item.id);
      }
    }
  });
});
