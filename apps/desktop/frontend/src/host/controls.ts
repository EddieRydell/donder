import { create } from "zustand";
import type { WebsiteControls } from "./website";

export const useWebsiteControls = create<WebsiteControls>(() => ({}));

// A dashboard launch can arrive before React mounts the dialog.
export const useProjectLaunch = create<{ action: "newProject" | "importProject" | null }>(() => ({ action: null }));
