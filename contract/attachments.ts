const IMAGE_ATTACHMENT_MIME_TYPES = [
  'image/gif',
  'image/jpeg',
  'image/png',
  'image/svg+xml',
  'image/webp',
] as const;

const VIDEO_FILE_ATTACHMENT_MIME_TYPES = [
  'video/mp4',
  'video/quicktime',
  'video/webm',
  'video/x-matroska',
] as const;

export const ANY_FILE_ATTACHMENT_MIME_TYPE = 'any';

export type FileAttachmentMimeTypes = readonly string[] | typeof ANY_FILE_ATTACHMENT_MIME_TYPE;

export const MAX_CHAT_ATTACHMENT_COUNT = 5;
export const MAX_CHAT_ATTACHMENT_TOTAL_BYTES = 25 * 1024 * 1024;
export const MAX_CHAT_ATTACHMENT_FILE_BYTES = 10 * 1024 * 1024;
export const MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES = 25 * 1024 * 1024;

const CHAT_ATTACHMENT_MIME_BY_EXTENSION: Readonly<Record<string, string>> = {
  csv: 'text/csv',
  gif: 'image/gif',
  jpeg: 'image/jpeg',
  jpg: 'image/jpeg',
  m4v: 'video/mp4',
  markdown: 'text/markdown',
  md: 'text/markdown',
  mkv: 'video/x-matroska',
  mov: 'video/quicktime',
  mp4: 'video/mp4',
  pdf: 'application/pdf',
  png: 'image/png',
  svg: 'image/svg+xml',
  tsv: 'text/tab-separated-values',
  txt: 'text/plain',
  webm: 'video/webm',
  webp: 'image/webp',
  xls: 'application/vnd.ms-excel',
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
};

const CHAT_ATTACHMENT_MIME_ALIASES: Readonly<Record<string, string>> = {
  'video/matroska': 'video/x-matroska',
  'video/x-m4v': 'video/mp4',
};

export function chatAttachmentMimeType(file: {
  readonly name: string;
  readonly type?: string | null;
}): string {
  const rawDeclared = file.type?.trim().toLowerCase() ?? '';
  const declared = CHAT_ATTACHMENT_MIME_ALIASES[rawDeclared] ?? rawDeclared;
  if (isImageAttachmentMimeType(declared)) return declared;
  const extension = file.name.split('.').pop()?.toLowerCase() ?? '';
  return CHAT_ATTACHMENT_MIME_BY_EXTENSION[extension] ?? (declared || 'application/octet-stream');
}

export function isImageAttachmentMimeType(mimeType: string): boolean {
  return (IMAGE_ATTACHMENT_MIME_TYPES as readonly string[]).includes(mimeType.toLowerCase());
}

export function isVideoAttachmentMimeType(mimeType: string): boolean {
  return (VIDEO_FILE_ATTACHMENT_MIME_TYPES as readonly string[]).includes(mimeType.toLowerCase());
}

export function acceptsFileAttachmentMimeType(
  supported: FileAttachmentMimeTypes,
  mimeType: string,
): boolean {
  return supported === ANY_FILE_ATTACHMENT_MIME_TYPE || supported.includes(mimeType.toLowerCase());
}

export function hasFileAttachmentSupport(supported: FileAttachmentMimeTypes): boolean {
  return supported === ANY_FILE_ATTACHMENT_MIME_TYPE || supported.length > 0;
}
