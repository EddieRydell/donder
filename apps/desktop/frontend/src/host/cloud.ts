import { create } from "zustand";
import {
  projectAsset,
  type CloudCommands,
  type CloudReply,
  type CloudTransfer,
  type ProjectFiles
} from "./website";
import { commands } from "../api";

type Transfer = {
  request: CloudTransfer;
  complete(reply: CloudReply): void;
  cancel(): void;
};
type CloudNotice = "open" | "save";
export const useTransfer = create<{ active: Transfer | null; notice: CloudNotice | null }>(() => ({
  active: null,
  notice: null
}));

export function showCloudComingSoon(notice: CloudNotice) {
  useTransfer.setState({ notice });
}

export function closeCloudComingSoon() {
  useTransfer.setState({ notice: null });
}

async function transfer(request: CloudTransfer) {
  if (useTransfer.getState().active !== null) throw Error("Finish the current cloud transfer first.");
  try {
    return await new Promise<CloudReply>((complete, reject) => {
      useTransfer.setState({
        active: {
          request,
          complete,
          cancel: () => {
            reject(Error("Cloud transfer cancelled."));
          }
        }
      });
    });
  } finally {
    useTransfer.setState({ active: null });
  }
}

const chunkSize = 256 * 1024;
async function upload() {
  const current = await commands.saveAll();
  if (current.projectRoot === null || current.pendingSaves.length > 0)
    throw Error("Save the local project before uploading.");
  const files: ProjectFiles = { documents: {}, assets: {}, directories: [] };
  let sources = 0;
  let assets = 0;
  for (const { path, kind } of current.projectEntries) {
    if (path.split("/").some((part) => [".git", "target", "node_modules"].includes(part))) continue;
    if (kind === "directory") {
      files.directories.push(path);
      continue;
    }
    const document = path.endsWith(".donder");
    if (!document && !projectAsset(path)) continue;
    const parts: Uint8Array<ArrayBuffer>[] = [];
    let offset = 0;
    for (;;) {
      const bytes = await commands.readCloudChunk(current.projectEpoch, path, offset);
      if (document) sources += bytes.length;
      else assets += bytes.length;
      if (sources > 64 * 1024 * 1024 || assets > 100 * 1024 * 1024)
        throw Error("Project exceeds the browser's source or asset limit.");
      parts.push(new Uint8Array(bytes));
      offset += bytes.length;
      if (bytes.length < chunkSize) break;
    }
    const file = new Blob(parts);
    if (document) files.documents[path] = await file.text();
    else files.assets[path] = file;
  }
  if (files.documents["project.data.donder"] === undefined) throw Error("Missing project.data.donder.");
  const latest = await commands.getSnapshot();
  if (latest.projectEpoch !== current.projectEpoch || latest.projectRevision !== current.projectRevision)
    throw Error("Project changed during upload. Save again.");
  return { files, name: current.projectRoot.split(/[\\/]/).pop() ?? "" };
}

async function download(name: string, files: ProjectFiles) {
  if (!(await commands.beginCloudDownload(name))) throw Error("Cloud download cancelled.");
  try {
    for (const path of files.directories) await commands.writeCloudChunk(path, 0, null);
    for (const [path, value] of Object.entries({ ...files.assets, ...files.documents })) {
      if (!path.endsWith(".donder") && !projectAsset(path))
        throw Error("Unsupported file in cloud project: " + path);
      const blob = typeof value === "string" ? new Blob([value]) : value;
      let offset = 0;
      do {
        const bytes = new Uint8Array(await blob.slice(offset, offset + chunkSize).arrayBuffer());
        await commands.writeCloudChunk(path, offset, Array.from(bytes));
        offset += bytes.length;
      } while (offset < blob.size);
    }
  } catch (error) {
    await commands.finishCloudDownload(false);
    throw error;
  }
  const path = await commands.finishCloudDownload(true);
  if (path === null) throw Error("No project was downloaded.");
  const { runWorkspaceTransition } = await import("../workspaceTransitions");
  if (!(await runWorkspaceTransition({ type: "openProject", path })))
    throw Error("Downloaded but did not open " + path);
}

export const cloudCommands: CloudCommands = {
  async listCloudProjects() {
    const result = await transfer({ type: "list" });
    if (result.type !== "library") throw Error("Expected cloud projects.");
    return result.library;
  },
  async openCloudProject(projectId, versionId) {
    const result = await transfer({ type: "open", projectId, versionId });
    if (result.type !== "download") throw Error("Expected cloud files.");
    await download(result.name, result.files);
  },
  async saveToCloud(name) {
    const local = await upload();
    await transfer({ type: "save", files: local.files, name: name.trim() || local.name });
  }
};
