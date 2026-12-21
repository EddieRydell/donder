// Windows, after packaging the frontend in target/debug/donder-desktop.exe.
// Run with node apps/desktop/tests/desktop.mjs. No dev server or hardware.
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { scenario } from "./desktopDriver.mjs";

const test = await scenario();
const show = join(test.dir, "First Show");
const file = (...parts) => readFile(join(show, ...parts), "utf8");
const tab = (ui, name) => ui.click(".tab-select span", {text:name});
const open = (ui, text) => ui.click(".project-overview .object-overview-label", {text});
const dialog = (ui, text) => ui.click("[role=dialog] button", {text});
const item = (ui, text) => ui.click(".menu-item", {text});
const submenu = (ui, text) => ui.hover(".menu-item", {text});

async function number(ui, name, value) {
  const spin = '.kit-number[aria-label="' + name + '"]';
  await ui.click(spin);
  await ui.wait('document.activeElement?.matches(' + JSON.stringify(spin + " input") + ')');
  await ui.key("a", {ctrl:true});
  await ui.insert(String(value));
  await ui.key("Enter");
  await ui.wait('Number(document.querySelector(' + JSON.stringify(spin) + ')?.getAttribute("aria-valuenow")) === ' + value);
}

async function save(ui) {
  await ui.menu("File","Save All");
  await ui.wait("!document.querySelector('.tab .unsaved, [role=dialog]')");
}

async function layout(ui) {
  await open(ui, "Layout");
  await ui.click(".layout-tree-sidebar", {button:"right", y:0.7});
  await submenu(ui, "Add fixture");
  await item(ui, "New fixture");
  await ui.field('input[aria-label="Fixture name"]', "Pixel A");
  await dialog(ui, "Add");
  await ui.click('button[aria-label^="Pixel:"]');
  const canvas = ".spatial-canvas-shell canvas";
  await ui.click(canvas);
  await ui.wait("document.querySelectorAll('[data-shape-id]').length === 1");
  await ui.click('button[aria-label="Undo"]');
  await ui.wait("!!document.querySelector('.fixture-editor-sidebar') && !document.querySelector('[data-shape-id]')");
  await ui.click('button[aria-label="Redo"]');
  await ui.wait("document.querySelectorAll('[data-shape-id]').length === 1");
  await save(ui);
  await ui.click(".gui-breadcrumb-label",{text:"layout"});
  await ui.wait("!!document.querySelector('.composition-tree-item')");
  // Place the second instance at a distinct point, sharing the first definition.
  await ui.click(canvas, {button:"right", x:0.26});
  await submenu(ui, "Add fixture");
  await item(ui, "pixel_a");
  await ui.wait("document.querySelectorAll('.composition-tree-item').length === 2");
  await ui.field('.fixture-shape-fields input[aria-label="Name"]', "Pixel B");
  await ui.wait("[...document.querySelectorAll('.composition-tree-name')].some(n=>n.innerText==='pixel_b')");
  await tab(ui,"project.data.donder");
}

async function outputs(ui) {
  await ui.click('[aria-label="Add controller"]');
  await ui.field('input[aria-label="Destination"]',"127.0.0.1");
  await number(ui,"Channels per universe",6);
  await dialog(ui,"Add controller");
  await ui.wait("!document.querySelector('[role=dialog]')");
  await open(ui,"Outputs");
  await ui.click('button[aria-label="Add output"]');
  await ui.wait("document.querySelectorAll('[data-route]').length === 1");
  await ui.click('button[aria-label="Add output"]');
  await ui.wait("document.querySelectorAll('[data-route]').length === 2");
  await ui.click('.kit-select[aria-label="Fixture"]',{index:1});
  await item(ui,"pixel_b (1 px)");
  await ui.wait("document.querySelectorAll('[data-route]')[1]?.innerText.includes('pixel_b')");
  for (const index of [0,1]) {
    await ui.click('.kit-select[aria-label="Color order"]',{index});
    await item(ui,"RGB");
    await ui.wait("document.querySelectorAll('[data-route]')[" + index + "]?.innerText.includes('RGB')");
  }
  await ui.click('[aria-label="Back to the setup"]');
  await save(ui);
}

