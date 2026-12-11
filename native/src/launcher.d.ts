export type ServerChoices = {
  generation: number;
  recents: { url: string; name: string | null }[];
  lastUrl: string | null;
  currentUrl: string | null;
  canCancel: boolean;
  connection: {
    id: number;
    server: string;
    url: string;
    message: string | null;
    ready: boolean;
    canRetry: boolean;
    canShow: boolean;
  } | null;
};

export function mountLauncher(
  document: Document,
  invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>,
): Promise<void>;
