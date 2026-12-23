export const projectAssetFormats = {
  audio: ".mp3,.ogg,.wav,.flac",
  images: ".png,.jpg,.jpeg,.gif,.bmp,.webp",
  fonts: ".otf,.ttf"
};
export function projectAsset(path: string) {
  return (
    ["AGENTS.md", "SEQUENCING.md", "import-report.txt"].includes(path) ||
    Object.values(projectAssetFormats).some((list) =>
      list.split(",").some((ext) => path.toLowerCase().endsWith(ext))
    )
  );
}
export type Sources = Record<string, string>;
export type CloudVersion = { project_id: string; version_id: string; title: string; created_at: string };
export type CloudLibrary = { versions: CloudVersion[]; used_bytes: number; limit_bytes: number | null };
export type CloudCommands = {
  /** List this account's private project versions newest first, with storage used and allowed in bytes. A null limit_bytes means unlimited account storage. */
  listCloudProjects(): Promise<CloudLibrary>;
  /** Open a saved version by project_id and version_id from listCloudProjects. Use two empty strings for the picker. Desktop asks where to download a local copy. */
  openCloudProject(projectId: string, versionId: string): Promise<void>;
  /** Save a separate copy in the connected account. Supply a project name or an empty string to prompt. For changes to an open browser project use saveAll. */
  saveToCloud(name: string): Promise<void>;
  /** Import an attached Donder, xLights or Vixen show folder ZIP with its supported sequences and audio as a new private cloud project. In ChatGPT, pass the attachment in call_editor's top-level file field and the project name in args.name. Returns projectId and versionId without switching the open editor. */
  importProjectZip?(name: string, file: string): Promise<{ projectId: string; versionId: string; name: string; documents: number; assets: number; importReport: string | undefined }>;
};
export type CloudTransfer =
  | { type: "list" }
  | { type: "open"; projectId: string; versionId: string }
  | { type: "save"; name: string; files: ProjectFiles };
export type CloudReply =
  | { type: "ready" }
  | { type: "library"; library: CloudLibrary }
  | { type: "download"; name: string; files: ProjectFiles }
  | { type: "saved"; name: string };
export type ProjectFiles = { documents: Sources; assets: Record<string, Blob>; directories: string[] };
export type WebsiteAction = "open" | "saveCopy" | "projects" | "saveAs";
export type DownloadStream = {
  size: number;
  read(): Promise<Uint8Array<ArrayBuffer>>;
};
export type Website = {
  files: ProjectFiles;
  title: string | null;
  save(files: ProjectFiles, asNew: boolean, name?: string): Promise<string>;
  listCloudProjects: CloudCommands["listCloudProjects"];
  openCloudProject: CloudCommands["openCloudProject"];
  importProjectZip: NonNullable<CloudCommands["importProjectZip"]>;
  action(name: WebsiteAction, files: ProjectFiles): void;
  confirmReplace(): boolean;
  replace(files: ProjectFiles, name: string): Promise<void>;
  download(name: string, data: Uint8Array<ArrayBuffer> | DownloadStream): Promise<void>;
  report(message: string): void;
};
export type WebsiteControls = {
  account?: { label: string; run(): void };
  connection?: { label: string; run(): void };
  status?: { connected: boolean; message: string };
  fullscreen?: () => void;
};
export type BrowserEditor = {
  launch(action: "newProject" | "importProject"): void;
  canLeave(): Promise<boolean>;
  start(host: Website): Promise<void>;
  setControls(controls: WebsiteControls): void;
  tool(name: string, args: unknown): Promise<unknown>;
};
