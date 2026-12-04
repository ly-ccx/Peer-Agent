import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';

export function useEvidenceSources(refs: readonly string[]) {
  const values = [...new Set(refs)];
  return useResourceRead(JSON.stringify(values), async () => {
    const collected = [];
    // Source metadata is bounded to 100 references per host request.
    for (let start = 0; start < values.length; start += 100) {
      const result = await clientApi.projectAgentReadEvidence({ evidenceRefs: values.slice(start, start + 100) });
      if (!result.ok) throw Error(result.code);
      collected.push(...(result.items ?? []));
    }
    return collected;
  });
}
