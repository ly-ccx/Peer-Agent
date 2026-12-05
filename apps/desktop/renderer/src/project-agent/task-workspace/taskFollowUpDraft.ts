import { useSyncExternalStore } from 'react';

const drafts = new Map<string, string>();
const subscribers = new Set<() => void>();
const subscribe = (listener: () => void) => {
  subscribers.add(listener);
  return () => { subscribers.delete(listener); };
};

export function useTaskFollowUpDraft(key: string) {
  const read = () => drafts.get(key) ?? '';
  const text = useSyncExternalStore(subscribe, read, read);
  function edit(value: string) {
    if (value) drafts.set(key, value);
    else drafts.delete(key);
    subscribers.forEach(listener => listener());
  }
  return { text, edit, clearSubmitted(submitted: string) { if (read() === submitted) edit(''); } };
}
