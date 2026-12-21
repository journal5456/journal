import { el } from "./dom.js";

// Themes pick the colors. Looks pick the shape: corners, spacing, fonts.
// Any look works with any theme.
const THEMES = [
  { id: "dark", name: "Dark" },
  { id: "light", name: "Light" },
  { id: "nord", name: "Nord" },
];
const LOOKS = [
  { id: "classic", name: "Classic" },
  { id: "soft", name: "Soft" },
  { id: "paper", name: "Paper" },
];
const THEME_KEY = "journal-theme";
const LOOK_KEY = "journal-look";
let activeTheme = "dark";
let activeLook = "classic";

function readSaved(key, list, storage) {
  try {
    const saved = (storage ?? globalThis.localStorage).getItem(key);
    return list.some((entry) => entry.id === saved) ? saved : list[0].id;
  } catch {
    return list[0].id;
  }
}

function save(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // The choice still applies for this session when storage is unavailable.
  }
}

export function readTheme(storage) {
  return readSaved(THEME_KEY, THEMES, storage);
}

export function readLook(storage) {
  return readSaved(LOOK_KEY, LOOKS, storage);
}

export function applySavedTheme() {
  activeTheme = readTheme();
  document.documentElement.dataset.theme = activeTheme;
}

export function applySavedLook() {
  activeLook = readLook();
  document.documentElement.dataset.look = activeLook;
}

function applyTheme(theme) {
  if (!THEMES.some((entry) => entry.id === theme)) return;
  activeTheme = theme;
  document.documentElement.dataset.theme = theme;
  save(THEME_KEY, theme);
}

function applyLook(look) {
  if (!LOOKS.some((entry) => entry.id === look)) return;
  activeLook = look;
  document.documentElement.dataset.look = look;
  save(LOOK_KEY, look);
}

function picker(labelText, list, current, onPick) {
  const label = el("label", "theme-choice", labelText);
  const choice = el("select", "");
  for (const entry of list) {
    const option = el("option", "", entry.name);
    option.value = entry.id;
    choice.append(option);
  }
  choice.value = current;
  choice.addEventListener("change", () => onPick(choice.value));
  label.append(choice);
  return label;
}

export function themeSection() {
  const box = el("section", "petname-form theme-settings");
  box.append(el("h2", "", "Appearance"));
  box.append(el("p", "quiet hint", "Choose the colors for this computer."));
  box.append(picker("Theme", THEMES, activeTheme, applyTheme));
  box.append(picker("Look (trying out)", LOOKS, activeLook, applyLook));
  return box;
}
