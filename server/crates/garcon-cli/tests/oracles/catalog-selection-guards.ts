import { isPermissionMode } from '../../../../../common/chat-modes.ts';
import { normalizeRemoteSettingsSnapshot } from '../../../../../common/settings.ts';

export function hasExecutionDefaults(value: { executionDefaults: unknown }): boolean {
  return normalizeRemoteSettingsSnapshot({
    version: 0, ui: {}, uiEffective: {},
    paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
    pinnedChatIds: [], recentAgentSettings: [], projectBasePath: '/synthetic',
    executionDefaults: value.executionDefaults,
    telegram: { botTokenAvailable: false, recipientLinked: false, pendingLink: false },
  }) !== null;
}

export function hasTypedModes(value: { permissionMode?: unknown }): boolean {
  return value.permissionMode === undefined || isPermissionMode(value.permissionMode);
}
