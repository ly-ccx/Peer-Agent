const legacyHandoff = /^Continue from the stored Matter files\.\s*(\{[\s\S]*)$/;

/** Project the old handoff envelope without changing the stored conversation. */
export function projectStoredMatterAssignment(content: string, description: string): string {
  const envelope = legacyHandoff.exec(content)?.[1];
  if (!envelope) return content;
  try {
    const value: unknown = JSON.parse(envelope);
    const brief = value && typeof value === 'object' && 'brief' in value && value.brief;
    if (typeof brief === 'string' && brief.trim() && !brief.includes('.peer-agent')
      && !brief.includes('"absolutePath"')) return `${brief.trim()}\n\n${description}`;
  } catch {
    // Older hosts could truncate the serialized envelope mid-field.
  }
  return description;
}
