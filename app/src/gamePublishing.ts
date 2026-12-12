export interface FileInfo {
  rootHash: string;
  name: string;
  size: number;
  role: string;
  chunksHave: number;
  chunksTotal: number;
  priceUsdMicros?: number | null;
  cover?: string | null;
  entryPath?: string | null;
  installed?: boolean;
  running?: boolean;
}

export interface GameSourceFile {
  path: string;
  size: number;
}

export interface PublishGameInput {
  title: string;
  priceUsd: string;
  coverPath: string;
  directoryPath: string | null;
  filePaths: string[];
  entryPath: string;
}
