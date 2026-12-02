import { resolveEffectiveGenerationConfig } from '../../../../legacy/server/controller/settings/generation-effective.ts';

type Discovery = Omit<Parameters<typeof resolveEffectiveGenerationConfig>[0], 'persisted'>;

export function generationSelectionTrace(persisted: Record<string, unknown>, discovery: Partial<Discovery>) {
  try {
    const explicit = typeof persisted.agentId === 'string' && !!persisted.agentId.trim()
      && typeof persisted.model === 'string' && !!persisted.model.trim();
    const context = explicit ? {} : discovery;
    const { enabled, source: _, ...selection } = resolveEffectiveGenerationConfig({
      authByAgent: {}, readinessByAgent: {}, modelsByAgent: {}, generationByAgent: {},
      ...context, persisted,
    });
    return { selection: enabled && selection.agentId && selection.model ? selection : null };
  } catch (error) {
    const failure = error as Error & { code?: string };
    return { error: { code: failure.code, message: failure.message } };
  }
}
