import { CodeXml } from "lucide-react";
import { navigateToText } from "../../workspace/navigation";
import { IconButton } from "../kit";

export function DefinitionButton({ path, name }: { path: string; name: string }) {
  return <IconButton icon={CodeXml} label={`Go to definition of ${name}`} className="nodrag nopan nokey"
    onClick={(event) => {
      event.stopPropagation();
      void navigateToText(path, name);
    }} />;
}
