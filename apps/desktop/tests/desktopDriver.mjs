/** Built Donder only. Each scenario owns a temporary project, local settings,
 * WebView profile, and attachment registry. Nothing connects to user browsers. */
import { strict as assert } from "node:assert";
import { spawn } from "node:child_process";
import { cp, mkdir, mkdtemp, open, readFile, readdir, writeFile } from "node:fs/promises";
import { once } from "node:events";
import { fileURLToPath } from "node:url";
import { join, relative, resolve, sep } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const executable = join(root, "target/debug/donder-desktop.exe");

async function until(check, label, timeout = 15000) {
  const end = Date.now() + timeout;
  do {
    const value = await check();
    if (value) return value;
    await sleep(75);
  } while (Date.now() < end);
  throw Error("Timeout waiting for " + label);
}

async function debuggingPort(folder) {
  for (const item of await readdir(folder, { withFileTypes: true })) {
    if (item.isDirectory() && item.name === "EBWebView") {
      const port = await debuggingPort(join(folder, item.name));
      if (port) return port;
    }
    if (item.isFile() && item.name === "DevToolsActivePort") {
      const data = await readFile(join(folder, item.name), "utf8");
      const port = Number(data.split("\n")[0]);
      if (port > 0 && port < 65536) return port;
    }
  }
}

async function connect(webview, child) {
  const port = await until(() => {
    if (child.exitCode !== null) throw Error("Donder exited before startup. See process.log.");
    return debuggingPort(webview);
  }, "isolated WebView startup", 90000);
  const url = "127.0.0.1:" + port;
  const page = await until(async () => {
    const pages = await (await fetch("http://" + url + "/json/list")).json();
    return pages.find(p => p.type === "page" && /^https?:\/\/tauri\.localhost\//.test(p.url));
  }, "packaged frontend", 30000);
  const ws = new URL(page.webSocketDebuggerUrl);
  assert.equal(ws.host, url);
  const socket = new WebSocket(ws);
  await once(socket, "open");
  const pending = new Map();
  const exceptions = [];
  let sequence = 0;
  socket.addEventListener("message", ({data}) => {
    const { id, method, params, result, error } = JSON.parse(data);
    if (method === "Runtime.exceptionThrown") {
      const details = params.exceptionDetails;
      exceptions.push(details.exception?.description ?? details.text);
    }
    if (!pending.has(id)) return;
    const message = pending.get(id);
    pending.delete(id);
    clearTimeout(message.timer);
    if (error) message.reject(Error(error.message));
    else message.resolve(result);
  });
  socket.addEventListener("close", () => {
    for (const message of pending.values()) {
      clearTimeout(message.timer);
      message.reject(Error("WebView closed"));
    }
    pending.clear();
  });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++sequence;
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(Error("No response for " + method));
    }, 30000);
    pending.set(id, { resolve, reject, timer });
    socket.send(JSON.stringify({ id, method, params }));
  });
  await send("Runtime.enable");
  return { socket, send, exceptions };
}

