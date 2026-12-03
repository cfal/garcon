import { parseChatSnapshotResponse } from '../../../../contract/chat-snapshot.ts';

export function hasChatSnapshot(value: unknown): boolean {
  try {
    parseChatSnapshotResponse(value);
    return true;
  } catch {
    return false;
  }
}
