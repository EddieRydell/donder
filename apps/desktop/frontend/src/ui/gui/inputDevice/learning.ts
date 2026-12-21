import type { GuiControlInput, GuiInputControl, GuiInputLimits, LearnedInput } from "../../../types";

/** What is being learned from the controller: a whole input, one note of a range, or a control change number. */
export type LearnPart = "input" | "low" | "high" | "number";

/** Whether what a device sent is what `part` listens for. */
export function learnAccepts(input: GuiControlInput, part: LearnPart): boolean {
  switch (part) {
    case "input": return true;
    case "low":
    case "high": return input.type === "notes";
    case "number": return input.type === "controlChange";
  }
}

/** A control with what it learned. A whole input also sets the kind; a MIDI input reads any channel unless another control already reads that input there. */
export function learnControl(control: GuiInputControl, part: LearnPart, learned: LearnedInput, others: Set<string>, limits: GuiInputLimits): GuiInputControl {
  const { input } = control;
  const heard = learned.input;
  if (part === "low" && input.type === "notes" && heard.type === "notes") return { ...control, input: { ...input, low: heard.low, high: Math.max(input.high, heard.low) } };
  if (part === "high" && input.type === "notes" && heard.type === "notes") return { ...control, input: { ...input, high: heard.low, low: Math.min(input.low, heard.low) } };
  if (part === "number" && input.type === "controlChange" && heard.type === "controlChange") return { ...control, input: { ...input, number: heard.number } };
  if (part !== "input") return control;
  if (heard.type === "notes" || heard.type === "controlChange" || heard.type === "pitchBend") {
    const anyChannel = { ...heard, channel: null };
    return { ...control, kind: learned.kind, input: isFree(anyChannel, others, limits) ? anyChannel : heard };
  }
  // A rebound address keeps the argument it read, and a rebound axis the range it had.
  if (heard.type === "addressRange" && input.type === "addressRange") return { ...control, kind: learned.kind, input: { ...heard, argument: input.argument, low: input.low, high: input.high } };
  if ((heard.type === "address" || heard.type === "addressRange") && (input.type === "address" || input.type === "addressRange")) return { ...control, kind: learned.kind, input: { ...heard, argument: input.argument } };
  return { ...control, kind: learned.kind, input: heard };
}

/** The channels a MIDI input reads: its own, or every channel when it has none. */
export function channelsRead(channel: number | null, limits: GuiInputLimits): number[] {
  return channel === null ? Array.from({ length: limits.maxChannel }, (_, index) => index + 1) : [channel];
}

/** What an input reads, one entry per note of a range and per channel it
 * reads, so two controls never read the same input on a channel both read. */
export function inputKeys(input: GuiControlInput, limits: GuiInputLimits): string[] {
  const onChannels = (reads: string[], channel: number | null) =>
    channelsRead(channel, limits).flatMap((read) => reads.map((key) => `${key} channel ${read}`));
  switch (input.type) {
    case "key": return [`key ${input.code}`];
    case "notes": return onChannels(Array.from({ length: Math.max(0, input.high - input.low + 1) }, (_, offset) => `note ${input.low + offset}`), input.channel);
    case "controlChange": return onChannels([`cc ${input.number}`], input.channel);
    case "pitchBend": return onChannels(["pitch bend"], input.channel);
    case "address":
    case "addressRange": return [`address ${input.path.trim()} argument ${input.argument}`];
  }
}

/** Whether `input` reads nothing in `used`. */
export function isFree(input: GuiControlInput, used: Set<string>, limits: GuiInputLimits): boolean {
  return inputKeys(input, limits).every((key) => !used.has(key));
}
