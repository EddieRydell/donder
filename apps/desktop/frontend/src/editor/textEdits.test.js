import assert from "node:assert/strict";
import { test } from "node:test";
import { applyTextEdits } from "./textEdits.ts";

const span = (a, b, newText) => ({
  range: { start: { line:a[0], character:a[1] }, end: { line:b[0], character:b[1] } },
  newText
});

test("workspace refactors use the original UTF-16 ranges, including CRLF", () => {
  const text = "\u{1f31f} blue\r\nblue + blue\n";
  assert.equal(applyTextEdits(text, [
    span([1,0],[1,4],"red"), span([0,3],[0,7],"sunset"), span([1,7],[1,11],"pink")
  ]), "\u{1f31f} sunset\r\nred + pink\n");
  assert.equal(applyTextEdits(text,[span([0,2],[1,6],"")]),"\u{1f31f} blue\n");
});

test("overlaps and stale locations reject the entire edit", () => {
  assert.throws(() => applyTextEdits("hello",[span([0,0],[0,4],""),span([0,3],[0,5],"yes")]));
  assert.throws(() => applyTextEdits("hello",[span([0,0],[1,1],"hi")]));
  assert.throws(() => applyTextEdits("one\ntwo",[span([0,4],[1,0],"")]));
});
