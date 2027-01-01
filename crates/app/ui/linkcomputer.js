// The main computer's side of linking (SPEC §4.4): open a request, check
// its picture, pick journals, and save the answer. Adding journals later
// starts at picking them.

import * as api from "./api.js";
import { button, el } from "./dom.js";
import { act, hooks } from "./hooks.js";
import { privateHint, savedLine } from "./linkpage.js";
import { secretBox, showToggle } from "./secret.js";
import { forgotLink } from "./setuppage.js";
import { sigil } from "./sigil.js";
import { browseButton, oneStep } from "./steps.js";
import { state } from "./state.js";

let page = null;
// { step, path, shown, adding, name, journals, picked, folder, answer, back }
let flow = null;
const step = oneStep();

export function setUp(pageNode) {
  page = pageNode;
}

// The part of your own page that lists them.
export function linkedBox(computers, back) {
  const box = el("div", "petname-form");
  box.append(el("h2", "", "Linked computers"));
  box.append(el("p", "quiet hint", "Other computers of yours, as the same person. This one is your main computer: it holds your 24 words."));
  if (computers.problem) {
    box.append(el("p", "warning-text", computers.problem));
    return box;
  }
  for (const computer of computers) {
    const row = el("div", "device");
    row.append(
      sigil(computer.key_sigil),
      el("span", "", computer.name),
      button("link", "Add journals", () => act(startAdd(computer, back))),
    );
    box.append(row);
  }
  const row = el("div", "form-buttons");
  row.append(button("send", "Link another computer", () => startLinkOther(back)));
  box.append(row);
  return box;
}

function startLinkOther(back) {
  state.setupOpen = true;
  flow = { ...fresh(back), step: "open" };
  draw();
}

async function startAdd(computer, back) {
  const journals = await api.journalsToLink(computer.request);
  state.setupOpen = true;
  flow = { ...fresh(back), step: "pick", adding: true, shown: computer, name: computer.name };
  pickFrom(journals);
  draw();
}

function fresh(back) {
  return { path: "", shown: null, adding: false, name: "", journals: [], picked: new Set(), folder: "", answer: null, back };
}

// Journals the other computer likely has start unticked.
function pickFrom(journals) {
  flow.journals = journals;
  flow.picked = new Set(journals.filter((j) => !j.has).map((j) => j.id));
}

function draw() {
  // You went to another page while a step ran.
  if (!state.setupOpen) return;
  const steps = { open: openStep, pick: pickStep, saved: savedStep };
  const view = el("div", "setup-page");
  view.append(...steps[flow.step]());
  page.replaceChildren(view);
  window.scrollTo(0, 0);
}

function openStep() {
  const open = async () => {
    flow.shown = await api.previewLink(flow.path);
    flow.name = flow.shown.known_as ?? "";
    flow.folder = folderOf(flow.shown.file);
    pickFrom(await api.journalsToLink(flow.shown.request));
    flow.step = "pick";
    draw();
  };
  const box = textBox("path", "The folder it is in, or the file");
  box.addEventListener("keydown", (event) => {
    if (event.key === "Enter") step.run(open);
  });
  const row = el("div", "form-buttons");
  // Picking a file is enough; no need to press Open too.
  const picked = (file) => {
    flow.path = file;
    step.run(open);
  };
  row.append(button("send", "Open request", () => step.run(open)), button("link", "Cancel", leave));
  return [
    el("h1", "", "Link another computer"),
    el("p", "", "On the other computer, open the app and pick “Link to my other computer”. Save its link request on a USB stick or a disk both can see. Then open it here."),
    withBrowse(box, () => api.browseLinkFile("request"), picked),
    row,
  ];
}

function pickStep() {
  const { shown } = flow;
  const parts = [el("h1", "", flow.adding ? `Add journals to ${flow.name}` : "Is this your computer?")];
  if (!flow.adding) parts.push(...whoParts(shown));
  parts.push(el("h2", "", "Journals to share with it"));
  if (flow.journals.length === 0) parts.push(el("p", "quiet", "None are open right now."));
  for (const journal of flow.journals) parts.push(journalRow(journal));
  parts.push(
    el("h2", "", "Save the answer"),
    folderRow(),
    ...sendParts(),
  );
  return parts;
}

