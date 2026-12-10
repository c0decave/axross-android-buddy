# Fastboot, boot and root

Part of the [full README](README-full.md#boot-and-root) - read its **warning** first. Pins and hard
limits: [SECURITY: boot and root](../SECURITY.md#boot-and-root).

## Contents

[Fastboot](#fastboot) · [The wizards](#the-wizards) · [Relock check](#relock-check) · [Magisk](#magisk) ·
[Never built, tested against fakes](#never-built-tested-against-fakes)

## Fastboot

Phones in bootloader mode appear in the list, through the platform's `fastboot` (taken from an
absolute path only, never the current folder).

- **What:** restart, active slot, flash (image checked: not a ZIP, a valid sparse header, not larger
  than the partition, boot/vbmeta headers), boot an image once, erase, format. Unlock and lock open
  their [wizards](#the-wizards); a lock without the relock check is refused.
- **Every change is asked.** Erase, format, lock/unlock, flashing outside the safe list, both slots, or
  an image with warnings need the phone's **serial typed**.
- **Right before the run** the phone is read again (same product, serial, lock state, slot, the only
  phone with its serial, same USB port, image file unchanged); otherwise nothing runs.
- **Journaled:** each change's last line says how it ended, with a random token; earlier changes are
  listed at start-up, one that never ended is flagged.
- Closing the window during a write asks first ("Keep waiting" is the default); a flash left running
  keeps its journal.

## The wizards

The **Boot and root** tab lists the wizards. A wizard belongs to one phone and follows it into fastboot
mode and sideload. Nothing runs on the window's thread. Every step that writes or erases asks first,
through the program's gates:

- gate B over ADB (the phone read again right before);
- the fastboot question (product, serial, lock state, slot, USB port, image file unchanged) with the
  **serial typed** for anything that erases or weakens the phone;
- for a plan (factory image, GSI) one typed question listing every step.

| Wizard | What it does | Guards |
|---|---|---|
| **Unlock the bootloader** | reads "OEM unlocking" (`sys.oem_unlock_allowed`), offers a backup first, restarts into the bootloader, asks `fastboot flashing get_unlock_ability`, runs `fastboot flashing unlock`; you confirm on the phone (volume keys, power); then the **orange** boot warning at every start | typed serial; stops at `get_unlock_ability: 0` - nothing gets around that |
| **Relock the bootloader (stock check)** | locks only over the maker's unchanged, verified software | see below; the phone asks again and erases everything |
| **Root with Magisk (Pixel first)**, **Root again after an update** | takes `init_boot.img` (Pixel 7+) or `boot.img` from the factory image of exactly the running build, installs Magisk, has it patch the image, flashes the patch | see below |
| **TWRP (start once)** | looks the code name up in TWRP's official device list (every Pixel from the 6 on has none) and starts TWRP with `fastboot boot`, never flashed | SHA-256 from twrp.me required; the `.asc` signature is **not** checked here (`gpg --verify` it yourself) |
| **Install an OTA package (sideload)** | checks the package (SHA-256 if given; `pre-device` against the phone), restarts into sideload, sends it with adb's host protocol (old protocol as fallback), progress and Stop | the phone checks the signature; an unplug or Stop installs nothing |
| **Flash a factory image** | Google's flash-all step by step: reads the ZIP (bootloader, radio, `image-*.zip`, `android-info.txt`), flashes bootloader and radio with restarts, then `fastboot update` (dynamic partitions through fastbootd) | refuses another product, an unmet `require`, parts that disagree, a locked bootloader, a bootloader going back (anti-rollback). **The wipe is off** unless chosen. Stop only between steps; a plan journal and **Resume** |
| **GSI and Dynamic System Updates** | a GSI beside the installed system via Android's DSU installer (nothing wiped; a restart without it goes back), or flashed to system in fastbootd on an unlocked bootloader | vbmeta with verity/verification off and the wipe only when ticked |
| **Root extras** (rooted phones) | Magisk modules listed, on/off, removed at next restart; an app's full backup (APKs and `/data/data/<package>` via `su`, app stopped, kept in a folder only you can read) and restore | asked; restore behind the typed serial, only that app's backup (`meta.json`), only archive members inside the app's folder, extracted aside, swapped in last; system apps refused |

## Relock check

- **The phone:** a `user` build with `release-keys`, `ro.debuggable` 0, dm-verity enforcing (a vbmeta
  flashed with `--disable-verity`/`--disable-verification` shows), a vbmeta digest reported, no trace
  of Magisk, KernelSU or APatch (apps, `su` binaries, properties, mounts), "OEM unlocking" still on.
- **The factory image** of the running build is needed: its device, build and **vbmeta digest** are
  compared with the phone's (`ro.boot.vbmeta.digest`, as `avbtool calculate_vbmeta_digest` computes
  it).
- **In fastbootd** the current slot's boot images (boot, init_boot, vendor_boot, vendor_kernel_boot,
  dtbo, recovery) are fetched and compared - an unreadable one refuses the lock.
- A change in the Fastboot pane after the check makes it stale.
- An expert override exists only behind the typed phrase "I accept the brick risk".

## Magisk

- **The exact build** (`ro.build.fingerprint`, `ro.build.id`) must match the factory image (another
  device or build refused; Google's SHA-256 checked when given; an OTA's `payload.bin` is not taken
  apart).
- **The Magisk app** (GitHub release on a click, or your file) is installed only when its **SHA-256 is
  the pinned one** and it is **signed with Magisk's pinned certificate** (v2/v3 verified).
- **Patching:** the image is copied to Download, Magisk opens ("Install → Select and Patch a File").
  The patched image is taken only if
  - made after the copy by the Magisk app (the media store names its maker), and
  - a Magisk patch of exactly that image (same header and kernel, another ramdisk; on a legacy
    system-as-root phone with an uncompressed kernel, Magisk's `skip_initramfs` patch too).
- Maker, time and SHA-256 are shown. Flashed to the active slot (or both) behind the fastboot
  question.
- **Limits:**
  - Android 9 and older can't name a Download file's maker (check the file name against Magisk's
    output);
  - an init_boot image has no kernel, so there the header is compared and the owner check (Android
    13+) binds it to Magisk;
  - a legacy system-as-root phone with a compressed kernel (Pixel 3/3a) is refused.
- **After an OTA:** Magisk's own "Install to Inactive Slot" before restarting, or the same steps with
  the new build's image. KernelSU and APatch: follow their own guides.

## Never built, tested against fakes

- **Never built, on purpose:** FRP bypass, carrier-unlock work-arounds, anything that gets around
  `get_unlock_ability` 0, EDL or emergency flashing, IMEI/serial/NV writes, modem FTM switching.
- **Tested against fakes:** every wizard runs against fake phones, a fake fastboot and fake factory
  images. A real phone is needed to be sure of its own confirmation screens, restart timing, `fastboot
  fetch` (allowed by few production bootloaders) and DSU on a given release.
