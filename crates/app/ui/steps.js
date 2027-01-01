// One step at a time, for pages that must not be left halfway: a second
// click does nothing, and leaving waits until the step is done.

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