function controls({ send, exceptions }, folder, child) {
  const mouse = (type, point, rest = {}) => send("Input.dispatchMouseEvent", { type, ...point, ...rest });
  const ui = {
    pid:child.pid,
    folder,
    async eval(expression) {
      const {result, exceptionDetails} = await send("Runtime.evaluate", {
        expression, awaitPromise: true, returnByValue: true
      });
      if (exceptionDetails) throw Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    },
    wait(expression, timeout) {
      return until(() => ui.eval(expression), expression, timeout);
    },
    async point(selector, {text, index = 0, x = 0.5, y = 0.5} = {}) {
      const expression = '(' + ((css, label, nth, dx, dy) => {
        const el = [...document.querySelectorAll(css)].filter(node =>
          node.getClientRects().length && (label == null || node.innerText?.trim() === label)
        )[nth];
        if (!el || el.matches(":disabled,[aria-disabled=true],[data-disabled]")) return false;
        el.scrollIntoView({block: "nearest", inline: "nearest", behavior: "instant"});
        const rect = el.getBoundingClientRect();
        const point = {x: rect.left + rect.width * dx, y: rect.top + rect.height * dy};
        return el.contains(document.elementFromPoint(point.x, point.y)) && point;
      }).toString() + ')(...' + JSON.stringify([selector, text, index, x, y]) + ')';
      // Floating submenus can flip sides between mount and their first paint.
      return until(async () => {
        const point = await ui.eval(expression);
        if (!point) return false;
        await ui.eval("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))");
        const next = await ui.eval(expression);
        return next && point.x === next.x && point.y === next.y && next;
      }, selector + (text ? " " + text : ""));
    },
    async hover(selector, options) {
      const point = await ui.point(selector, options);
      await mouse("mouseMoved", point);
      return point;
    },
    async click(selector, options = {}) {
      const { button = "left", count = 1 } = options;
      const point = await ui.hover(selector, options);
      for(let clickCount = 1; clickCount <= count; ++clickCount) {
        await mouse("mousePressed", point, {button, clickCount, buttons: button === "left" ? 1 : 2});
        await mouse("mouseReleased", point, {button, clickCount});
      }
    },
    async drag(from, to) {
      await mouse("mouseMoved", from);
      await mouse("mousePressed", from, {button:"left", buttons:1, clickCount:1});
      for(let i = 1; i <= 8; i++) {
        const mix = k => from[k] + (to[k]-from[k])*i/8;
        await mouse("mouseMoved", { x:mix("x"), y:mix("y") }, {button:"left", buttons:1});
      }
      await mouse("mouseReleased", to, {button:"left", clickCount:1});
    },
    async key(code, { ctrl = false, shift = false, alt = false } = {}) {
      if (/^[a-z]$/i.test(code)) code = "Key" + code.toUpperCase();
      const ascii = { Backspace:8, Tab:9, Enter:13, Escape:27, Space:32, End:35, Home:36,
        ArrowLeft:37, ArrowUp:38, ArrowRight:39, ArrowDown:40, Delete:46 };
      const letter = code.startsWith("Key") ? code.slice(3) : null;
      const event = {
        code, key: letter ? shift ? letter : letter.toLowerCase() : code === "Space" ? " " : code,
        windowsVirtualKeyCode: letter ? letter.charCodeAt(0) : ascii[code],
        modifiers: Number(alt) + 2*Number(ctrl) + 8*Number(shift)
      };
      await send("Input.dispatchKeyEvent", {type:"rawKeyDown", ...event});
      await send("Input.dispatchKeyEvent", {type:"keyUp", ...event});
    },
    insert: text => send("Input.insertText", {text}),
    async field(selector, value, options) {
      await ui.click(selector, options);
      await ui.key("a", {ctrl:true});
      await ui.insert(String(value));
      await ui.key("Tab");
    },
    async menu(name, action) {
      await ui.click(".titlebar [role=menuitem]", {text:name});
      await ui.click("[role=menu] .menu-item > span:first-child", {text:action});
    },
    async screenshot(name) {
      assert.match(name, /^[a-z0-9_-]+$/i);
      const { data } = await send("Page.captureScreenshot");
      await writeFile(join(folder, name + ".png"), Buffer.from(data,"base64"));
    },
    async close() {
      if (child.exitCode !== null) return;
      await ui.click(".window-close");
      await until(() => child.exitCode !== null,"clean shutdown");
      assert.equal(child.exitCode,0);
    },
    exceptions,
  };
  return ui;
}

export async function scenario(source = "examples/starter") {
  assert.equal(process.platform, "win32");
  const base = join(root, "target/rebuild");
  await mkdir(base, { recursive: true });
  const dir = await mkdtemp(join(base, "desktop-"));
  const project = join(dir, "project");
  await cp(resolve(root, source), project, {recursive:true, errorOnExist:true, force:false});
  const config = join(dir,"preferences");
  await mkdir(config);
  console.log("Desktop test folder", dir);
  async function run(test, path = project) {
    assert.ok(relative(dir,path).split(sep)[0] !== ".." && resolve(path).startsWith(dir + sep));
    const folder = await mkdtemp(join(dir, "run-"));
    const profile = join(folder, "webview");
    await mkdir(profile);
    const log = await open(join(folder, "process.log"),"w");
    const child = spawn(executable, [path], {
      cwd:folder, windowsHide:true, stdio:["ignore", log.fd,log.fd],
      env:{...process.env, TMP:folder, TEMP:folder, APPDATA:config, LOCALAPPDATA:config,
        DONDER_TEST_CONFIG_DIR:config, WEBVIEW2_USER_DATA_FOLDER:profile,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:"--remote-debugging-address=127.0.0.1 --remote-debugging-port=0"
      }
    });
    let connection, ui;
    try {
      await once(child,"spawn");
      connection = await connect(profile,child);
      ui = controls(connection,folder,child);
      await ui.wait("document.querySelector('.titlebar') !== null",30000);
      await test(ui);
      await ui.close();
      assert.deepEqual(ui.exceptions, []);
    } catch(error) {
      if (ui && child.exitCode === null) {
        console.error("UI exceptions", ui.exceptions);
        await ui.screenshot("failure").catch(console.error);
        await ui.eval("document.body.innerText").then(body=>writeFile(join(folder,"page.txt"),body)).catch(console.error);
      }
      throw error;
    } finally {
      connection?.socket.close();
      if (child.pid != null && child.exitCode === null) {
        const stopped = once(child,"exit");
        child.kill();
        await stopped;
      }
      await log.close();
    }
  }
  return {dir,project,run};
}
