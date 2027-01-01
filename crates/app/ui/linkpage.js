// The new computer's side of linking (SPEC §4.4): save a request, and
// later open the answer your main computer made. Used on the first run,
// and by a linked computer to add journals.

import * as api from "./api.js";
import { button, el } from "./dom.js";
import { hooks } from "./hooks.js";
import { sigil } from "./sigil.js";
import { state } from "./state.js";
import { browseButton, oneStep } from "./steps.js";

let page = null;
// { linked, request, folder, saved, answer, waiting, opened, back }.
// `request` is null until asked for; the typed paths survive a redraw.
let flow = null;
const step = oneStep();

export function setUp(pageNode) {
  page = pageNode;
}

// `opened()` runs once an answer is taken in; `back()` if you leave.
export async function startLink(linked, opened, back) {
  const waiting = linked ? await api.linkWaiting() : [];
  const request = linked ? null : await api.linkRequest();
  state.setupOpen = true;
  flow = { linked, request, folder: "", saved: null, answer: "", waiting, opened, back };
  draw();
}

function draw() {
  // You went to another page while a step ran.
  if (!state.setupOpen) return;
  const view = el("div", "setup-page");
  if (flow.linked) view.append(...addParts());
  else view.append(...linkParts());
  page.replaceChildren(view);
}

// First run: request, then answer. They may be days apart.
function linkParts() {
  return [
    el("h1", "", "Link to my other computer"),
    el("p", "", "This computer becomes one of your devices. Your 24 words stay on your main computer. The two never have to be on at the same time."),
    el("h2", "", "1. Save a link request"),
    ...requestParts(),
    el("h2", "", "2. Answer it on your main computer"),
    el("p", "", "Open the app there and go to your own page. Under Linked computers, pick “Link another computer”. You can close this app until then."),
    el("h2", "", "3. Open the answer"),
    ...answerParts(),
    buttonRow([["Back", leave, "link"]]),
  ];
}

// A linked computer already has keys, so an answer is all it needs.
function addParts() {
  const parts = [el("h1", "", "Add journals")];
  if (flow.waiting.length > 0) {
    parts.push(el("h2", "", "On their way"), ...waitingList(flow.waiting));
    parts.push(el("h2", "", "Add more"));
  }
  parts.push(
    el("p", "", "On your main computer, go to your own page. Under Linked computers, pick “Add journals” for this one. Then open the answer here."),
    ...answerParts(),
  );
  if (flow.request) {
    parts.push(el("h2", "", "Link this computer again"), ...requestParts());
  } else {
    const again = async () => {
      flow.request = await api.linkRequest();
      draw();
    };
    parts.push(
      el("p", "quiet hint", "Did you turn this computer off from your main one? Then it needs a new link request."),
      buttonRow([["Link this computer again", () => step.run(again), "link"]]),
    );
  }
  parts.push(buttonRow([["Back", leave, "link"]]));
  return parts;
}

function requestParts() {
  const key = el("div", "pair-key");
  key.append(sigil(flow.request.key_sigil, "big"), el("strong", "", flow.request.key_name));
  const save = async () => {
    flow.saved = await api.saveLinkRequest(flow.folder);
    draw();
  };
  const parts = [
    key,
    el("p", "", "Your main computer will show the same picture and name. Write the name down if you can't see both screens."),
    pathRow("folder", "Folder to save it in", "Save request", save, api.browseFolder),
  ];
  if (flow.saved) parts.push(savedLine(flow.saved));
  const over = async () => {
    flow.request = await api.startLinkOver();
    flow.saved = null;
    draw();
  };
  const hint = el("p", "quiet hint", "Lost the answer, or your main computer says this request is turned off? ");
  hint.append(button("link", "Start over", () => step.run(over)));
  parts.push(hint);
  return parts;
}

function answerParts() {
  const open = async () => {
    const count = await api.openLinkAnswer(flow.answer);
    hooks.report(
      count > 0
        ? "Linked. Your journals are on their way. Delete the answer now."
        : "Done. There was nothing new to get. Delete the answer now.",
    );
    const { opened } = flow;
    close();
    opened();
  };
  const browse = () => api.browseLinkFile("answer");
  return [
    pathRow("answer", "The folder it is in, or the file", "Open answer", open, browse, true),
    privateHint(),
  ];
}

// Both computers say this (SPEC §4.4).
export function privateHint() {
  return el("p", "quiet hint", "The answer holds no keys, but it shows that all these identities are you. Delete it once this is done.");
}

export function savedLine(path) {
  const line = el("p", "note");
  line.append("Saved as ", el("strong", "", path));
  return line;
}

// `browse()` resolves to the path you picked, or null. With `atOnce`,
// picking is enough: no need to press the button too.
function pathRow(key, placeholder, label, run, browse, atOnce) {
  const box = el("input", "title-box");
  box.placeholder = placeholder;
  box.autocomplete = "off";
  box.spellcheck = false;
  box.value = flow[key];
  box.addEventListener("input", () => {
    flow[key] = box.value;
  });
  box.addEventListener("keydown", (event) => {
    if (event.key === "Enter") step.run(run);
  });
  const row = el("div", "form-buttons");
  const picked = (path) => {
    flow[key] = path;
    if (atOnce) step.run(run);
  };
  row.append(
    box,
    browseButton(box, browse, picked),
    button("send", label, () => step.run(run)),
  );
  return row;
}

// Journals not here yet, and why, as far as we know.
export function waitingList(waiting) {
  const rows = waiting.map((journal) => {
    const row = el("div", "device");
    row.append(el("span", "", journal.name || "A journal"));
    row.append(el("span", "meta", journal.why ? `Not yet: ${journal.why}` : "Looking for it…"));
    return row;
  });
  rows.push(el("p", "quiet hint", "They come from whoever has them and is online. The first sync can take a few minutes. This app keeps trying while it is open."));
  return rows;
}

function leave() {
  step.leave(() => {
    const { back } = flow;
    close();
    back();
  });
}

function close() {
  flow = null;
  state.setupOpen = false;
}

function buttonRow(buttons) {
  const row = el("div", "form-buttons");
  for (const [label, run, kind] of buttons) row.append(button(kind, label, run));
  return row;
}
