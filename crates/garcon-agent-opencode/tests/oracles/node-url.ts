import { pathToFileURL } from "node:url";

export function fileUrl(path: string) {
  return pathToFileURL(path).href;
}
