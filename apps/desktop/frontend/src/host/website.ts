export const projectAssetFormats = {
  audio: ".mp3,.ogg,.wav,.flac",
  images: ".png,.jpg,.jpeg,.gif,.bmp,.webp",
  fonts: ".otf,.ttf"
};
export type Sources = Record<string, string>;
export type ProjectFiles = { documents: Sources; assets: Record<string, Blob>; directories: string[] };
export type WebsiteAction = "open" | "saveCopy" | "projects" | "saveAs";
export type DownloadStream = {
  size: number;
  read(): Promise<Uint8Array<ArrayBuffer>>;
};
export type Website = {
  files: ProjectFiles;
  title: string | null;
  save(files: ProjectFiles, asNew: boolean): Promise<string>;
  action(name: WebsiteAction, files: ProjectFiles): void;
  confirmReplace(): boolean;
  replace(files: ProjectFiles, name: string): void;
  download(name: string, data: Uint8Array<ArrayBuffer> | DownloadStream): Promise<void>;
  report(message: string): void;
};
export type WebsiteControls = {
  connection?: { label: string; run(): void };
  status?: { connected: boolean; message: string };
  fullscreen?: () => void;
};
export type BrowserEditor = {
  start(host: Website): Promise<void>;
  setControls(controls: WebsiteControls): void;
  tool(name: string, args: unknown): Promise<unknown>;
};
