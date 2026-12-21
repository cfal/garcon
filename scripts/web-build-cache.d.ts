interface WebBuildOptions {
  buildDir?: string;
  environment?: Record<string, string | undefined>;
  inputs?: readonly string[];
  markerPath?: string;
}

export interface WebBuildCheckOptions extends WebBuildOptions {
  sourcePath?: string;
}

export interface WebBuildPublishOptions extends WebBuildOptions {
  hash?: string;
  tarCommand?: string;
}

export const repoRoot: string;
export const webBuildDir: string;
export const webBuildMarker: string;
export const webBuildInputs: readonly string[];

export function productionWebBuildEnvironment(
  environment?: Record<string, string | undefined>,
): Record<string, string | undefined>;

export function computeWebBuildHash(
  inputs?: readonly string[],
  environment?: Record<string, string | undefined>,
  ignoredPaths?: ReadonlySet<string>,
): Promise<string>;

export function isWebBuildCurrent(options?: WebBuildCheckOptions): Promise<boolean>;
export function publishWebBuild(options?: WebBuildPublishOptions): Promise<void>;
export function assertWebBuildCurrent(options?: WebBuildCheckOptions): Promise<void>;
export function assertWebBuildInputsUnchanged(expectedHash: string, actualHash: string): void;
