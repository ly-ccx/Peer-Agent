export function getClipboardFiles(items: Iterable<Pick<DataTransferItem, 'kind' | 'getAsFile'>>): File[] {
  return Array.from(items)
    .filter((item) => item.kind === 'file')
    .map((item) => item.getAsFile())
    .filter((file): file is File => Boolean(file));
}
