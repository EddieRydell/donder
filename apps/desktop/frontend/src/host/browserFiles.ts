import type { BrowserEngine } from "./engine";
import { projectAssetFormats as formats, type ProjectFiles, type Sources } from "./website";
import type { SequenceGuiDocument } from "../generated/bindings";

export type Tree = { files: Sources; assets: Record<string, string>; directories: string[] };
export function changedPaths(a: Tree, b: Tree) {
  const changed = (old: Sources, next: Sources) =>
    [...new Set([...Object.keys(old), ...Object.keys(next)])].filter((path) => old[path] !== next[path]);
  const dirs = new Set(a.directories);
  for (const path of b.directories) if (!dirs.delete(path)) dirs.add(path);
  return [...changed(a.files, b.files), ...changed(a.assets, b.assets), ...dirs];
}
// IDs survive moves and undo. Only the website adapter deals with stored chunk identifiers.
export class BrowserFiles {
  private blobs = new Map<string, Blob>();
  private urls = new Map<string, string>();
  constructor(private engine: BrowserEngine) {}
  private register(blob: Blob) {
    const key = crypto.randomUUID();
    this.blobs.set(key, blob);
    return key;
  }
  private blob(id: string) {
    const blob = this.blobs.get(id);
    if (blob === undefined) throw Error("Missing project asset.");
    return blob;
  }
  mount<T>(files: ProjectFiles) {
    const assets = Object.fromEntries(Object.entries(files.assets).map(([path, blob]) => [path, this.register(blob)]));
    return this.engine.call<T>({
      type: "open",
      files: files.documents,
      assets,
      directories: files.directories,
      blobs: Object.fromEntries(this.blobs)
    });
  }
  snapshot(tree: Tree): ProjectFiles {
    const assets = Object.fromEntries(Object.entries(tree.assets).map(([path, id]) => [path, this.blob(id)]));
    return { documents: tree.files, assets, directories: tree.directories };
  }
  resolveAudio(tree: Tree, doc: SequenceGuiDocument) {
    if (doc.audio === null) return;
    const id = tree.assets[doc.audio.import];
    doc.audio.exists = id !== undefined;
    if (id === undefined) return;
    const url = this.urls.get(id) ?? URL.createObjectURL(this.blob(id));
    this.urls.set(id, url);
    doc.audio.resolvedPath = url;
  }
  private profile: Sources = {};
  async chooseProfile() {
    const selected = await new Promise<File[]>((resolve) => {
      const input = document.createElement("input");
      input.type = "file";
      input.webkitdirectory = true;
      input.onchange = () => {
        resolve(Array.from(input.files ?? []));
      };
      input.oncancel = () => {
        resolve([]);
      };
      input.click();
    });
    const first = selected[0];
    if (!first) return null;
    const profile: Sources = {};
    for (const file of selected) {
      const path = file.webkitRelativePath.split("/").slice(1).join("/");
      if (
        [
          "xlights_rgbeffects.xml",
          "xlights_networks.xml",
          "SystemData/SystemConfig.xml",
          "SystemData/ModuleStore.xml"
        ].includes(path)
      )
        profile[path] = await file.text();
    }
    this.profile = profile;
    return first.webkitRelativePath.split("/")[0] ?? null;
  }
  async create(name: string, color: string, importProfile: boolean): Promise<ProjectFiles> {
    const { documents, extra } = await this.engine.call<{ documents: Sources; extra: Sources }>({
      type: "new",
      name,
      color,
      profile: importProfile ? this.profile : undefined
    });
    const assets = Object.fromEntries(Object.entries(extra).map(([path, text]) => [path, new Blob([text])]));
    return { documents, assets, directories: [] };
  }
  async choose(tree: Tree, folder: keyof typeof formats) {
    const file = await new Promise<File | undefined>((resolve) => {
      const input = document.createElement("input");
      input.type = "file";
      input.accept = formats[folder];
      input.onchange = () => {
        resolve(input.files?.[0]);
      };
      input.oncancel = () => {
        resolve(undefined);
      };
      input.click();
    });
    if (file === undefined) return null;
    if (Object.values(tree.assets).reduce((size, key) => size + this.blob(key).size, file.size) > 100 * 1024 * 1024)
      throw Error("The project would exceed 100 MiB of assets.");
    if (!formats[folder].split(",").some((ext) => file.name.toLowerCase().endsWith(ext)))
      throw Error("Unsupported file format.");
    let path = folder + "/" + file.name;
    for (let i = 2; tree.assets[path] !== undefined || tree.directories.includes(path); i++)
      path = folder + "/" + String(i) + "-" + file.name;
    const key = this.register(file);
    await this.engine.call({ type: "stage", path, key, blob: file });
    return path;
  }
}
