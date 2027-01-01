// One step at a time, for pages that must not be left halfway: a second
// click does nothing, and leaving waits until the step is done.

import { button } from "./dom.js";
import { act, hooks } from "./hooks.js";

export function oneStep() {
  let busy = false;
  const once = async (work) => {
    if (busy) return;
    busy = true;
    try {
      await work();
    } finally {
      busy = false;
    }
  };
  return {
    // Run a click's work, unless a step is running.
    run: (work) => act(once(work)),
    // Go somewhere else, unless a step is running.
    leave: (go) => {
      if (busy) hooks.report("One moment, this is still working.");
      else go();
    },
  };
}

// "Browse…" next to `box`. `pick()` opens the system's window and resolves
// to a path, or null; `then(path)` runs with it. On Linux you can leave the
// page while that window is open. Then the pick is dropped.
export function browseButton(box, pick, then) {
  let open = false;
  const browse = async () => {
    if (open) return;
    open = true;
    try {
      const path = await pick();
      if (path && box.isConnected) {
        box.value = path;
        then(path);
      }
    } finally {
      open = false;
    }
  };
  return button("link", "Browse…", () => act(browse()));
}
