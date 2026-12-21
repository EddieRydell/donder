import type { GuiClip, SequenceClipParam } from "../../../../types";

/** Follow a named automation across revisions. Its ordinal can change after a split. */
export function automationWindows(bindings: SequenceClipParam["automations"], clips: GuiClip[], selected: string | null) {
  const byId = new Map(bindings.map((binding) => [binding.clipId, binding]));
  const options = clips.flatMap(({ id, name, placement }) => {
    const binding = byId.get(id);
    if (binding === undefined || placement.type !== "timed") return [];
    const { startSeconds: start, durationSeconds } = placement;
    const end = Number((start + durationSeconds).toFixed(9));
    return [{ ...binding, start, value: name, label: `${name} (${start}s–${end}s)` }];
  }).sort((a, b) => a.start - b.start);
  return { options, active: options.find((option) => option.value === selected) ?? options[0] };
}
