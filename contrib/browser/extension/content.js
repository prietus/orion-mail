// When a field that asks for a verification code has the focus and a code
// has just arrived by mail, shows it at the field: click it (or arrow down
// and Enter) to fill it in. Nothing is ever filled in on its own.
//
// The page cannot see or touch the list: it lives in a closed shadow tree,
// and is styled through the CSSOM only, so a strict Content-Security-Policy
// does not strip it.
"use strict";

(() => {
  const MAX_AGE = 5 * 60 * 1000;

  // Words that make a text field a code field, and words that make it some
  // other kind of code. Names are split first: "otpCode", "verification_code".
  const CODE_WORDS =
    /\b(otp|totp|one time|2fa|mfa|two factor|passcode|pass code|pin|verif\w*|security code|auth\w* code|confirm\w* code|login code|sign in code|access code|code|c[oó]digo|clave)\b/i;
  const OTHER_CODES =
    /\b(zip|postal|post ?code|postcode|promo\w*|coupon|discount|voucher|gift|invit\w*|referr\w*|country|area|captcha|cvv|cvc|card|search|tax|vat|iban|swift|backup|recovery|descuento|cup[oó]n)\b/i;
  const TEXT_TYPES = new Set(["text", "tel", "number", ""]);

  let active = null; // {field, group}: the code field in focus
  let port = null; // to the background script, while a code field has the focus
  let codes = [];
  let dismissed = false; // Escape: not again until the field is focused anew
  let selected = -1;
  let ui = null; // {host, list}
  let hideTimer = null;

  // ---- which fields ask for a code -------------------------------------

  function words(el) {
    const parts = [el.name, el.id, el.placeholder, el.title, el.getAttribute("aria-label"), el.getAttribute("data-testid")];
    for (const label of el.labels || []) parts.push(label.textContent);
    const by = el.getAttribute("aria-labelledby");
    if (by) for (const id of by.split(/\s+/)) parts.push(document.getElementById(id)?.textContent);
    return parts
      .filter(Boolean)
      .join(" ")
      .slice(0, 400)
      .replace(/([a-z])([A-Z])/g, "$1 $2")
      .replace(/[_\-.:[\]]+/g, " ");
  }

  function isTextInput(el) {
    return el && el.localName === "input" && TEXT_TYPES.has(el.type) && !el.disabled && !el.readOnly;
  }

  // A code typed into one box per character: the boxes around this one.
  function boxes(el) {
    if (el.maxLength !== 1) return null;
    let parent = el.parentElement;
    for (let up = 0; parent && up < 4; up++, parent = parent.parentElement) {
      const all = [...parent.querySelectorAll("input")].filter((i) => isTextInput(i) && i.maxLength === 1);
      if (all.length > 8) return null;
      if (all.length >= 4) return all;
    }
    return null;
  }

  function codeField(el) {
    if (!el || el.localName !== "input") return null;
    const autocomplete = (el.getAttribute("autocomplete") || "").toLowerCase();
    if (autocomplete.includes("one-time-code") && !el.disabled && !el.readOnly) {
      return { field: el, group: boxes(el) };
    }
    if (!isTextInput(el)) return null;
    const group = boxes(el);
    if (group) return { field: el, group };
    if (el.maxLength === 1 || (el.maxLength > 0 && el.maxLength < 4) || el.maxLength > 12) return null;
    const text = words(el);
    if (!CODE_WORDS.test(text) || OTHER_CODES.test(text)) return null;
    return { field: el, group: null };
  }

  function fits(code) {
    if (active.group) return active.group.length === code.length;
    const { field } = active;
    if (field.maxLength > 0 && field.maxLength < code.length) return false;
    return field.type !== "number" || /^\d+$/.test(code);
  }

  function usable() {
    const now = Date.now();
    return codes.filter((c) => now - c.at < MAX_AGE && fits(c.code));
  }

  // ---- filling it in ----------------------------------------------------

  // Setting `value` from here goes to the real setter, past the one that
  // frameworks put on the element to notice changes: with the events, they
  // take it as typed.
  function type(el, text) {
    el.value = text;
    el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: text }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }

  function fill(entry) {
    const { field, group } = active;
    if (group) {
      group.forEach((box, i) => {
        box.focus();
        type(box, entry.code[i]);
      });
    } else {
      field.focus();
      type(field, entry.code);
    }
    dismissed = true;
    port?.postMessage({ type: "used", code: entry.code });
    render();
  }

  // ---- the list at the field ---------------------------------------------

  function css(el, style) {
    for (const [k, v] of Object.entries(style)) el.style.setProperty(k, v);
    return el;
  }

  function sender(from) {
    const m = /^\s*"?([^"<]*?)"?\s*<([^>]+)>\s*$/.exec(from);
    const address = m ? m[2] : from.trim();
    const domain = address.includes("@") ? address.slice(address.lastIndexOf("@") + 1) : address;
    const name = m && m[1].trim();
    return name ? `${name} · ${domain}` : domain;
  }

  function age(at) {
    const minutes = Math.floor((Date.now() - at) / 60000);
    return minutes < 1 ? "just now" : `${minutes} min ago`;
  }

  function colors() {
    return matchMedia("(prefers-color-scheme: dark)").matches
      ? { bg: "#2b2a33", fg: "#fbfbfe", dim: "#b1b1b9", border: "#5b5b66", hover: "#42414d" }
      : { bg: "#ffffff", fg: "#15141a", dim: "#5b5b66", border: "#cfcfd8", hover: "#e9e9ed" };
  }

  function build() {
    const host = css(document.createElement("div"), { all: "initial", position: "fixed", "z-index": "2147483647", display: "none" });
    const list = document.createElement("div");
    host.attachShadow({ mode: "closed" }).append(list);
    // Clicking the list must not take the focus from the field.
    list.addEventListener("mousedown", (e) => e.preventDefault());
    document.documentElement.append(host);
    return { host, list };
  }

  function row(entry, c, isSelected) {
    const el = css(document.createElement("div"), {
      padding: "8px 12px",
      cursor: "pointer",
      "border-radius": "6px",
      background: isSelected ? c.hover : "transparent",
    });
    const code = css(document.createElement("div"), {
      font: "600 17px ui-monospace, monospace",
      "letter-spacing": "0.12em",
      color: c.fg,
    });
    code.textContent = entry.code;
    const from = css(document.createElement("div"), {
      font: "12px system-ui, sans-serif",
      color: c.dim,
      "margin-top": "2px",
      "white-space": "nowrap",
      overflow: "hidden",
      "text-overflow": "ellipsis",
    });
    from.textContent = `${sender(entry.from)} · ${age(entry.at)}`;
    from.title = entry.subject;
    el.append(code, from);
    el.addEventListener("mouseenter", () => el.style.setProperty("background", c.hover));
    el.addEventListener("mouseleave", () => el.style.setProperty("background", isSelected ? c.hover : "transparent"));
    el.addEventListener("click", () => fill(entry));
    return el;
  }

  function place() {
    if (!active || !ui) return;
    const rects = (active.group || [active.field]).map((el) => el.getBoundingClientRect());
    const left = Math.min(...rects.map((r) => r.left));
    const right = Math.max(...rects.map((r) => r.right));
    const top = Math.min(...rects.map((r) => r.top));
    const bottom = Math.max(...rects.map((r) => r.bottom));
    const { offsetWidth: width, offsetHeight: height } = ui.host;
    // Under the field is where a password manager and the browser put their
    // own lists, on top of ours: go above it, else beside it, else under it.
    let x = Math.max(4, Math.min(left, innerWidth - width - 4));
    let y = top - 4 - height;
    if (y < 0) {
      if (right + 8 + width <= innerWidth) [x, y] = [right + 8, Math.max(4, Math.min(top, innerHeight - height - 4))];
      else y = bottom + 4;
    }
    css(ui.host, { left: `${x}px`, top: `${y}px` });
  }

  function render() {
    const list = active && !dismissed ? usable() : [];
    if (!list.length) {
      if (ui) ui.host.style.setProperty("display", "none");
      selected = -1;
      return;
    }
    ui ??= build();
    if (!ui.host.isConnected) document.documentElement.append(ui.host);
    selected = Math.min(selected, list.length - 1);
    const c = colors();
    css(ui.list, {
      background: c.bg,
      border: `1px solid ${c.border}`,
      "border-radius": "8px",
      "box-shadow": "0 4px 16px rgba(0, 0, 0, 0.25)",
      padding: "4px",
      "min-width": "200px",
      "max-width": "320px",
      "box-sizing": "border-box",
    });
    const title = css(document.createElement("div"), {
      font: "11px system-ui, sans-serif",
      color: c.dim,
      padding: "4px 12px 2px",
    });
    title.textContent = "Code from your mail";
    ui.list.replaceChildren(title, ...list.map((entry, i) => row(entry, c, i === selected)));
    ui.host.style.setProperty("display", "block");
    place();
  }

  // ---- focus, keys and the background script ----------------------------

  function activate(found) {
    clearTimeout(hideTimer);
    const same = active && (active.field === found.field || active.group?.includes(found.field));
    active = found;
    if (!same) {
      dismissed = false;
      selected = -1;
    }
    if (!port) {
      port = browser.runtime.connect({ name: "code-field" });
      port.onMessage.addListener((msg) => {
        if (msg.type !== "codes") return;
        // A code that was not there before: show the list again.
        if (msg.codes.some((c) => !codes.some((old) => old.code === c.code))) dismissed = false;
        codes = msg.codes;
        render();
      });
      port.onDisconnect.addListener(() => {
        port = null;
      });
    }
    render();
  }

  function deactivate() {
    active = null;
    codes = [];
    port?.disconnect();
    port = null;
    render();
  }

  function target(e) {
    return e.composedPath ? e.composedPath()[0] : e.target;
  }

  addEventListener(
    "focusin",
    (e) => {
      const found = codeField(target(e));
      if (found) activate(found);
      else if (active) deactivate();
    },
    true,
  );

  addEventListener(
    "focusout",
    () => {
      // Moving between the boxes of a code is a blur and a focus: wait.
      clearTimeout(hideTimer);
      hideTimer = setTimeout(() => {
        if (active && !codeField(deepActiveElement())) deactivate();
      }, 150);
    },
    true,
  );

  addEventListener(
    "keydown",
    (e) => {
      if (!active || !ui || ui.host.style.getPropertyValue("display") === "none") return;
      const list = usable();
      if (e.key === "Escape") {
        dismissed = true;
      } else if (e.key === "ArrowDown") {
        selected = (selected + 1) % list.length;
      } else if (e.key === "ArrowUp") {
        selected = (selected - 1 + list.length) % list.length;
      } else if (e.key === "Enter" && selected >= 0 && list[selected]) {
        e.preventDefault();
        e.stopImmediatePropagation();
        fill(list[selected]);
        return;
      } else {
        return;
      }
      e.preventDefault();
      e.stopImmediatePropagation();
      render();
    },
    true,
  );

  addEventListener("scroll", place, { capture: true, passive: true });
  addEventListener("resize", place, { passive: true });

  function deepActiveElement() {
    let el = document.activeElement;
    while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
    return el;
  }

  // Many pages put the focus in the code field before we get to run.
  const now = codeField(deepActiveElement());
  if (now) activate(now);
})();
