import { highlightCode, loadHighlightLanguage, MAX_HIGHLIGHT_CHARS } from './codeHighlighter.ts';

interface HighlightRequest {
  readonly id: number;
  readonly code: string;
  readonly language: string;
}

interface HighlightResponse {
  readonly id: number;
  readonly html: string | null;
  readonly language: string | null;
}

const scope = globalThis as unknown as {
  onmessage: ((event: MessageEvent<HighlightRequest>) => void) | null;
  postMessage: (message: HighlightResponse) => void;
};

scope.onmessage = (event) => {
  const data = event.data;
  if (!data || typeof data.id !== 'number' || typeof data.code !== 'string') return;
  if (data.code.length > MAX_HIGHLIGHT_CHARS) {
    scope.postMessage({ id: data.id, html: null, language: null });
    return;
  }
  const language = typeof data.language === 'string' ? data.language : '';
  void loadHighlightLanguage(language).then(() => {
    const result = highlightCode(data.code, language);
    scope.postMessage({ id: data.id, html: result.html, language: result.language });
  }).catch(() => {
    scope.postMessage({ id: data.id, html: null, language: null });
  });
};
