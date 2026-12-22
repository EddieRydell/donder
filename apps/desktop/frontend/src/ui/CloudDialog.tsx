import { useEffect, useRef } from "react";
import { useTransfer } from "../host/cloud";
import type { CloudReply } from "../host/website";
import { Dialog } from "./kit";

const site = "https://donder.eddierydell.com";

export function CloudDialog() {
  const active = useTransfer((store) => store.active);
  const frame = useRef<HTMLIFrameElement>(null);
  useEffect(() => {
    if (!active) return;
    function message(event: MessageEvent<CloudReply | null>) {
      const child = frame.current?.contentWindow;
      if (!active || !child || event.source !== child || event.origin !== site) return;
      const reply = event.data;
      if (reply?.type === "ready") child.postMessage(active.request, site);
      else if (
        (active.request.type === "list" && reply?.type === "library") ||
        (active.request.type === "open" && reply?.type === "download") ||
        (active.request.type === "save" && reply?.type === "saved")
      )
        active.complete(reply);
    }
    window.addEventListener("message", message);
    return () => {
      window.removeEventListener("message", message);
    };
  }, [active]);
  if (!active) return null;
  return (
    <Dialog
      open
      title={active.request.type === "save" ? "Save to Cloud" : "Open from Cloud"}
      size="lg"
      onOpenChange={(open) => {
        if (!open) active.cancel();
      }}
    >
      <iframe
        ref={frame}
        title="Donder cloud projects"
        className="cloud-transfer"
        src={site + "/desktop"}
        sandbox="allow-scripts allow-same-origin allow-forms"
      />
    </Dialog>
  );
}
