import { create } from "zustand";
import type { WebsiteControls } from "./website";

export const useWebsiteControls = create<WebsiteControls>(() => ({}));
