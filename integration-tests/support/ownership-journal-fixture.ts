export interface DeleteIntentV2 {
  readonly version: 2;
  readonly kind: 'delete';
  readonly chatId: string;
  readonly phase: 'prepared' | 'registry-removed';
}

export interface AgentOwnershipJournalFileV5 {
  readonly version: 5;
  readonly ownershipIntents: readonly (DeleteIntentV2 | { kind: 'handoff'; chatId: string })[];
}
