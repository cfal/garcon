export type ConversationPanelRestoreTarget =
	| { readonly kind: 'end' }
	| {
			readonly kind: 'row';
			readonly transcriptViewId: string;
			readonly ordinal: number;
			readonly viewportOffset: number;
	  }
	| {
			readonly kind: 'group-summary';
			readonly fromRow?: true;
			readonly transcriptViewId: string;
			readonly ordinal: number;
			readonly viewportOffset: number;
	  };
