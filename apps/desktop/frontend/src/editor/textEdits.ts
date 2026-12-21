import type { ExternalEdits } from "../ui/source/languageClient";

// LSP positions and JS string offsets both count UTF-16 code units. Calculate
// offsets in the original text so even multi-line replacements are atomic.
export function applyTextEdits(text: string, edits: ExternalEdits["edits"]) {
  const starts = [0];
  for (let i = 0; i < text.length; ++i) if (text[i] === "\n") starts.push(i + 1);
  const offset = ({ line, character }: { line: number; character: number }) => {
    const start = starts[line];
    if (start === undefined || character < 0 || start + character >= (starts[line + 1] ?? text.length + 1)) {
      throw new Error("This edit no longer matches the document.");
    }
    return start + character;
  };
  const spans = edits.map(({ range, newText }) => ({ start: offset(range.start), end: offset(range.end), newText }));
  let boundary = text.length;
  for (const { start, end, newText } of spans.sort((a, b) => b.start - a.start)) {
    if (end > boundary || start > end) throw new Error("Invalid or overlapping language edits.");
    text = text.slice(0, start) + newText + text.slice(end);
    boundary = start;
  }
  return text;
}
