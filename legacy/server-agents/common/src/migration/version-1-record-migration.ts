import type { JsonObject } from '@garcon/contract/json';
import type {
  AgentMigration,
  AgentSettings,
} from '@garcon/server-agent-interface';
import type { PathNativeSessionCodec } from '../native-session/path-native-session.js';

export function createVersion1RecordMigration(options: {
  readonly settings: AgentSettings;
  readonly nativeSessions: PathNativeSessionCodec | null;
  readonly translateLegacyModel?: (model: string) => string;
}): AgentMigration {
  return {
    async translateLegacyModel({ model }) {
      return options.translateLegacyModel?.(model) ?? model;
    },
    async translateLegacyNativeSession(request) {
      if (!options.nativeSessions) return null;
      return options.nativeSessions.encode({
        path: request.legacyNativePath,
        agentSessionId: request.agentSessionId,
        modelEndpointId: typeof request.legacyValues.modelEndpointId === 'string'
          ? request.legacyValues.modelEndpointId
          : null,
      });
    },
    async translateLegacySettings({ legacyValues }) {
      const defaults = options.settings.defaults();
      const known = Object.fromEntries(
        options.settings.describe().flatMap((descriptor) => (
          Object.hasOwn(legacyValues, descriptor.key)
            ? [[descriptor.key, legacyValues[descriptor.key]]]
            : []
        )),
      ) as JsonObject;
      if (Object.keys(defaults.values).length === 0 && Object.keys(known).length === 0) {
        return null;
      }
      return options.settings.applyPatch(defaults, known);
    },
  };
}
