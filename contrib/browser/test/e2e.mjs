// End-to-end test of the extension, in a real (headless) Firefox:
//
//   fake daemon socket → orion-mail (as native messaging host) → extension → page
//
//   cargo build -p orion-tui && node contrib/browser/test/e2e.mjs
//
// Needs node 22 and firefox. Everything runs in a temporary home: your
// profile and your daemon are not touched. `SHOTS=dir` keeps screenshots.

import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, existsSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");
const binary = process.env.ORION_MAIL || path.join(repo, "target/debug/orion-mail");
const extension = path.resolve(here, "../extension");
const shots = process.env.SHOTS;
if (!existsSync(binary)) throw new Error(`${binary} not found: cargo build -p orion-tui`);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, f, ms = 15000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) {
    const v = await f();
    if (v) return v;
  }
  throw new Error(`timed out waiting for ${what}`);
}

// ---- a temporary home ----------------------------------------------------

const home = mkdtempSync(path.join(os.tmpdir(), "orion-ext-"));
const runtime = path.join(home, "run");
const hosts = path.join(home, ".mozilla/native-messaging-hosts");
for (const d of [runtime, hosts, path.join(home, "profile")]) mkdirSync(d, { recursive: true });
writeFileSync(
  path.join(hosts, "orion_mail.json"),
  JSON.stringify({ name: "orion_mail", description: "test", path: binary, type: "stdio", allowed_extensions: ["codes@orion-mail"] }),
);

// ---- the daemon: answers ping and subscribe, sends what we tell it to ----

const subscribers = new Set();
const daemon = net.createServer((sock) => {
  let buf = "";
  sock.on("data", (d) => {
    buf += d;
    for (let i; (i = buf.indexOf("\n")) >= 0; buf = buf.slice(i + 1)) {
      const cmd = JSON.parse(buf.slice(0, i)).cmd;
      sock.write('{"ok":true}\n');
      if (cmd === "subscribe") subscribers.add(sock);
    }
  });
  sock.on("close", () => subscribers.delete(sock));
  sock.on("error", () => {});
});
await new Promise((r) => daemon.listen(path.join(runtime, "orion-mail.sock"), r));
function mail(event) {
  for (const s of subscribers) s.write(JSON.stringify(event) + "\n");
}
const code = (code, from = "GitLab <noreply@gitlab.com>") => mail({ event: "code", account: "work", from, subject: "Your verification code", code });

// ---- the pages -------------------------------------------------------------

const page = (body, margin = 160) => `<!doctype html><meta charset="utf-8"><title>test</title>
<body style="margin:${margin}px 40px;font:16px sans-serif"><form onsubmit="window.submitted=true;return false">${body}</form>
<script>window.events=[];addEventListener("input",e=>events.push(e.target.id+"="+e.target.value),true)</script>`;
const pages = {
  "/single": page(`<label>Code <input id="f" autocomplete="one-time-code" inputmode="numeric" maxlength="6" autofocus></label>`),
  "/named": page(`<input id="other" autofocus> <input id="f" name="verification_code">`),
  "/boxes": page([1, 2, 3, 4, 5, 6].map((i) => `<input id="b${i}" maxlength="1" size="1"${i === 1 ? " autofocus" : ""}>`).join(" ")),
  "/top": page(`<input id="f" autocomplete="one-time-code" autofocus>`, 8),
  "/zip": page(`<label>ZIP code <input id="f" name="zip_code" autofocus></label>`),
};
const web = http.createServer((req, res) => {
  res.writeHead(pages[req.url] ? 200 : 404, { "content-type": "text/html" });
  res.end(pages[req.url] || "");
});
await new Promise((r) => web.listen(0, "127.0.0.1", r));
const origin = `http://127.0.0.1:${web.address().port}`;

// ---- Firefox, driven over WebDriver BiDi ---------------------------------