async function sequence(ui) {
  await open(ui,"sequence");
  await ui.wait("!!document.querySelector('.sequence-lane-buttons')");
  const point = await ui.eval('(' + (() => {
    const c = document.querySelector(".sequence-canvas-shell canvas").getBoundingClientRect();
    const x = document.querySelector(".sequence-gutter-scrollbar-divider").getBoundingClientRect().left;
    const y = document.querySelector(".sequence-lane-buttons").getBoundingClientRect().top;
    return { x:(x - c.left + 28)/c.width, y:(y - c.top + 16)/c.height };
  }).toString() + ')()');
  await ui.click(".sequence-canvas-shell canvas.gui-canvas", {button:"right", ...point});
  await submenu(ui, "Add Effect");
  await submenu(ui, "Standard");
  await item(ui, "Pulse");
  await number(ui,"Start",0);
  await number(ui,"Duration",60);
  await save(ui);
  const src = await file("sequences","sequence.data.donder");
  assert.match(src, /Pulse/);
  assert.match(src, /pixel_a/);
  assert.match(src, /duration:\s*60s/);
}

async function pending(ui) {
  const original = await file("sequences","sequence.data.donder");
  await ui.menu("View","Toggle GUI / Text Mode");
  await ui.click(".monaco-editor .view-lines",{x:0.1,y:0.05});
  await ui.key("Home",{ctrl:true});
  await ui.insert("unfinished ");
  await ui.wait("!!document.querySelector('.tab.active .unsaved') && document.querySelector('.monaco-editor').innerText.includes('unfinished')");
  await ui.click(".window-close");
  await dialog(ui, "Cancel");
  await ui.wait("!document.querySelector('[role=dialog]') && !!document.querySelector('.tab.active .unsaved')");
  await ui.menu("File","Reload From Disk");
  await dialog(ui, "Discard");
  await ui.wait("!document.querySelector('.tab.active .unsaved') && !document.querySelector('.monaco-editor').innerText.includes('unfinished')");
  assert.equal(await file("sequences","sequence.data.donder"),original);
  await ui.menu("View","Toggle GUI / Text Mode");
  await ui.wait("!!document.querySelector('.sequence-lane-buttons')");
}

await test.run(async ui => {
  await ui.wait("!!document.querySelector('.project-overview')");
  await ui.menu("File", "New Project...");
  await ui.field('input[aria-label="Project folder name"]', "First Show");
  await dialog(ui, "Create");
  await ui.wait("!document.querySelector('[role=dialog]') && !!document.querySelector('.project-overview')");
  for (const name of ["AGENTS.md", "SEQUENCING.md"]) assert.ok((await file(name)).length > 0);
  await layout(ui);
  await outputs(ui);
  await sequence(ui);
  await pending(ui);
}, test.project);

const instances = await file("layouts","layout.data.donder");
assert.match(instances,/pixel_a/);
assert.match(instances,/pixel_b/);
assert.equal((await readdir(join(show, "fixtures"))).length, 1);
const project = await file("project.data.donder");
assert.match(project,/pixel_a/);
assert.match(project,/pixel_b/);

await test.run(async ui => {
  await ui.wait("!!document.querySelector('.sequence-canvas-shell')");
  await tab(ui,"project.data.donder");
  await open(ui,"Outputs");
  await ui.wait("document.querySelectorAll('[data-route]').length === 2");
  const rows = await ui.eval("Array.from(document.querySelectorAll('[data-route]'), row=>row.innerText)");
  assert.match(rows[0],/pixel_a.*U1:1\u20133.*RGB/s);
  assert.match(rows[1],/pixel_b.*U1:4\u20136.*RGB/s);
  await tab(ui,"layout.data.donder");
  await ui.wait("document.querySelectorAll('.composition-tree-item').length === 2");
  await ui.menu("File","Copy Project...");
  await dialog(ui,"Copy");
  await ui.wait("!document.querySelector('[role=dialog]') && !!document.querySelector('.project-overview')");
  const duplicate = join(test.dir,"First Show Copy");
  assert.equal(await readFile(join(duplicate,"project.data.donder"),"utf8"),project);
  assert.equal(await readFile(join(duplicate,"layouts","layout.data.donder"),"utf8"),instances);
}, show);
console.log("Desktop authoring and persistence passed");
