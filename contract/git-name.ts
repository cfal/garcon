export const GIT_NAME_DESCRIPTION_LIMIT = 2_000;
export const GIT_NAME_LIMIT = 64;

export interface GenerateGitNameRequest {
  description: string;
  previousName: string;
}

export interface GenerateGitNameResponse {
  name: string;
}
