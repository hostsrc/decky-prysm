/**
 * Keep the device awake while someone is watching (the keep_awake setting).
 *
 * Steam decides when to suspend, for its idle timer and the power button, in
 * SuspendResumeStore.OnSuspendRequest. That returns early while
 * m_cSuspendBlockers > 0, before it pauses games or blanks the screen.
 * BlockSuspendAction() adds one blocker and returns the function that removes
 * it. Checked in the Steam client on a Steam Deck, December 2026.
 *
 * v0.3.0 used a logind sleep block instead: logind refused the suspend, but
 * Steam had already blanked the screen and stayed black until woken.
 */

type SuspendResumeStore = { BlockSuspendAction?: () => () => void };

let release: (() => void) | null = null;

/** Take or drop Steam's suspend blocker. Returns whether it is held. */
export function setKeepAwake(on: boolean): boolean {
  if (on && !release) {
    const store = (window as unknown as { SuspendResumeStore?: SuspendResumeStore }).SuspendResumeStore;
    if (typeof store?.BlockSuspendAction === "function") {
      release = store.BlockSuspendAction();
    }
  } else if (!on && release) {
    release();
    release = null;
  }
  return release !== null;
}
