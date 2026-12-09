import { memo, useContext } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ConfirmProvider } from '../renderer/src/app/components/ConfirmProvider';
import { DocumentPreviewContext } from '../renderer/src/chat/components/markdown/DocumentPreviewContext';
import { MarkdownMessage } from '../renderer/src/chat/components/markdown/MarkdownMessage';
import { BotDocumentPreview } from '../renderer/src/project-agent/conversation/BotDocumentPreview';
import { BotResourceButton, BotResourceLayout } from '../renderer/src/workbench/ResourceWorkspaceContext';
import { WorkbenchProvider } from '../renderer/src/workbench/WorkbenchContext';
import '../renderer/src/styles/tokens.css';
import '../renderer/src/styles/motion.css';
import '../renderer/src/styles/workbench.css';
import '../renderer/src/workbench/resource-workspace.css';

const i18n = createI18n('zh-CN');
const owner = { workspaceId: 'ws', conversationId: 'conv', path: '/tmp/ws' };
const messages = Array.from({ length: 80 }, (_, index) => ({
  id: `m-${index}`,
  body: [
    `## 记录 ${index}`,
    '',
    `查看 [说明](https://example.com/notes/${index}) 和 \`/tmp/ws/note-${index % 12}.md\`。`,
    '',
    '| 项 | 值 |',
    '| --- | --- |',
    `| ${index} | ready |`,
    '',
    '```ts',
    `export const value${index} = ${index};`,
    '```',
    '',
  ].join('\n'),
}));

const InlineProbe = memo(function InlineProbe() {
  useContext(DocumentPreviewContext);
  window.__inlineMarkdownRenders += 1;
  return null;
});

function Transcript() {
  window.__transcriptRenders += 1;
  return <BotDocumentPreview workspaceId={owner.workspaceId} i18n={i18n}>
    {messages.map((message) => <article key={message.id}>
      <InlineProbe />
      <MarkdownMessage content={message.body} />
    </article>)}
  </BotDocumentPreview>;
}

function App() {
  return <ConfirmProvider>
    <WorkbenchProvider conversationId={owner.conversationId} isPageActive resourceMode>
      <BotResourceLayout owner={owner} active isZh>
        <div style={{ display: 'flex', width: '100%', height: '100%' }}>
          <Transcript />
          <BotResourceButton isZh />
        </div>
      </BotResourceLayout>
    </WorkbenchProvider>
  </ConfirmProvider>;
}

const root = document.getElementById('root');
if (!root) throw new Error('missing root');
createRoot(root).render(<App />);
