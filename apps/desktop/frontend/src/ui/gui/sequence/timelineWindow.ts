import { useLayoutEffect } from "react";
import type { PlaybackRange } from "../../../types";

// Read on demand. Scrolling need not publish a new application snapshot.
export let timelineWindow: PlaybackRange | null = null;

export function useTimelineWindow(startSeconds: number, endSeconds: number) {
  useLayoutEffect(() => {
    timelineWindow = { startSeconds, endSeconds };
    return () => { timelineWindow = null; };
  }, [startSeconds, endSeconds]);
}
