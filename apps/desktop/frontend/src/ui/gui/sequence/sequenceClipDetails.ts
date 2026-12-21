import { commands, errorMessage } from "../../../api";
import { useAppStore } from "../../../store";
import { useEffect, useState } from "react";
import type { SequenceClipDetails } from "../../../types";
import { sameDetailTargets, type ClipSummary } from "./clipDetailIdentity";

// A sequence or console document carries every clip's summary; the
// parameters the inspector edits are fetched for the clips it shows.

type LoadedDetails = {
  key: string;
  epoch: string;
  document: ClipSummary;
  details: Map<number, SequenceClipDetails>;
};

/** Return details only for the displayed clips, including during refresh. */
export function useSequenceClipDetails(document: ClipSummary, clipIds: number[]): Map<number, SequenceClipDetails> | null {
  const epoch = useAppStore((store) => store.snapshot?.projectEpoch);
  const request = useAppStore((store) => store.guiRequest?.projectRevision === store.guiDocumentRevision ? store.guiRequest : null);
  const reportFailure = useAppStore((store) => store.reportFailure);
  const key = clipIds.join(",");
  const [loaded, setLoaded] = useState<LoadedDetails | null>(null);

  useEffect(() => {
    if (request === null || epoch === undefined || key === "" ||
        request.path !== document.sourceRef.path || request.objectKey !== document.sourceRef.objectKey) return;
    let cancelled = false;
    const current = () => !cancelled && useAppStore.getState().guiRequest === request;
    const ids = key.split(",").map(Number);
    commands
      .getSequenceClipDetails(request, ids)
      .then((result) => {
        if (!current()) return;
        setLoaded({ key, epoch, document, details: new Map(result.details.map((details) => [details.id, details])) });
        reportFailure("command", null);
      })
      .catch((error: unknown) => {
        if (!current()) return;
        setLoaded(null);
        reportFailure("command", errorMessage(error));
      });
    return () => {
      cancelled = true;
    };
  }, [key, epoch, document, request, reportFailure]);

  if (key === "") return new Map();
  return loaded?.key === key && loaded.epoch === epoch && sameDetailTargets(loaded.document, document, loaded.details)
    ? loaded.details : null;
}
