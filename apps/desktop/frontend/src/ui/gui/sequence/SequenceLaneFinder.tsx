import { Command } from "cmdk";
import { Folder, Lightbulb } from "lucide-react";
import { THEME_METRICS } from "../../../theme";
import { laneMatch, type LaneBranch } from "./sequenceNavigation";

/** A picker over the complete tree. Browsing results leaves the timeline alone until selection. */
export function SequenceLaneFinder({ branches, onChoose, onDismiss }: {
  branches: LaneBranch[];
  onChoose: (index: number) => void;
  onDismiss: (restoreFocus: boolean) => void;
}) {
  return (
    <Command
      className="command-dialog sequence-lane-finder"
      label="Find fixture or group"
      loop
      filter={(value, query) => {
        const branch = branches[Number(value)];
        return branch === undefined ? 0 : laneMatch(branch.lane.label, branch.breadcrumb, query);
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          onDismiss(true);
        }
      }}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) onDismiss(false);
      }}
    >
      <Command.Input autoFocus placeholder="Find fixture or group" />
      <Command.List onMouseDown={(event) => { event.preventDefault(); }}>
        <Command.Empty>No matches</Command.Empty>
        {branches.map(({ lane, breadcrumb }, index) => {
          const Icon = lane.kind === "group" ? Folder : Lightbulb;
          return (
            <Command.Item key={index} value={String(index)} onSelect={() => { onChoose(index); }}>
              <Icon size={THEME_METRICS.iconSizeSmall} aria-label={lane.kind} />
              <span className="command-item-main">
                {lane.label}
                {breadcrumb !== "" && <small>{breadcrumb}</small>}
              </span>
            </Command.Item>
          );
        })}
      </Command.List>
    </Command>
  );
}
