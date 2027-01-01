import { CodeXml } from "lucide-react";
import { isGuiShell } from "../../editorViewMode";
import { useAppStore } from "../../store";
import { navigateToScript, navigateToText } from "../../workspace/navigation";
import { IconButton } from "../kit";

export function DefinitionButton({ path, name }: { path: string; name: string }) {
  return <IconButton icon={CodeXml} label={`Go to definition of ${name}`} className="nodrag nopan nokey"
    onClick={(event) => {
      event.stopPropagation();
      if (isGuiShell(useAppStore.getState().snapshot)) {
        void navigateToScript(path, name, { pushReturn: true });
      } else {
        void navigateToText(path, name);
      }
    }} />;
}
