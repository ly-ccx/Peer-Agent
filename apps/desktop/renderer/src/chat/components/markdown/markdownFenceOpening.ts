export interface FenceOpening {
  readonly language?: string;
  readonly info?: string;
}

/** 围栏开行：语言记号后可以跟信息串，例如 ```html canvas。 */
export function parseFenceOpening(line: string): FenceOpening | null {
  const match = line.trim().match(/^```([^\n`]*)$/);
  if (!match) return null;
  const rest = (match[1] ?? '').trim();
  if (!rest) return {};
  const space = rest.search(/\s/);
  const language = space === -1 ? rest : rest.slice(0, space);
  const info = space === -1 ? undefined : rest.slice(space).trim() || undefined;
  if (!/^[A-Za-z0-9_+-]+$/.test(language)) return null;
  return info ? { language, info } : { language };
}
