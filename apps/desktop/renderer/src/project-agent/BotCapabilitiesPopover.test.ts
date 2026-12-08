import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement, type ReactNode } from 'react';
import * as react from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotCapabilitiesState, BotMountedMcpItem, BotMountedSkillItem } from './state/useBotCapabilities.ts';

function PeerIcon({ name, size }: { name: string; size?: number }) {
  return createElement('svg', { className: 'peer-icon', 'data-icon': name, width: size ?? 16, height: size ?? 16 });
}

function loadPopover() {
  const compiled = ts.transpileModule(readFileSync(new URL('./BotCapabilitiesPopover.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports: { BotCapabilitiesPopoverView?: (props: {
    mode: 'bot' | 'inherited';
    botName: string;
    capabilities: BotCapabilitiesState;
    i18n: I18nRuntime;
    popoverId: string;
    onManage?: () => void;
    onRetry: () => void;
  }) => ReactNode } = {};
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return react;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === '../ui/icons') return { PeerIcon };
      if (id.endsWith('.css')) return {};
      throw new Error(`Unexpected import ${id}`);
    },
  });
  assert.equal(typeof exports.BotCapabilitiesPopoverView, 'function');
  return exports.BotCapabilitiesPopoverView!;
}

const View = loadPopover();

function runtime(locale: 'zh-CN' | 'en-US'): I18nRuntime {
  const zh = locale === 'zh-CN';
  const dict: Record<string, string> = {
    'projectAgent.capabilities.title': zh ? '已配置的能力' : 'Mounted Capabilities',
    'projectAgent.capabilities.inheritedTitle': zh ? '继承自「{bot}」' : 'Inherited from "{bot}"',
    'projectAgent.capabilities.loading': zh ? '正在读取能力列表…' : 'Loading capabilities…',
    'projectAgent.capabilities.badge.unhealthy': zh ? '连接异常' : 'Unhealthy',
    'projectAgent.capabilities.badge.untrusted': zh ? '未信任' : 'Untrusted',
  };
  return {
    locale,
    t: (key, values) => {
      let text = dict[key] ?? key;
      for (const [name, value] of Object.entries(values ?? {})) text = text.replaceAll(`{${name}}`, String(value));
      return text;
    },
    localize: (fallback) => fallback,
    capabilityName: () => '',
    capabilityDescription: () => '',
  };
}

function skill(skillId: string, name: string): BotMountedSkillItem {
  return {
    skillId, name, description: '', scope: 'global', defaultEnabled: true, effectiveEnabled: true, overridden: false,
  };
}

function mcp(id: string, name: string, patch: Partial<BotMountedMcpItem> = {}): BotMountedMcpItem {
  return {
    id, name, description: '', transport: 'stdio', toolsCount: 2, visibleToolsCount: 2, tools: [],
    healthStatus: 'ready', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false,
    ...patch,
  };
}

function state(patch: Partial<BotCapabilitiesState> = {}): BotCapabilitiesState {
  return {
    loading: false,
    saving: false,
    error: '',
    skills: [],
    mcps: [],
    builtins: [],
    mountedSkillCount: 0,
    mountedMcpCount: 0,
    mountedMcpToolCount: 0,
    mountedTotalCount: 0,
    hasOverrides: false,
    refresh: async () => {},
    toggleSkill: async () => {},
    toggleMcp: async () => {},
    resetOverrides: async () => {},
    ...patch,
  };
}

function render(props: Partial<Parameters<typeof View>[0]> = {}) {
  return renderToStaticMarkup(createElement(View, {
    mode: 'bot',
    botName: 'Peer',
    capabilities: state(),
    i18n: runtime('zh-CN'),
    popoverId: 'cap-popover',
    onManage: () => {},
    onRetry: () => {},
    ...props,
  }));
}

