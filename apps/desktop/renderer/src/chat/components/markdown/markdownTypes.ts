export interface MarkdownParagraphBlock {
  readonly type: 'paragraph';
  readonly content: string;
}

export interface MarkdownHeadingBlock {
  readonly type: 'heading';
  readonly depth: 1 | 2 | 3 | 4 | 5 | 6;
  readonly content: string;
}

export interface MarkdownListBlock {
  readonly type: 'list';
  readonly ordered: boolean;
  readonly start?: number;
  readonly items: readonly string[];
}

export interface MarkdownCodeBlock {
  readonly type: 'code';
  readonly language?: string;
  /** 围栏信息串，例如 ```html canvas 里的 canvas。 */
  readonly info?: string;
  readonly content: string;
  /** 围栏已经遇到闭合行。流式未闭合时为 false，此时不得挂载预览。 */
  readonly closed: boolean;
}

export interface MarkdownCanvasFileBlock {
  readonly type: 'canvas_file';
  readonly file: string;
  readonly title?: string;
  readonly height: 'auto' | number;
}

export interface MarkdownMathBlock {
  readonly type: 'math_block';
  readonly content: string;
  readonly closed: boolean;
}

export interface MarkdownQuoteBlock {
  readonly type: 'quote';
  readonly content: string;
}

export interface MarkdownRuleBlock {
  readonly type: 'rule';
}

export interface MarkdownTableBlock {
  readonly type: 'table';
  readonly headers: readonly string[];
  readonly rows: readonly (readonly string[])[];
}

export type MarkdownBlock =
  | MarkdownParagraphBlock
  | MarkdownHeadingBlock
  | MarkdownListBlock
  | MarkdownCodeBlock
  | MarkdownCanvasFileBlock
  | MarkdownMathBlock
  | MarkdownQuoteBlock
  | MarkdownTableBlock
  | MarkdownRuleBlock;
