// Windows interaction check. The project copy uses only offline exports.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { join } from "node:path";
import { readFile } from "node:fs/promises";
import { zstdDecompressSync } from "node:zlib";
import { scenario } from "./desktopDriver.mjs";

const test = await scenario();
const cli = fileURLToPath(new URL("../../../target/debug/donder.exe", import.meta.url));
const choose = fileURLToPath(new URL("./saveDialog.ps1", import.meta.url));
const number = async (ui, name, value) => {
  const spin = '.kit-number[aria-label="' + name + '"]';
  await ui.click(spin);
  await ui.wait('document.activeElement?.matches(' + JSON.stringify(spin + " input") + ')');
  await ui.key("a", {ctrl:true});
  await ui.insert(String(value));
  await ui.key("Enter");
  await ui.wait('Number(document.querySelector(' + JSON.stringify(spin) + ')?.ariaValueNow) === ' + value);
};
async function save(ui, format) {
  const name = "layer_test." + format;
  const path = join(test.dir, name);
  await ui.click("[role=dialog] button", {text: "Save ." + format});
  await promisify(execFile)("powershell.exe", ["-NoProfile","-File",choose,String(ui.pid),path], {windowsHide:true, timeout:35000});
  await ui.wait('document.querySelector("[role=dialog]")?.innerText.includes(' + JSON.stringify(name) + ')', 120000);
  const contents = await readFile(path);
  assert.ok(contents.length > 100);
  console.log(name, contents.length);
  return contents;
}
await test.run(async (ui) => {
  await ui.click(".project-overview .object-overview-label", {text: "layer_test"});
  const toolbar = ".sequence-toolbar ";
  const control = (name) => toolbar + 'button[aria-label="' + name + '"]';
  const time = 'document.querySelector(".sequence-time-readout")?.textContent';
  await ui.wait(time);
  const home = await ui.eval(time);
  await ui.click(control("Play"));
  await ui.wait(time + " !== " + JSON.stringify(home));
  await ui.click(control("Pause"));
  await ui.click(control("Rewind to start"));
  await ui.wait(time + " === " + JSON.stringify(home));
  await ui.click(control("Preview"));
  await ui.wait('document.querySelector(' + JSON.stringify(control("Preview")) + ')?.ariaPressed === "true"');
  await ui.click(control("Play"));
  await ui.wait(time + " !== " + JSON.stringify(home));
  await ui.click(control("Stop"));
  // Stop publishes a transport update and can hand focus back to the editor.
  // Confirm it reached Home before issuing the next window command.
  await ui.wait(time + " === " + JSON.stringify(home));
  await ui.wait('document.querySelector(' + JSON.stringify(control("Pause")) + ')?.disabled === true');
  await ui.wait('document.querySelector(' + JSON.stringify(control("Preview")) + ')?.ariaPressed === "true"');
  await ui.click(control("Preview"));
  await ui.wait('document.querySelector(' + JSON.stringify(control("Preview")) + ')?.ariaPressed === "false"');
  await ui.menu("File","Export...");
  await ui.wait('document.querySelector(".sequence-export-ports")?.innerText.includes("10170")');
  await number(ui,"Frame time",4);
  const png = await save(ui,"png");
  assert.equal(png.toString("ascii",1,4),"PNG");
  await ui.click('[aria-label="Limit video range"]');
  await number(ui,"Video end",4.2);
  await number(ui,"Video start",4);
  const mp4 = await save(ui,"mp4");
  assert.equal(mp4.toString("ascii",4,8),"ftyp");
  await save(ui,"dondershow");
  await ui.click('[aria-label="FSEQ frame step"]');
  await ui.click('[role=menuitemradio]', {text:"Custom"});
  await number(ui,"Custom FSEQ frame step",250);
  const fseq = await save(ui,"fseq");
  assert.equal(fseq.toString("ascii",0,4),"PSEQ");
  assert.equal(fseq[7],2);
  assert.equal(fseq.readUInt32LE(10),10170);
  assert.equal(fseq.readUInt32LE(14),1000);
  assert.equal(fseq[18],250);
  let offset=fseq.readUInt16LE(4);
  for (let i=0; i<5; i++) {
    const size=fseq.readUInt32LE(36+8*i);
    if (i===4) {
      assert.equal(fseq.readUInt32LE(32+8*i),16);
      const bytes=zstdDecompressSync(fseq.subarray(offset,offset+size));
      assert.deepEqual([...bytes.subarray(0,6)],[240,255,216,0,0,0]);
    }
    offset+=size;
  }
  await ui.key("Escape");
  await ui.wait('!document.querySelector("[role=dialog]")');
  const attached = async (...args) => {
    const {stdout}=await promisify(execFile)(cli,["--attach",String(ui.pid),...args], {
      env:{...process.env, TEMP:ui.folder, TMP:ui.folder}, windowsHide:true
    });
    return JSON.parse(stdout);
  };
  const context = await attached("context","--from","58s","--to","61s");
  assert.equal(context.sequence,"layer_test");
  assert.ok(context.visible[1] > context.visible[0]);
  const spin = context.clips.find(c => c.name === "spin");
  assert.ok(spin);
  const selected = await attached("select","--revision",context.revision,String(spin.id));
  assert.deepEqual(selected.selection,[spin.id]);
  const start = `document.querySelector('.kit-number[aria-label="Start"]')?.ariaValueNow`;
  await ui.wait(start);
  const prior = Number(await ui.eval(start));
  await assert.rejects(attached("move","--revision",context.revision,"0.05"), /Stale revision/);
  await attached("move","--revision",selected.revision,"0.05");
  await ui.wait("Math.abs(Number(" + start + ") - " + (prior + 0.05) + ") < 0.001");
  await ui.click('button[aria-label="Undo"]');
  await ui.wait("!document.querySelector('.tab.active .unsaved')");
  // Exercise a library-backed curve parameter, including undo and its link.
  const range = () => attached("context", "--from", "58s", "--to", "61s");
  const restored = await range();
  assert.equal(restored.clips.find(c=>c.id===spin.id).start, spin.start);
  if (!restored.selection.includes(spin.id)) {
    await attached("select","--revision",restored.revision,String(spin.id));
  }
  const field = '.param-source-shell:has([aria-label="chase_position curve"])';
  await ui.click(field + ' button[aria-label="Add automation"]');
  await ui.wait("!!document.querySelector('.tab.active .unsaved')");
  const bound = (await range()).clips.find(c => c.name === "chase_position_automation");
  assert.deepEqual(bound?.bindings, [{clip:"spin",param:"chase_position",window:[0,1]}]);
  assert.equal(bound.start,spin.start);
  assert.equal(bound.duration,spin.duration);
  await ui.click('button[aria-label="Undo"]');
  await ui.wait("!document.querySelector('.tab.active .unsaved')");
  const undo = await range();
  assert.equal(undo.clips.length,restored.clips.length);
  assert.deepEqual(undo.clips.find(c=>c.id===spin.id).params.chase_position,spin.params.chase_position);
  await ui.click(control("Layer graph"));
  await ui.wait('document.querySelectorAll(".graph-flow-pane .react-flow__node").length >= 2');
  await ui.key("Escape");
});
