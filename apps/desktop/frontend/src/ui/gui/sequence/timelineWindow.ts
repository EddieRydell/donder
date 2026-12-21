import { useLayoutEffect } from "react";
import { setDocumentUi } from "../documentUi";

export function useTimelineWindow(startSeconds: number, endSeconds: number) {
  useLayoutEffect(() => {
    setDocumentUi({ visible: [startSeconds, endSeconds] });
    return () => { setDocumentUi({ visible: null }); };
  }, [startSeconds, endSeconds]);
}