test('empty capabilities use a quiet explanation instead of a bare zero count', () => {
  const html = render();
  assert.match(html, /bot-cap-quiet-title/);
  assert.match(html, /暂未挂载自定义技能或 MCP 服务/);
  assert.match(html, /当前仅使用内置基础能力，可在机器人设置中按需启用技能与外部服务。/);
  assert.doesNotMatch(html, /0 项技能/);
  assert.doesNotMatch(html, /<p>/);
  assert.match(html, /bot-cap-foot-btn/);
  assert.match(html, /data-icon="chevronRight"/);
  assert.doesNotMatch(html, /arrowRight/);
  const english = render({ i18n: runtime('en-US') });
  assert.match(english, /No custom skills or MCP services mounted/);
  assert.match(english, /Using built-in capabilities only\. Enable skills or MCP servers in bot settings\./);
});

test('mounted capabilities show a count strip, warnings, and the first four names', () => {
  const html = render({
    capabilities: state({
      mountedSkillCount: 3,
      mountedMcpCount: 2,
      mountedMcpToolCount: 7,
      mountedTotalCount: 5,
      skills: [skill('review', '代码审阅'), skill('search', '文献检索'), skill('release', '发布前检查清单与变更说明归档')],
      mcps: [
        mcp('github', 'GitHub'),
        mcp('files', '本地文件'),
        mcp('lab', '实验服务', { trusted: false, healthStatus: 'failed' }),
      ],
    }),
  });
  assert.match(html, /bot-cap-stat-value">3</);
  assert.match(html, /bot-cap-stat-value">2</);
  assert.match(html, /bot-cap-stat-value">7</);
  assert.match(html, />技能</);
  assert.match(html, />MCP 服务</);
  assert.match(html, />工具</);
  assert.match(html, /data-icon="warning"/);
  assert.match(html, /实验服务/);
  assert.match(html, /未信任/);
  assert.match(html, /代码审阅/);
  assert.match(html, /文献检索/);
  assert.match(html, /发布前检查清单与变更说明归档/);
  assert.match(html, /GitHub/);
  assert.doesNotMatch(html, /本地文件/);
  assert.match(html, /还有 1 项…/);
  assert.equal(html.match(/bot-cap-preview-item/g)?.length, 4);
});

test('errors, loading, and inherited sessions stay on the quiet sheet', () => {
  const failed = render({ capabilities: state({ error: 'READ_FAILED' }) });
  assert.match(failed, /role="alert"/);
  assert.match(failed, /能力暂不可读/);
  assert.match(failed, /bot-cap-retry/);
  assert.doesNotMatch(failed, /bot-cap-quiet/);

  const loading = render({ capabilities: state({ loading: true }), i18n: runtime('en-US') });
  assert.match(loading, /role="status"/);
  assert.match(loading, /Loading capabilities…/);

  const inherited = render({ mode: 'inherited', botName: '研究助手' });
  assert.match(inherited, /bot-cap-popover-source/);
  assert.match(inherited, /继承自 研究助手/);
});

test('capabilities popover css keeps the frost sheet borderless at the footer', () => {
  const css = readFileSync(new URL('./styles/bot-capabilities.css', import.meta.url), 'utf8');
  assert.match(css, /\.bot-cap-popover\s*\{[^}]*width:\s*288px;/);
  assert.match(css, /\.bot-cap-popover-head\s*\{[^}]*border:\s*0;/);
  assert.match(css, /\.bot-cap-popover-head strong\s*\{[^}]*font-size:\s*12\.5px;/);
  assert.match(css, /\.bot-cap-popover-foot\s*\{[^}]*border:\s*0;/);
  assert.match(css, /\.bot-cap-foot-btn\s*\{[^}]*border:\s*0;/);
  assert.match(css, /\.bot-cap-foot-btn\s*\{[^}]*background:\s*transparent;/);
  assert.doesNotMatch(css, /\.bot-cap-foot-btn\s*\{[^}]*border:\s*1px/);
  assert.match(css, /outline:\s*var\(--ui-focus-width\)\s*solid\s*var\(--ui-focus-color\)/);
  assert.match(css, /@media \(prefers-reduced-motion:\s*reduce\)/);
  assert.doesNotMatch(css, /#[0-9a-fA-F]{3,8}/);
  assert.doesNotMatch(css, /content:\s*['"][^'"]*[▾▸→←✓×⚠]/);
});
