# The Modem tab

Part of the [full README](README-full.md#the-modem-tab). What the phone's radio does, and - with root, on
Pixels whose modem takes it - AT to the modem.
[SECURITY: the modem's hard limits](../SECURITY.md#the-modems-hard-limits).

## Contents

[Without root](#without-root) · [The AT terminal](#the-at-terminal) · [The model decides](#the-model-decides) ·
[The Pixel table](#the-pixel-table) · [The gate](#the-gate)

## Without root

Any phone:

- SIMs, operator (name, MCC-MNC), network type (2G to 5G, NSA said), roaming, SIM state, registration,
  signal (RSRP, RSRQ, SINR, RSSI, NR SS values) with a history graph, serving and neighbour cells where
  Android lists them.
- From `dumpsys telephony.registry`, the `gsm.*` properties and the companion's `telephony.info`
  (protocol 2 revision 5; READ_PHONE_STATE only: no identifier, no cell identities).
- Read every 2 s while the tab shows, never otherwise.

## The AT terminal

- **The AT terminal needs root** (Magisk, for example - see [Boot and root](BOOT-AND-ROOT.md) - or a
  userdebug build whose adbd runs as root). Without it Connect stays off.
  Why: Android has no API for raw AT and the modem's node is protected by SELinux. With root the
  channel opens by itself once when the tab is shown (setting; Magisk may ask on the phone); after
  a failure or Disconnect only a click connects. Without root, **Serial modems (this computer)**
  (a USB modem, or a phone's USB modem mode such as Samsung's) needs no root on the phone.
- Catalog **Run**, **Run the category** and profiles land in this terminal and its history as if
  typed. Entries without a ready invocation come in as a template with `<placeholders>`; a line
  with placeholders is never sent.
- With root, buddy relays the phone's own shell (`su -c`, mksh and toybox `cat`) to
  `/dev/umts_router` for one session: nothing installed; refused when another program has the node
  open.
- Never `/dev/umts_ipc*` (the RIL), `/dev/umts_dm0` (diagnostics) or `/dev/oem_ipc*`.
- **Serial modems (this computer)** talks to a serial modem here.

## The model decides

- Read: `ro.product.device`, `ro.product.model`, `ro.soc.model`, `ro.board.platform` and
  `gsm.version.baseband` (`g5123b-...` Exynos 5123, `g5300q-...` Exynos 5300, `g7250-...` the
  Snapdragon 765G's modem).
- The baseband wins where it and the table differ (the tab says so). **Model and modem** shows model,
  SoC, modem, baseband, the AT transport and why.

| Pixels | Modem | Support |
|---|---|---|
| **Pixel 6 - 8 (Tensor G1 - G3)** | Samsung Exynos (Shannon); text AT on `/dev/umts_router` (IPC_RAW on BT_DUN), confirmed by the GS101 and Zuma device trees and the GS201 configuration | supported, as root |
| **Pixel 9 / 9a (Tensor G4)** | Exynos 5400 (9a: 5300), same driver family, no G4 firmware analysed | "unverified", only with "try anyway" |
| **Pixel 10 (Tensor G5)** | MediaTek modem, not researched | not supported |
| **Pixel 1 - 5a (Qualcomm)** | QMI, no text AT node on the phone; a rooted phone in a USB modem configuration may show a serial modem on this computer | not on the phone |
| **Pixel Tablet** | no cellular modem | - |

## The Pixel table

Android 10 to 17 (API 29 - 37). `crates/buddy-modem/src/pixel.rs` has the same; a test keeps them
equal.

| Model | Codename | SoC | Modem | AT channel | Status |
|---|---|---|---|---|---|
| Pixel | `sailfish` | Qualcomm Snapdragon 821 (MSM8996) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel XL | `marlin` | Qualcomm Snapdragon 821 (MSM8996) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 2 | `walleye` | Qualcomm Snapdragon 835 (MSM8998) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 2 XL | `taimen` | Qualcomm Snapdragon 835 (MSM8998) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3 | `blueline` | Qualcomm Snapdragon 845 (SDM845) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3 XL | `crosshatch` | Qualcomm Snapdragon 845 (SDM845) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3a | `sargo` | Qualcomm Snapdragon 670 (SDM670) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3a XL | `bonito` | Qualcomm Snapdragon 670 (SDM670) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4 | `flame` | Qualcomm Snapdragon 855 (SM8150) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4 XL | `coral` | Qualcomm Snapdragon 855 (SM8150) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4a | `sunfish` | Qualcomm Snapdragon 730G (SM7150) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4a (5G) | `bramble` | Qualcomm Snapdragon 765G (SM7250) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 5 | `redfin` | Qualcomm Snapdragon 765G (SM7250) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 5a | `barbet` | Qualcomm Snapdragon 765G (SM7250) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 6 | `oriole` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 6 Pro | `raven` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 6a | `bluejay` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 7 | `panther` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 7 Pro | `cheetah` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 7a | `lynx` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel Fold | `felix` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel Tablet | `tangorpro` | Google Tensor G2 (GS201) | none (no cellular modem) | none | not supported |
| Pixel 8 | `shiba` | Google Tensor G3 (Zuma) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 8 Pro | `husky` | Google Tensor G3 (Zuma) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 8a | `akita` | Google Tensor G3 (Zuma) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 9 | `tokay` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9 Pro | `caiman` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9 Pro XL | `komodo` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9 Pro Fold | `comet` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9a | `tegu` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 10 | `frankel` | Google Tensor G5 | MediaTek T900 | none | not supported |
| Pixel 10 Pro | `blazer` | Google Tensor G5 | MediaTek T900 | none | not supported |
| Pixel 10 Pro XL | `mustang` | Google Tensor G5 | MediaTek T900 | none | not supported |
| Pixel 10 Pro Fold | `rango` | Google Tensor G5 | MediaTek T900 | none | not supported |

The model knowledge comes from the author's Pixel modem research (pixel-at-tool's support matrix and
transport analysis, its firmware audit of the g5123b and g5300q builds, and lexipwn NG's device check -
a fork of Luxferre's Lexipwn).

## The gate

On the window's side and again on the worker right before the write:

| Commands | Rule |
|---|---|
| read-only | run; sensitive ones (IMEI, IMSI, ICCID reads) with the answer hidden until **Reveal** |
| active, dangerous, unknown | ask: the serial typed, the identity read when the question opens and checked again before the command goes; each journaled (command masked, how it ended, never the answer) |
| destructive, every USSD code | always ask, in Research Mode too; a destructive command is never part of a batch |
| **never sent, in any mode** | commands that write an IMEI, MEID, serial number or MAC address; raw NV writes (`AT+GOOGSETNV` in every form); the modem's factory mode (`AT+GOOGSETFTM`'s set form) |

- Writing devinfo and switching boot modes are not offered; reading devinfo and exporting the report
  (TXT, JSON) is.
- **Research Mode:** a switch of this session (never saved, off at every start and for a returning
  phone) with a red banner: unmasks and skips the question for active, dangerous and unknown commands.
  Destructive commands and USSD still ask; the never-sent list stays.
- **Privacy mode** masks IMEI, IMSI, ICCID, phone numbers and cell ids (and area codes) on screen, in
  copies and masked exports - Reveal and Research Mode do not lift it. Logs never hold them.
- **Also:** the research catalog of 1,269 commands (search, categories, risk and evidence levels,
  details, profiles), SMS PDUs (encode, decode, send in PDU mode - asked) and USSD.
