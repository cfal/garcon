export interface SharedChatOrigin {
  transcriptViewId: string;
  lastOrdinal: number;
}

export interface SharedChatSnapshot {
  shareToken: string;
  chatId: string;
  title: string;
  agentId: string;
  model: string;
  projectPath: string;
  sharedAt: string;
  origin?: SharedChatOrigin;
  frozenMessageCount?: number;
  messages: unknown[];
}

export interface ShareChatResponse {
  success: boolean;
  shareToken: string;
  shareUrl: string;
}

export interface ShareStatusResponse {
  isShared: boolean;
  shareToken?: string;
  shareUrl?: string;
  sharedAt?: string;
}

export type PublicSharedChatSnapshot = Pick<
  SharedChatSnapshot,
  'shareToken' | 'title' | 'agentId' | 'model' | 'sharedAt' | 'messages' | 'frozenMessageCount'
>;

export interface GetSharedChatResponse {
  snapshot: PublicSharedChatSnapshot;
  page: SharedChatMessagePage;
}

export interface SharedChatMessagePage {
  snapshotVersion: string;
  totalMessages: number;
  start: number;
  end: number;
  nextBefore: number | null;
  reset?: boolean;
}

export interface RevokeShareResponse {
  success: boolean;
}
