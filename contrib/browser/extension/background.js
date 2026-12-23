// Keeps the verification codes that the orion-mail daemon reports (through
// the native messaging host, `orion-mail native-host`) and hands them to the
// pages where a code field has the focus. Nothing is stored: codes live in
// memory for a few minutes and are dropped once used.
"use strict";

const HOST = "orion_mail";
const MAX_AGE = 5 * 60 * 1000;
const RETRY = 30 * 1000;

let codes = []; // newest first: {code, from, subject, account, at}
const fields = new Set(); // ports of the content scripts with a code field in focus

function fresh() {
  const now = Date.now();
  codes = codes.filter((c) => now - c.at < MAX_AGE);
  return codes;
}

function publish() {
  const list = fresh();
  for (const port of fields) port.postMessage({ type: "codes", codes: list });
}

function connectHost() {
  const host = browser.runtime.connectNative(HOST);
  host.onMessage.addListener((msg) => {
    if (msg.type === "code" && typeof msg.code === "string") {
      codes = codes.filter((c) => c.code !== msg.code);
      codes.unshift({
        code: msg.code,
        from: String(msg.from || ""),
        subject: String(msg.subject || ""),
        account: String(msg.account || ""),
        at: Date.now(),
      });
      codes.length = Math.min(codes.length, 5);
      publish();
    } else if (msg.type === "daemon") {
      console.info("orion-mail daemon:", msg.connected ? "connected" : `not available (${msg.error})`);
    }
  });
  host.onDisconnect.addListener((port) => {
    // No host (run `orion-mail native-host --install`), or it stopped.
    console.warn("orion-mail native host:", port.error ? port.error.message : "disconnected");
    setTimeout(connectHost, RETRY);
  });
}

browser.runtime.onConnect.addListener((port) => {
  if (port.name !== "code-field") return;
  fields.add(port);
  port.onDisconnect.addListener(() => fields.delete(port));
  port.onMessage.addListener((msg) => {
    if (msg.type === "used") {
      codes = codes.filter((c) => c.code !== msg.code);
      publish();
    }
  });
  port.postMessage({ type: "codes", codes: fresh() });
});

connectHost();
