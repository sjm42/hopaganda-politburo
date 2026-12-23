"use strict";

// Keeps the status parts of a page current, like the relay and display web interfaces. Every ten seconds, while the
// tab is visible, read Politburo's change counter; when it moved, or once a minute for changes that come only from
// time passing, fetch the page again and update each element marked data-live (and with an id) in place. Only the
// nodes that changed on the server are replaced, so open <details>, scroll position and unchanged rows stay as they
// are. A region holding the focus or a form control the operator has changed is left alone until it is clean again.

const POLL_MS = 10000;
const FALLBACK_MS = 60000;

// Times are shown in the server's zone, and in UTC if the browser does not know that.
const zoned = (() => {
  const options = {
    year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
    hourCycle: "h23", timeZoneName: "shortOffset",
  };
  try {
    return new Intl.DateTimeFormat("en-GB", { ...options, timeZone: document.documentElement.dataset.zone || "UTC" });
  } catch {
    return new Intl.DateTimeFormat("en-GB", { ...options, timeZone: "UTC" });
  }
})();

/** The date, and the time with its offset, such as "14:05:09 UTC+2". */
function local(date) {
  const part = Object.fromEntries(zoned.formatToParts(date).map(({ type, value }) => [type, value]));
  const offset = part.timeZoneName.replace("GMT", "UTC");
  return [`${part.year}-${part.month}-${part.day}`, `${part.hour}:${part.minute}:${part.second} ${offset}`];
}

function formatTimes(root) {
  for (const time of root.querySelectorAll("time[data-utc-ms]")) {
    const date = new Date(Number(time.dataset.utcMs));
    if (!Number.isFinite(date.getTime())) continue;
    time.dateTime = date.toISOString();
    time.title = `${date.toISOString().slice(0, 19).replace("T", " ")} UTC`;
    // Whole seconds; in status tables the date and the time go on separate lines to keep columns narrow.
    const [day, clock] = local(date);
    if ("short" in time.dataset) {
      time.textContent = `${day} ${clock.slice(0, 5)}`;
    } else if (time.closest(".status-table")) {
      time.replaceChildren(day, document.createElement("br"), clock);
    } else {
      time.textContent = `${day} ${clock}`;
    }
  }
}

function dirty(region) {
  const focused = document.activeElement;
  if (focused && region.contains(focused) && focused.matches("input, textarea, select")) return true;
  for (const control of region.querySelectorAll("input, textarea, select")) {
    if (control.type === "checkbox" || control.type === "radio") {
      if (control.checked !== control.defaultChecked) return true;
    } else if (control.tagName === "SELECT") {
      if (Array.from(control.options).some(option => option.selected !== option.defaultSelected)) return true;
    } else if (control.value !== control.defaultValue) {
      return true;
    }
  }
  return false;
}

function sameShell(a, b) {
  if (a.nodeType !== b.nodeType || a.nodeName !== b.nodeName) return false;
  if (a.nodeType !== Node.ELEMENT_NODE) return false;
  if (a.attributes.length !== b.attributes.length) return false;
  return Array.from(a.attributes).every(attribute => b.getAttribute(attribute.name) === attribute.value);
}

function replace(live, next) {
  const fresh = document.importNode(next, true);
  const element = fresh.nodeType === Node.ELEMENT_NODE;
  if (element && live.nodeType === Node.ELEMENT_NODE) {
    // Keep a section the operator opened open when the server rebuilt it.
    const open = new Set(Array.from(live.querySelectorAll("details[open][id]"), details => details.id));
    if (live.matches("details[open][id]")) open.add(live.id);
    for (const details of [fresh, ...fresh.querySelectorAll("details[id]")]) {
      if (details.matches("details[id]") && open.has(details.id)) details.open = true;
    }
  }
  live.replaceWith(fresh);
  if (element && fresh.parentElement) formatTimes(fresh.parentElement);
}

// Bring `live` from what the server sent last time (`previous`) to what it sends now (`next`).
function morph(live, previous, next) {
  if (previous.isEqualNode(next)) return;
  const liveChildren = Array.from(live.childNodes);
  const previousChildren = Array.from(previous.childNodes);
  const nextChildren = Array.from(next.childNodes);
  const reshaped =
    !sameShell(previous, next) ||
    live.nodeType !== Node.ELEMENT_NODE ||
    live.matches("time[data-utc-ms]") ||
    liveChildren.length !== previousChildren.length ||
    previousChildren.length !== nextChildren.length;
  if (reshaped) {
    replace(live, next);
    return;
  }
  nextChildren.forEach((child, index) => {
    const before = previousChildren[index];
    const shown = liveChildren[index];
    if (child.nodeType === Node.ELEMENT_NODE && before.nodeType === Node.ELEMENT_NODE) {
      morph(shown, before, child);
    } else if (!before.isEqualNode(child)) {
      replace(shown, child);
    }
  });
}

function notice(text) {
  let note = document.querySelector("[data-live-notice]");
  if (!text) {
    note?.remove();
    return;
  }
  if (!note) {
    note = document.createElement("p");
    note.className = "notice";
    note.setAttribute("role", "status");
    note.dataset.liveNotice = "";
    document.querySelector("main")?.prepend(note);
  }
  note.textContent = text;
}

const received = new Map();
let stopped = false;
let busy = false;
// The counter value this page last showed, or null to refetch on the next poll.
let shown = null;
let fetched = Date.now();

function signedOut() {
  stopped = true;
  notice("Your session ended. Reload the page to sign in again.");
}

async function refetch(counter) {
  const response = await fetch(location.href, {cache: "no-store", headers: {Accept: "text/html"}});
  if (new URL(response.url).pathname === "/login" || response.status === 401) return signedOut();
  if (!response.ok) throw new Error(String(response.status));
  // The server reads the counter before rendering, so this value never hides a change.
  const rendered = Number(response.headers.get("x-politburo-changes") ?? counter);
  const page = new DOMParser().parseFromString(await response.text(), "text/html");
  let skipped = false;
  for (const region of document.querySelectorAll("[data-live][id]")) {
    const next = page.getElementById(region.id);
    const previous = received.get(region.id);
    if (!next || !previous) continue;
    if (dirty(region)) {
      skipped = true;
      continue;
    }
    morph(region, previous, next);
    received.set(region.id, next);
  }
  shown = skipped ? null : rendered;
  fetched = Date.now();
}

async function poll() {
  if (stopped || busy || document.hidden) return;
  busy = true;
  try {
    const response = await fetch("/api/v1/changes", {cache: "no-store", headers: {Accept: "application/json"}});
    if (response.status === 401) return signedOut();
    if (!response.ok) throw new Error(String(response.status));
    const {changes} = await response.json();
    notice("");
    if (changes !== shown || Date.now() - fetched >= FALLBACK_MS) await refetch(changes);
  } catch {
    notice("Politburo is not answering. The page updates again when it does.");
  } finally {
    busy = false;
  }
}

// Remember each region as the server sent it, before times are formatted for display.
for (const region of document.querySelectorAll("[data-live][id]")) {
  received.set(region.id, region.cloneNode(true));
}
formatTimes(document);
if (received.size) {
  setInterval(poll, POLL_MS);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) poll(); });
}
