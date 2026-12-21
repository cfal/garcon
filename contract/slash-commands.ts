export type SlashCommandSource = 'command' | 'skill';

export interface SlashCommand {
  name: string;
  source: SlashCommandSource;
  description?: string;
}

export interface SlashCommandsResponse {
  commands: SlashCommand[];
}
