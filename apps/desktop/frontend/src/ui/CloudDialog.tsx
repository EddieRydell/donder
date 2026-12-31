import { closeCloudComingSoon, useTransfer } from "../host/cloud";
import { Button, Dialog } from "./kit";

export function CloudDialog() {
  const active = useTransfer((store) => store.active);
  const notice = useTransfer((store) => store.notice);
  if (active === null && notice === null) return null;
  const isSave = active?.request.type === "save" || notice === "save";
  const close = () => {
    if (active !== null) active.cancel();
    if (notice !== null) closeCloudComingSoon();
  };
  return (
    <Dialog
      open
      title={isSave ? "Save to Cloud" : "Open from Cloud"}
      size="sm"
      actions={<Button autoFocus onClick={close}>Close</Button>}
      onOpenChange={(open) => {
        if (!open) close();
      }}
    >
      <p>Cloud projects coming soon.</p>
    </Dialog>
  );
}
