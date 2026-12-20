import { detectFileKind, extension } from './fileTypes.ts';
const PACKAGED_DOCUMENT_EXTENSIONS = new Set(['pdf', 'docx', 'pptx', 'xlsx', 'doc', 'ppt', 'xls', 'odt', 'ods']);
export type DocumentAdapter = 'markdown' | 'json' | 'raster' | 'html' | 'source';
export function documentAdapter(path: string): DocumentAdapter {
  const kind = detectFileKind(path);
  if (kind === 'markdown') return 'markdown';
  if (kind === 'json') return 'json';
  if (kind === 'image') return 'raster';
  if (kind === 'html') return 'html';
  return 'source';
}
export function isPackagedDocument(path: string): boolean {
  return PACKAGED_DOCUMENT_EXTENSIONS.has(extension(path));
}
export function documentAdapterNotice(path: string, isZh: boolean): string | null {
  const ext = extension(path);
  if (ext === 'svg') return isZh ? '此文件按只读源码显示，不执行脚本或加载内嵌资源。'
    : 'Shown as read-only source. Scripts and embedded resources are not executed or loaded.';
  if (isPackagedDocument(path)) return isZh ? '此格式不能在这里预览正文。'
    : 'This format cannot be previewed here.';
  return null;
}
export function adapterModeUnavailable(path: string, mode: 'preview' | 'source' | 'diff'): boolean {
  const adapter = documentAdapter(path);
  return mode === 'preview' && adapter === 'source' || mode === 'source' && adapter === 'raster';
}