function whoParts(shown) {
  const key = el("div", "pair-key");
  key.append(sigil(shown.key_sigil, "big"), el("strong", "", shown.key_name));
  const parts = [
    key,
    el("p", "warning-text", "Only go on if the other computer shows the same picture and name. Saying yes lets it post as you for a year. You can turn it off here at any time."),
  ];
  if (shown.known_as) {
    parts.push(el("p", "", `You linked this one before, as ${shown.known_as}.`));
  } else {
    parts.push(el("h2", "", "Your name for it"), textBox("name", "Like “laptop”. Only you see it.", 64));
  }
  return parts;
}

function journalRow(journal) {
  return checkRow(journal.name, flow.picked.has(journal.id), (on) => {
    if (on) flow.picked.add(journal.id);
    else flow.picked.delete(journal.id);
  }, sigil(journal.sigil));
}

function sendParts() {
  const secret = secretBox("Your passphrase");
  const send = async () => {
    flow.answer = await saveAnswer(secret.value);
    flow.step = "saved";
    if (!state.setupOpen) hooks.report(`The answer is saved as ${flow.answer}.`);
    draw();
  };
  secret.addEventListener("keydown", (event) => {
    if (event.key === "Enter") step.run(send);
  });
  const row = el("div", "form-buttons");
  row.append(
    button("send", flow.adding ? "Save answer" : "Yes, link it", () => step.run(send)),
    button("link", "Cancel", leave),
  );
  return [secret, showToggle([secret]), row, forgotLink(() => {
    state.setupOpen = true;
    draw();
  })];
}

function saveAnswer(passphrase) {
  const plan = { journals: [...flow.picked], folder: flow.folder };
  if (flow.adding) return api.addLinkedJournals(flow.shown.request, plan, passphrase);
  return api.linkComputer(flow.shown.file, flow.shown.request, flow.name, plan, passphrase);
}

function savedStep() {
  const { answer } = flow;
  const parts = [el("h1", "", "The answer is ready"), savedLine(answer)];
  const row = el("div", "form-buttons");
  row.append(button("send", "Done", leave));
  parts.push(
    el("p", "", flow.adding
      ? "On the other computer, pick “Add journals” and open it."
      : "On the other computer, go back to “Link to my other computer” and open it."),
    el("p", "", "Leave this app open until it has synced, so others hear of your new device."),
    privateHint(),
    row,
  );
  return parts;
}

function folderRow() {
  const box = textBox("folder", "Folder to save it in");
  return withBrowse(box, api.browseFolder, (folder) => {
    flow.folder = folder;
  });
}

function withBrowse(box, pick, then) {
  const row = el("div", "form-buttons");
  row.append(box, browseButton(box, pick, then));
  return row;
}

function textBox(key, placeholder, max) {
  const box = el("input", "title-box");
  box.placeholder = placeholder;
  box.autocomplete = "off";
  box.spellcheck = false;
  if (max) box.maxLength = max;
  box.value = flow[key];
  box.addEventListener("input", () => {
    flow[key] = box.value;
  });
  return box;
}

function checkRow(label, on, change, picture) {
  const box = el("input");
  box.type = "checkbox";
  box.checked = on;
  box.addEventListener("change", () => change(box.checked));
  const row = el("label", "choice");
  row.append(box);
  if (picture) row.append(picture);
  row.append(el("span", "", label));
  return row;
}

// The folder a file is in, on Windows too.
function folderOf(file) {
  const end = Math.max(file.lastIndexOf("/"), file.lastIndexOf("\\"));
  return end > 0 ? file.slice(0, end) : file;
}

function leave() {
  step.leave(() => {
    const { back } = flow;
    flow = null;
    state.setupOpen = false;
    back();
  });
}
