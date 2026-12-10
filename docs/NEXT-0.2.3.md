# For 0.2.3

Left from the 0.2.2 confirmation reviews, on purpose (none blocks 0.2.2).

## C3-3: `setup::find` callers without a cancel; a failed read-back shown as "not trusted"

- **Where:** `src/companion_status.rs` (the status probe, "Test", opening a
  switch), `src/modem.rs` (`companion_session`), `src/export/mod.rs`
  (`connect`) call `setup::find`, which passes `Cancel::new()`; their jobs set
  no ambient scope. `crates/buddy-companion/src/setup.rs` (`find_with`) maps a
  failed certificate read-back to `SetupError::NotTrusted`.
- **Effect:** on a phone with a companion release known by its signed sums
  only, these jobs can't be stopped while its APK is read back (bounded at
  60 s, `helper_source::CERT_READ_WITHIN`). A read that fails or runs out of
  time (a large APK over slow ADB Wi-Fi, a waiter that takes over another's
  read with little time left) shows an official release as "not a known
  release" until the next try.
- **Fix:** give these jobs a cancel and call `find_with`; map a read-back
  that failed (not a certificate mismatch) to a retryable error, not
  `NotTrusted`.

## C3-1 (optional hardening): the `dumpsys` credit and the first typing after a click

On a slow phone (`dumpsys window` over about 1 s) the first typing after a
click, and the click, can go up to 2.5 s late - possibly into an app that
came to the front in between (docs/SPEC.md, "Input on a slow phone"). Credit
a first, unbound piece, or a tap, only when a look from *before* the input
exists and shows the same app as the look that let it go; otherwise keep its
own 1 s. To have such a look after a pause, keep a slow front watch (every
1-2 s) running while the view has the keyboard focus.

## Info from review 3

- The front watch marks a look `by_companion` when the companion was asked,
  also where its call failed and `dumpsys` answered (no credit); `own_screen`
  credits that fallback (C2-3). Harmless, but not the same rule.
