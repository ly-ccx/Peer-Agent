/** Memory of recent-file metadata probes. Repeat opens of the same workspace skip IPC. */

const TTL_MS = 30_000;
const MAX_PER_WORKSPACE = 32;

export interface RecentMetadataRecord {
  readonly ok: boolean;
  readonly resolvedPath?: string;
  readonly at: number;
}

const buckets = new Map<string, Map<string, RecentMetadataRecord>>();

export function retainRecentMetadataWorkspace(workspaceId: string) {
  for (const key of buckets.keys()) {
    if (key !== workspaceId) buckets.delete(key);
  }
}

export function readRecentMetadata(workspaceId: string, key: string, now = Date.now()): RecentMetadataRecord | null {
  const bucket = buckets.get(workspaceId);
  const row = bucket?.get(key);
  if (!bucket || !row) return null;
  if (now - row.at > TTL_MS) {
    bucket.delete(key);
    return null;
  }
  bucket.delete(key);
  bucket.set(key, row);
  return row;
}

export function writeRecentMetadata(workspaceId: string, key: string, value: Omit<RecentMetadataRecord, 'at'>, now = Date.now()) {
  let bucket = buckets.get(workspaceId);
  if (!bucket) {
    bucket = new Map();
    buckets.set(workspaceId, bucket);
  }
  bucket.delete(key);
  bucket.set(key, { ...value, at: now });
  while (bucket.size > MAX_PER_WORKSPACE) {
    const oldest = bucket.keys().next().value;
    if (oldest === undefined) break;
    bucket.delete(oldest);
  }
}

export function invalidateRecentMetadata(workspaceId: string, key?: string) {
  if (key === undefined) buckets.delete(workspaceId);
  else buckets.get(workspaceId)?.delete(key);
}

export async function mapLimited<T, R>(items: readonly T[], limit: number, run: (item: T) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let cursor = 0;
  const worker = async () => {
    while (cursor < items.length) {
      const index = cursor;
      cursor += 1;
      results[index] = await run(items[index]!);
    }
  };
  const workers = Math.min(Math.max(limit, 1), items.length);
  await Promise.all(Array.from({ length: workers }, () => worker()));
  return results;
}
