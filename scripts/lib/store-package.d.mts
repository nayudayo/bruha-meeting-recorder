export interface PackageFile {
  name: string;
  data: Buffer | Uint8Array;
}

export const DEV_MANIFEST_PATH: string;
export const ALLOWED_FILE: RegExp;
export function storeManifest(
  devManifest: Record<string, unknown>,
): Record<string, unknown>;
export function collectDistFiles(
  distDir: string,
  devManifestPath?: string,
): PackageFile[];
export function buildStoreZip(files: PackageFile[]): Buffer;
export function storeExtensionId(
  env: Record<string, string | undefined>,
): string | undefined;