const firefox = spawn(
  process.env.FIREFOX || "firefox",
  ["--headless", "--no-remote", "--profile", path.join(home, "profile"), "--remote-debugging-port", "0", "--width", "800", "--height", "600"],
  { env: { ...process.env, HOME: home, XDG_RUNTIME_DIR: runtime, XDG_CONFIG_HOME: "", MOZ_HEADLESS: "1" }, stdio: ["ignore", "ignore", "pipe"] },
);
let log = "";
firefox.stderr.on("data", (d) => (log += d));
let failed = false;
try {
  const endpoint = await until("Firefox", () => /WebDriver BiDi listening on (ws:\/\/\S+)/.exec(log)?.[1], 60000);
  const ws = new WebSocket(`${endpoint}/session`);
  await new Promise((ok, err) => ((ws.onopen = ok), (ws.onerror = () => err(new Error("cannot connect to Firefox")))));
  const pending = new Map();
  let ids = 0;
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    const p = pending.get(msg.id);
    if (!p) return;
    pending.delete(msg.id);
    msg.type === "error" ? p.err(new Error(`${msg.error}: ${msg.message}`)) : p.ok(msg.result);
  };
  const bidi = (method, params = {}) =>
    new Promise((ok, err) => {
      pending.set(++ids, { ok, err });
      ws.send(JSON.stringify({ id: ids, method, params }));
    });

  await bidi("session.new", { capabilities: {} });
  await bidi("webExtension.install", { extensionData: { type: "path", path: extension } });
  // A tab of our own, in front: focus events need it.
  const { context } = await bidi("browsingContext.create", { type: "tab" });

  const js = async (expression) => {
    const r = await bidi("script.evaluate", { expression: `JSON.stringify(${expression})`, target: { context }, awaitPromise: true });
    if (r.type !== "success") throw new Error(`${expression}: ${JSON.stringify(r.exceptionDetails?.text)}`);
    return r.result.value === undefined ? undefined : JSON.parse(r.result.value);
  };
  const open = async (url) => {
    await bidi("browsingContext.navigate", { context, url: origin + url, wait: "complete" });
    await sleep(300); // the content script runs at document_idle
  };
  const keys = (...values) =>
    bidi("input.performActions", {
      context,
      actions: [{ type: "key", id: "keyboard", actions: values.flatMap((value) => [{ type: "keyDown", value }, { type: "keyUp", value }]) }],
    });
  const click = (x, y) =>
    bidi("input.performActions", {
      context,
      actions: [
        {
          type: "pointer",
          id: "mouse",
          parameters: { pointerType: "mouse" },
          actions: [{ type: "pointerMove", x: Math.round(x), y: Math.round(y) }, { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }],
        },
      ],
    });
  const shot = async (name) => {
    if (!shots) return;
    mkdirSync(shots, { recursive: true });
    const { data } = await bidi("browsingContext.captureScreenshot", { context });
    writeFileSync(path.join(shots, `${name}.png`), Buffer.from(data, "base64"));
  };
  const [DOWN, ENTER, ESCAPE] = ["\uE015", "\uE007", "\uE00C"];
  // The list is in a closed shadow tree: the page (and this test) only sees its box.
  const listBox = () => js(`(() => { const r = [...document.documentElement.children].at(-1).getBoundingClientRect(); return {x: r.x, y: r.y, w: r.width, h: r.height, n: document.documentElement.children.length} })()`);
  const shown = async () => {
    const b = await listBox();
    return b.n > 2 && b.h > 0 ? b : null;
  };
  const check = (name, got, want) => {
    const ok = JSON.stringify(got) === JSON.stringify(want);
    if (!ok) failed = true;
    console.log(`${ok ? "ok  " : "FAIL"}  ${name}${ok ? "" : `: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`}`);
  };

  // The extension found the host, and the host found the daemon.
  await open("/single");
  await until("the native host to subscribe", () => subscribers.size > 0);
  check("the extension starts the host, which subscribes to the daemon", subscribers.size, 1);

  // One field: the list appears when the code arrives; a click fills it in.
  check("no list without a code", await shown(), null);
  code("482913");
  const box = await until("the list", shown);
  await shot("single");
  // (under it, a password manager's own list would cover ours)
  check("the list is above the field", box.y + box.h <= (await js(`document.getElementById("f").getBoundingClientRect().top`)), true);
  check("nothing is filled in on its own", await js(`document.getElementById("f").value`), "");
  await click(box.x + 40, box.y + 40);
  check("a click fills the field", await js(`document.getElementById("f").value`), "482913");
  check("the page is told, as if typed", await js(`window.events`), ["f=482913"]);
  check("the focus stays in the field", await js(`document.activeElement.id`), "f");
  check("the list goes away", await until("the list to hide", async () => !(await shown())), true);
  check("the form is not sent", await js(`window.submitted === true`), false);

  // A used code is not offered again.
  await open("/single");
  await sleep(500);
  check("a used code is not offered again", await shown(), null);

  // A field known by its name, focused after the code arrived; with the keyboard.
  code("771204", "noreply@example.org");
  await open("/named");
  await sleep(300);
  check("no list at another field", await shown(), null);
  await js(`document.getElementById("f").focus()`);
  await until("the list", shown);
  await shot("named");
  await keys(ESCAPE);
  check("Escape closes the list", await shown(), null);
  await js(`(document.getElementById("other").focus(), document.getElementById("f").focus())`);
  await until("the list again", shown);
  await keys(DOWN, ENTER);
  check("arrow down and Enter fill the field", await js(`document.getElementById("f").value`), "771204");
  check("Enter did not send the form", await js(`window.submitted === true`), false);

  // One box per digit.
  await open("/boxes");
  code("305518");
  const boxes = await until("the list", shown);
  await shot("boxes");
  await click(boxes.x + 40, boxes.y + 40);
  check("the six boxes are filled", await js(`[1,2,3,4,5,6].map(i => document.getElementById("b"+i).value).join("")`), "305518");
  check("every box told the page", (await js(`window.events`)).length, 6);

  // A code of another length does not fit six boxes.
  await open("/boxes");
  code("9041");
  await sleep(700);
  check("a 4-digit code is not offered for 6 boxes", await shown(), null);

  // No room above the field: beside it.
  await open("/top");
  code("118203");
  const beside = await until("the list", shown);
  await shot("top");
  check("without room above, the list is beside the field", beside.x >= (await js(`document.getElementById("f").getBoundingClientRect().right`)), true);
  await keys(ESCAPE);

  // Not every "code" is a verification code.
  await open("/zip");
  code("664201");
  await sleep(700);
  check("no list at a ZIP code field", await shown(), null);

  ws.close();
} catch (e) {
  failed = true;
  console.error(e);
  console.error(log.split("\n").slice(-20).join("\n"));
} finally {
  firefox.kill();
  daemon.close();
  web.close();
  for (const s of subscribers) s.destroy();
  await sleep(500);
  rmSync(home, { recursive: true, force: true });
}
console.log(failed ? "\nFAILED" : "\nall ok");
process.exit(failed ? 1 : 0);
