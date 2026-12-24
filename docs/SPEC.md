# 05 — Headphone Companion (working name: **Budkeeper**)

> One Linux app to control wireless headphones from many brands: noise-cancelling modes, EQ, battery, and device settings.
> **Language:** Rust

---

## 1. Summary

**Problem.** Sony, Bose, Jabra, Samsung, Apple and others ship companion apps only for phones (and sometimes Windows or macOS). On Linux, users get basic Bluetooth audio but can't change noise cancelling, EQ, or settings like auto-pause. Community projects exist, but each covers **one brand or model** with a different UI and quality level (e.g. Sony XM-series clients, GalaxyBudsClient, AirPods tools).

**Goal.** One polished GTK app with a **plugin per protocol family**, a shared UI built from capabilities, a tray battery indicator and global hotkeys.

**Why Rust.** `bluer` gives RFCOMM, L2CAP and GATT access to BlueZ. Strong typing helps keep the many binary protocols correct. One static binary is easy to package.

---

## 2. Scope

### MVP (protocol families)
1. **Sennheiser** Momentum Sport (the only model available for testing), Momentum 4, Accentum / Accentum Plus (RFCOMM, Qualcomm GAIA v3)
2. **Sony** WH-1000XM3/XM4/XM5/XM6, WF-1000XM4/XM5 (RFCOMM, framed protocol)
3. **Samsung Galaxy Buds** family (RFCOMM SPP)
4. **Apple AirPods / Beats** (L2CAP AAP: ANC modes, battery, ear detection)
5. **Bose** QC35 / QC35 II, QC45, QC Headphones, NC 700, QC Ultra 2 headphones (RFCOMM, BMAP protocol)

Features, where the device supports them: battery (per bud and case), ANC / ambient / off, ambient level, EQ presets and custom bands, auto-pause on removal, multipoint toggle, device name and firmware version (read-only).

### Later
- Jabra Elite, Nothing Ear, Soundcore.
- More Bose models (first-generation QC Ultra, earbuds) and Sennheiser Momentum True Wireless, once their commands are confirmed per model.
- Heart rate and body temperature from the Momentum Sport. It advertises the standard Bluetooth LE Heart Rate (`180D`) and Health Thermometer (`1809`) services, so this may need no vendor protocol.
- Global hotkey to cycle noise modes (GlobalShortcuts portal).
- "Auto profile": switch the noise mode by Wi-Fi network or calendar.
- A plugin SDK doc for community contributors.

### Non-goals
- **Firmware updates.** Too risky (bricking), and vendor-signed.
- System-wide EQ on the PC side (EasyEffects already does it well).
- Reverse-engineering new protocols ourselves in v1: build on documented community knowledge.

---

## 3. Architecture

```
┌─────────────────────────── budkeeperd (user service) ───────────────────────┐
│ DeviceWatcher ── bluer: connected devices, UUIDs, modalias (vendor/product) │
│        │                                                                    │
│        ▼                                                                    │
│ PluginRegistry ── match(DeviceInfo) → Box<dyn Plugin>                       │
│        │            ├─ sony::Plugin    (RFCOMM)                             │
│        │            ├─ galaxy::Plugin  (RFCOMM)                             │
│        │            ├─ apple::Plugin   (L2CAP PSM 0x1001)                   │
│        │            ├─ bose::Plugin    (RFCOMM, BMAP)                       │
│        │            └─ sennheiser::Plugin (RFCOMM, GAIA v3)                 │
│        ▼                                                                    │
│ Session per device: transport task ⇄ codec (frame/unframe) ⇄ state model   │
│        │                                                                    │
│ D-Bus API io.github.fagostini.Budkeeper.Daemon1: Devices(), Changed, Set*() │
└─────────────────────────────────────────────────────────────────────────────┘
        ▲                         ▲                        ▲
  budkeeper (GTK4 app)     budkeeper-tray (ksni)       portal GlobalShortcuts
```

### Plugin trait (sketch)
```rust
trait Plugin: Send {
    fn id(&self) -> &'static str;
    fn matches(info: &DeviceInfo) -> bool where Self: Sized;
    fn capabilities(&self) -> Capabilities;           // flags + named noise modes + ranges (EQ bands and gain, ambient levels)
    async fn connect(&mut self, dev: &bluer::Device) -> Result<()>;
    async fn refresh(&mut self) -> Result<DeviceState>;
    async fn set(&mut self, change: Setting) -> Result<()>;
    fn events(&mut self) -> BoxStream<'_, DeviceEvent>; // battery, mode changes from buttons
}
```
The UI renders only what `Capabilities` declares. It has no per-brand screens, just shared widgets: battery cards, mode selector, EQ editor, toggles.

---

## 4. Tech stack

| Crate / tool | Purpose |
|---|---|
| `bluer` (features `rfcomm`, `l2cap`, `bluetoothd`) | Device discovery and raw sockets |
| `tokio` | Async transport tasks |
| `bytes`, `nom` | Frame encoding and parsing |
| `zbus` | Daemon ↔ UI API |
| `gtk4`, `libadwaita` | UI (`relm4` wasn't needed for one window) |
| `ksni` | Tray with battery levels |
| `ashpd` | GlobalShortcuts portal. Not used: Cinnamon's portal doesn't offer it (checked Dec 2026), and `budkeeper cycle` works on any desktop. Revisit for the Flatpak |
| `serde`, `toml` | EQ presets saved per model |
| `insta` | Snapshot tests of decoded frames |

---

## 5. Project layout

> **Now (M3):** still one crate in `~/Projects/budkeeper`, with a shared library and two programs. `budkeeper` is the CLI and, as `budkeeper daemon`, the service with D-Bus API and tray. `budkeeper-app` is the window, a pure client of the service. `install.sh` installs or updates both. `tools/fake_service.py` simulates a second headset. The layout below is only needed if the crate gets too big. Add the `Plugin` trait with the second brand (M4).

```
budkeeper/
├─ crates/
│  ├─ budkeeper-core/      # Capabilities, Setting, DeviceState, Plugin trait
│  ├─ budkeeper-plugins/
│  │  ├─ sony/{mod.rs, frame.rs, commands.rs, models.rs}
│  │  ├─ galaxy/{...}
│  │  ├─ apple/{...}
│  │  ├─ bose/{...}
│  │  └─ sennheiser/{...}
│  ├─ budkeeperd/          # watcher, registry, sessions, D-Bus
│  └─ budkeeper-app/       # GTK UI + tray
├─ protocol-docs/        # one Markdown spec per family (our own write-up)
├─ fixtures/             # captured frames per model (hex + expected decode)
└─ tools/replay/         # fake device: replays fixtures over a socketpair
```

---

## 6. Key technical problems

### 6.1 Protocol knowledge and licensing
- Community projects documented these protocols, but their **code licenses differ** (GPL, MIT, unlicensed). Plan: write our own protocol spec in `protocol-docs/` from public documentation and observed behavior, implement it from scratch, and credit sources. Choose **GPL-3.0** for Budkeeper, so studying and porting GPL implementations is allowed where needed.
- The codec layer handles framing, escaping and ACK/retry generically; command definitions are data tables per model generation. Validated framings (community docs, Gadgetbridge as the main reference):
  - **Sony** (RFCOMM): `0x3E | type | seq | len (u32 BE) | payload | checksum | 0x3C`. Checksum = sum of bytes from `type` to the end of the payload, mod 256. Escape `0x3C/0x3D/0x3E` inside the frame as `0x3D, b & 0xEF`; unescape with `b | 0x10` (one project uses XOR 0xEF, which is wrong). `seq` is a single bit: ACK every frame with type `0x01` and `seq = 1 - received_seq`, or the headset retransmits about 5 times. **One request in flight at a time**: queue commands. Service UUIDs: v1 `96CC203E-…` (XM3 and older), v2 `956C7B26-d49a-4ba8-b03f-b17d393cb6e2` (XM4/XM5/XM6, WF series, LinkBuds); sources disagree on XM4, so probe both.
  - **Galaxy Buds** (RFCOMM): `0xFD | header (i16 LE: 1 + len(payload) + 2; bit 0x1000 = response, 0x2000 = fragment) | msgId | payload | CRC16-CCITT (LE, over msgId + payload) | 0xDD`. The standard SPP record answers only version and manager messages; the real control channel (e.g. 20) must be **found by probing**, because the SDP records lack protocol descriptors. Opening RFCOMM pages the buds: don't retry in a loop, or you create a link with no audio.
  - **AirPods** (AAP): L2CAP SEQPACKET on PSM `0x1001`; a handshake packet is required first. Example noise-control command: `04 00 04 00 09 00 0D [mode] 00 00 00` (01 off, 02 ANC, 03 transparency, 04 adaptive). Device advertises the AAP UUID `74ec2172-0bad-4d01-8f77-997b2be0722a`. The buds drop the channel when not worn (errno 110/112): reconnect on ear-detection events. **Permissions:** most projects add `setcap cap_net_raw,cap_net_admin+eip` to fix "Permission denied". But one reverse-engineering log (Ubuntu 24.04, BlueZ 5.72, AirPods Pro 2 and AirPods 3) opened PSM 0x1001 **without root** after setting `BT_SECURITY` to `BT_SECURITY_MEDIUM` (`setsockopt(SOL_BLUETOOTH=274, BT_SECURITY=4, level=2)`) and the receive MTU (`L2CAP_OPTIONS.imtu = 2582`). The kernel's L2CAP code checks a capability only when *binding* to PSM < 0x1001, not when connecting. So: set the security level and MTU first, and treat `CAP_NET_RAW` as a fallback for the native packages only (a Flatpak can't have it).
  - **Bose** (BMAP over RFCOMM): `fblock | function | flags | len (u8) | payload`, no checksum. `flags = device << 6 | port << 4 | operator`; operators: 0 SET, 1 GET, 2 SETGET, 3 STATUS, 4 ERROR, 5 START, 6 RESULT, 7 PROCESSING.
    - **Channel:** 2 on QC Ultra 2, usually 8 on the older models (9 seen on one QC Headphones unit). Try the model's known channel, then the others, using a harmless firmware GET (`00 05 01 00`).
    - **Setup quirks:** QC35 needs GET `00 01 01 00` first. NC 700 doesn't answer SETGET until notifications are enabled.
    - **Common commands:** battery GET `02 02 01 00`; EQ is 3 bands (bass, mid, treble), each -10..+10, via function `[1.7]`.
    - **Noise control differs by model**, so use a table per model: QC35 `[1.6]` (off/high/low); NC 700 `[1.5]` (level plus on/off); QC45 and QC Headphones use modes `[31.3]` and mode settings `[31.6]`; QC Ultra 2 uses modes `[31.3]` and live level `[31.10]`.
    - **Locked writes:** plain SET needs Bose's cloud authentication (error 5). SETGET and START work for many, but not all, functions. Don't try to bypass authentication: show a setting as read-only when its write is rejected.
  - **Sennheiser** (GAIA v3 over RFCOMM): `FF 03 | len (u16 BE, payload only) | vendor 04 95 | command (u16 BE) | payload`, no checksum. Response = command `| 0x0100`, notification = `| 0x0080`, error = `| 0x0180`.
    - **Channel:** look up SDP UUID `a2129ff3-081b-4c45-8afe-469d9c4842ec`. **Never probe channels:** on an Accentum, sending GAIA frames to the neighboring Apple iAP2 channel (14) reportedly powers the headset off.
    - **Commands (get / set):** battery `0603`; firmware `1201`; ANC on/off `1A05` / `1A04`; ANC sub-modes `1A01` / `1A00`; transparency level `1A03` / `1A02` (0-100); EQ config `1000`, EQ band `1002` / `1001` (5 bands, ±6 dB); on-head detection `0401` / `0400`; smart pause `080D` / `080C`. Subscribe to a feature's notifications with `0007 [feature]`.
    - **Momentum Sport** (read-only test, Dec 2026, firmware 3.18.51, no root): answers every GET tried, with the same framing. SDP lists **two** records with the GAIA UUID, on RFCOMM channels 1 and 2; both gave identical replies. BlueZ picks the channel through its Profile API. Writes for ANC (`1A04`), transparency (`1A02`) and EQ bands (`1001`) were confirmed by reading the value back. Subscribing (`0007`) immediately sends the current noise-control state; changes made on the earbuds themselves are not tested yet.

      | GET | Reply payload | Meaning |
      |---|---|---|
      | `1206` model | `4d 53 50 4f 52 54 31 20 47 72 61 70 68 69 74 65 00` | "MSPORT1 Graphite" |
      | `1201` firmware | `00 03 00 12 00 33` | 3.18.51 |
      | `0603` battery | `50 50 64` | 80%, 80%, 100%: left, right, case, per an analysis of Sennheiser's app. `ff` = not known yet, seen just after connecting |
      | `1A05` ANC | `01` | on |
      | `1A01` ANC sub-modes | `01 00 02 00 03 00` | 1 anti-wind, 2 comfort, 3 adaptive: all off |
      | `1A03` transparency | `00` | 0 |
      | `1000` EQ config | `05 c4 3c 00 00` | 5 bands, -6.0 to +6.0 dB |
      | `1002` EQ bands 0-4 | `00` each | flat |
      | `0401` on-head detection | `01` | on |
      | `080D` smart pause | `01` | on |

    - **Noise sub-modes** (`1A00 [mode, value]`): anti-wind 0 off, 1 max, 2 auto (three projects agree); adaptive 0 / 1. **The earbuds store any value, even invalid ones, so reading a value back does not prove it has an effect.**
      - Adaptive holds transparency at 0, and a level set meanwhile is accepted but ignored. Turn adaptive off first.
      - On the Momentum Sport, Sennheiser's app reportedly offers only ANC, Outdoor (anti-wind 1) and Transparency (`1804 [1]`), with no adaptive or auto anti-wind. Setting `1804` on moves the `1A02` level to 100, and a level of 60 turns `1804` off again. **Only `1804` works:** setting the level leaves `1804` at 0 and is inaudible, while `1804 [1]` clearly lets outside sound in (listening tests, 22 Dec 2026). Turning noise cancelling on resets `1804` to 0. A change takes up to 0.4 s to apply, and is announced (`1885`) only after subscribing to feature 12.
      - **Touch lock** `1607` / `1606` (1 = touch off): the Momentum Sport reads, sets and announces it (`1687`, feature 11). Sennheiser's app reportedly uses a different, undocumented setting (`Touch_Locked`) for this model, but `1606 [0]` did make touch respond again (checked on the earbuds, 22 Dec 2026).
      - **Taps on the Momentum Sport** (manual defaults): single tap does nothing, 2x = play/pause, 3x left = cycle ANC, Anti-wind, Transparency. Recorded 22 Dec 2026: each step is announced (`1A81` for anti-wind, `1885` for transparency) and Budkeeper follows within about a second. Transparency by tap leaves ANC and anti-wind reported as on. `168A [side?, taps]` also fires per tap. One earlier attempt by the user did not follow; not reproduced.
      - **Noise mode selector** (built 22 Dec 2026, released in v0.1.3): on the Momentum Sport, window, tray and `budkeeper mode anc|wind|transparency|off` offer one choice instead of separate switches. Transparency also keeps ANC on, as a triple tap does. Models with transparency levels keep the separate controls. The window's mode menu and following a triple tap were confirmed on the earbuds (23 Dec 2026).
      - **Transparency strength:** the manual says low, medium and high are adjustable in the app on this model. `1A02` has no audible effect; the command is `1802`, see below.
      - **Transparency strength** `1803` / `1802` (1 to 100): separate from the on/off switch `1804` and kept while transparency is off. Audibly different at 1, 50 and 100 on the Momentum Sport (listening test, 23 Dec 2026). Budkeeper offers low, medium and high with those values (released in v0.1.4). The levels match Sennheiser's app (user check, 23 Dec 2026). The difference is only audible with noise cancelling (`1A04`) on underneath (comparison by ear, 23 Dec 2026), so Budkeeper turns that on when turning transparency on or changing its strength. Confirmed by ear from Budkeeper's window (23 Dec 2026).
      - **Wear state** `0402` (2 = not worn, 3 = worn, per earbud): with both earbuds not worn, `1804` went back to 0 within about 0.4 s in every test (23 Dec 2026). Test transparency only while wearing them.
      - **Battery** `0603` is left, right, case, according to an analysis of Sennheiser's app. The labels match the app on the Momentum Sport (user check, 23 Dec 2026).
    - **Per-model differences:** the transparency scale differs on Accentum Plus. Multipoint commands are in the `14xx` range, but their payloads are not confirmed: leave multipoint out until they are.
- **Source licenses:** Gadgetbridge is AGPL-3.0, and some Sennheiser projects state no license. Use those as references for protocol facts only; don't port their code.

### 6.2 Device detection
Match on Bluetooth **modalias** (vendor/product ID), advertised service UUIDs (vendor RFCOMM UUIDs) and name patterns as a last resort. Unknown device from a known vendor → try the family plugin in read-only mode and offer "report this device".

Do **not** identify Bose by the UUID `00000000-deca-fade-deca-deafdecacaff`, although one Bose tool filters on it: Sennheiser headsets advertise the same UUID for Apple iAP2. Require a Bose vendor ID in the modalias before opening any channel, and never probe channels on an unidentified device.

The modalias can be missing: BlueZ 5.72 reports none for the Momentum Sport. For Sennheiser, match on the GAIA service UUID, then read the model with GET `1206`.

### 6.3 Sharing the link with the audio stack
- Control channels (RFCOMM/L2CAP) run alongside A2DP audio. Open them only while the device is connected for audio, and close them cleanly on disconnect so they don't block audio reconnects.
- Some devices allow only one control client: if the phone app is also connected, show "device busy, close the phone app".

### 6.4 Safety
- Only send commands listed in the plugin tables. Never send raw frames from the UI.
- Writes are rate-limited (EQ slider drags are debounced to 150 ms).
- No firmware or factory-reset commands.

---

## 7. Milestones

| # | Milestone | Exit criteria |
|---|---|---|
| M1 | Core + Sennheiser plugin (Momentum Sport) | Battery, ANC, transparency level and EQ from a CLI on real earbuds; supported commands recorded as fixtures. **Done Dec 2026** |
| M2 | Daemon + D-Bus + tray | Tray shows battery; mode change from the tray works. **Done Dec 2026** (Cinnamon). Starts at login on Cinnamon (confirmed after a restart, 24 Dec 2026). |
| M3 | GTK app (capability-driven UI) | Same UI works for the Momentum Sport and a simulated second device, with no brand-specific widgets. **Done Dec 2026** |
| M4 | Sony plugin (XM4/XM5) | Battery, ANC/ambient, EQ presets |
| M5 | Galaxy Buds plugin | Buds 2 / Buds2 Pro / Buds3 Pro: battery, ANC, EQ, touch lock |
| M6 | AirPods plugin | AirPods Pro 2 / Max: battery per bud and case, noise modes |
| M7 | Bose plugin | QC45 or QC Ultra 2, plus one older model: battery, noise modes, EQ where writable; locked settings shown read-only |
| M8 | Global hotkey + presets | Hotkey cycles modes; per-device presets saved. **Done Dec 2026** as `budkeeper cycle`, bound in the desktop's own keyboard settings, and EQ presets per model in `~/.config/budkeeper/presets.toml` |
| M9 | Flatpak + Flathub. 🟡 v0.1.4 published on [GitHub](https://github.com/fagostini/Budkeeper) (22 Dec 2026); no Flatpak yet, see 9.1 | Installable; plugin contributor guide published |

M4 to M7 have no test hardware here. They can pass replay tests, but need a community tester to meet their exit criteria. M8 and M9 don't depend on them and can ship first.

---

## 8. Testing strategy
- **Unit:** codec round-trips (encode → decode is identity), escaping edge cases, checksum, malformed-frame fuzzing (`cargo-fuzz`).
- **Replay tests:** `tools/replay` acts as a fake device over a socketpair, replaying captured fixture sessions. Plugins are tested end-to-end in CI without hardware.
- **Hardware (manual):** a test matrix per release covering owned devices. Community testers report results in a device-status table (`docs/devices.md`), with "verified / partial / untested" per model.
- **Regression:** each bug report from a user must come with a captured fixture that reproduces it.

---

## 9. Packaging and distribution
- **Flatpak** (primary): for Sennheiser, `--system-talk-name=org.bluez` is enough, because bluetoothd opens the connection and hands it over (tested Dec 2026). `--allow=bluetooth` and `--share=network` aren't needed until a brand opens its own sockets, probably AirPods (L2CAP).
- AUR and `.deb` for users who prefer native packages.
- **License:** GPL-3.0-or-later.

### 9.1 Flathub route (rules read 21 Dec 2026)

**AI rules.** Budkeeper's code was written almost entirely by an AI agent. [Flathub's requirements](https://docs.flathub.org/docs/for-app-authors/requirements#generative-ai-policy) say:

- The manifest must not contain AI-generated or AI-assisted content; disclosure doesn't exempt it. **The maintainer must write it.**
- AI must not open the submission pull request, or write its description, commit messages or replies.
- AI-written code, documentation and metadata must be disclosed, with the affected parts and rough extent. Reviewers may still reject it. The README has a disclosure.

**Other hurdles.** Brand-new apps are generally not accepted: reviewers want development history, real use and tagged releases. The app ID `io.github.fagostini.Budkeeper` requires the repository to be `github.com/fagostini/Budkeeper`.

**Tested in the GNOME 51 sandbox, without building a package:** status, changing noise cancelling, tray icon and window all work on the Momentum Sport.

**Still open:** starting at login from a Flatpak (needs the Background portal), and starting the service from the window.

**Order:** use it for a while → publish on GitHub and tag v0.1.0 → collect reports from other users → maintainer writes the manifest and submits.

---

## 10. Risks and mitigations

| Risk | Mitigation |
|---|---|
| Firmware updates change protocols | Version-aware command tables; read-only mode when the version is unknown |
| Cost of owning test hardware | Community tester program; replay fixtures; the first version covers 5 families, so a family ships as "untested" until someone confirms it on hardware |
| Bose locks more settings behind cloud authentication | Per-model table of writable settings; fall back to read-only |
| Vendor legal pushback | Interoperability-only reverse engineering, no vendor code or assets, no firmware tools |
| Phone app holds the only control slot | Clear "busy" state in the UI |
| Code-license conflicts with existing projects | Clean-room spec docs; GPL-3.0 for compatibility |

---

## 11. Open questions
- Plugins compiled in (simple, safe), or loadable at runtime (WASM) for third-party contributions?
- Cooperate with existing single-brand projects (contribute protocol docs), or compete?
- Is a system-wide EQ link to EasyEffects presets worth adding later?

---

## 12. Validation status (Nov 2026; Bose and Sennheiser added Dec 2026)

| Detail | Status | Source |
|---|---|---|
| Sony framing (0x3E…0x3C, escape `& 0xEF`, sum checksum, 1-bit seq + ACK), service UUIDs | ✅ Verified (several projects agree; one outlier) | [sonyd](https://github.com/m-brl/sonyd), [hush](https://github.com/ismoilovdevml/hush), [sony-headphones-ctl docs](https://github.com/Obito1903/sony-headphones-ctl/blob/master/docs/README.md), [Sony Device Center](https://github.com/marconvcm/sony-device-center) |
| Galaxy Buds framing (0xFD…0xDD, CRC16-CCITT), channel probing | ✅ Verified | [GalaxyBudsClient notes](https://github.com/timschneeb/GalaxyBudsClient/blob/master/Galaxy%20Buds%20Plus%20RFComm%20Protocol%20Notes.md), [galaxy-buds-control](https://github.com/Thejus-M/galaxy-buds-control), [Gadgetbridge](https://gadgetbridge.org/internals/specifics/galaxy-buds-protocol/) |
| AirPods AAP over L2CAP PSM 0x1001, handshake, noise-control command | ✅ Verified | [LibrePods AAP](https://raw.githubusercontent.com/kavishdevar/librepods/main/AAP%20Definitions.md), [zeffd/airpods](https://github.com/zeffd/airpods), [podctl](https://github.com/Rockykln/podctl) |
| Flatpak `--allow=bluetooth` covers RFCOMM + L2CAP; needs `--share=network` | ✅ Verified | [Flatpak docs](https://docs.flatpak.org/en/latest/sandbox-permissions.html) |
| Whether AirPods need `CAP_NET_RAW` | ⚠️ Likely not, if `BT_SECURITY_MEDIUM` + imtu 2582 are set (one log confirms no-root); kernel only checks binds below 0x1001. ⏳ Still needs a hardware test in M6 (no AirPods available here) | [mousepods journal](https://github.com/starman-tech/mousepods/blob/main/docs/JOURNAL.fr.md), [librepods-rs](https://github.com/brianpht/librepods-rs), [airpods-helper](https://github.com/uranix/airpods-helper), [earport #10](https://github.com/Anoryth/earport/issues/10), [l2cap_sock.c](https://nv-tegra.nvidia.com/r/plugins/gitiles/linux-2.6/+/ffa71cd1e1f4b5addf7df0caa5a8ec4c661cfabe/net/bluetooth/l2cap_sock.c) |
| Sony XM4 uses the v1 or v2 UUID | ⚠️ Sources disagree; probe both | [sony-connect-osx](https://github.com/xCatFactory7569/sony-connect-osx), [SonyBridge](https://github.com/AmitRajput-Dev/SonyBridge) |
| Bose BMAP framing, operators, battery / firmware / EQ commands | ✅ Framing agrees in two projects; other commands mostly from bosectl | [bosectl notes](https://raw.githubusercontent.com/aaronsb/bosectl/integration/NOTES.md), [based-connect](https://github.com/Denton-L/based-connect) |
| Bose per-model channels and writable settings | ⚠️ Mostly one project. QC45 was tested only from macOS, where EQ writes failed. ⏳ Needs hardware tests in M7 | [bosectl device table](https://raw.githubusercontent.com/aaronsb/bosectl/integration/rust/src/devices.rs), [QC45 notes](https://raw.githubusercontent.com/aaronsb/bosectl/integration/docs/quietcomfort-45-duran.md) |
| Sennheiser GAIA v3 framing, service UUID, battery, ANC, transparency, EQ commands | ✅ Verified (several projects agree) | [Accentum protocol notes](https://raw.githubusercontent.com/Oein/sennheiser-desktop-client/main/PROTOCOL.md), [Momentum 4 widget](https://github.com/Picazsoo/android-momentum-4-widget/blob/main/plan.md), [btd700](https://raw.githubusercontent.com/th4656/btd700/main/docs/PROTOCOL.md) |
| Sennheiser anti-wind values and the Momentum Sport's own noise modes | ✅ Values agree in three projects; ⚠️ the Sport's modes come from one analysis of Sennheiser's app, not tested on a Sport by its author | [sennheiser-control protocol](https://github.com/xndbogdan/sennheiser-control/blob/main/PROTOCOL.md), [seg6/momentum](https://github.com/seg6/momentum), [Momentum 4 widget](https://github.com/Picazsoo/android-momentum-4-widget/blob/main/plan.md) |
| Adaptive on the Momentum Sport | ❌ Little or no audible effect in a listening test (Dec 2026), so Budkeeper hides it for this model | Listening test |
| Transparency on the Momentum Sport | ✅ On/off with `1804` is audible; levels with `1A02` are not (Dec 2026) | Listening test |
| Anti-wind on the Momentum Sport | ✅ Works (Dec 2026) | Listening test |
| Two control connections at once (RFCOMM channels 1 and 2) | ✅ Worked from one computer (Dec 2026); Sennheiser's phone app plus Budkeeper also work together on the Momentum Sport (user test, 23 Dec 2026) | Local test |
| Sennheiser transparency scale on Accentum Plus, multipoint payloads | ⚠️ Sources disagree or are incomplete; no hardware here | [SennheiserControl](https://github.com/Mefgner/SennheiserControl), [sennctl](https://codeberg.org/densenbyou/sennctl) |
| Sennheiser iAP2 channel powers the headset off | ⚠️ One report (Accentum); treated as true for safety | [sennheiser-desktop-client](https://github.com/Oein/sennheiser-desktop-client) |
| Momentum Sport advertises the GAIA service, plus LE Battery, Heart Rate and Health Thermometer | ✅ Seen in BlueZ's cached record for the paired earbuds (Dec 2026) | Local `bluetoothctl info` |
| Momentum Sport answers the Momentum 4 / Accentum GET commands (model, firmware, battery, ANC, transparency, EQ, on-head, smart pause) | ✅ Tested on real earbuds, read-only (Dec 2026) | Local test, section 6.1 |
| Momentum Sport accepts SET for ANC, transparency and EQ bands, and pushes state on subscribe | ✅ Tested on real earbuds with read-back (Dec 2026) | `~/Projects/budkeeper` |
| Notifications for changes made on the earbuds | ⏳ Not tested | None |
| Service, D-Bus API and tray with the Momentum Sport, including disconnect and reconnect | ✅ Tested on Cinnamon by sending menu clicks over D-Bus (Dec 2026); other desktops not tested | `~/Projects/budkeeper` |
| Window controls (noise cancelling, transparency, EQ, reset), live updates, and service restart through D-Bus activation | ✅ Tested with the Momentum Sport and a simulated 3-band headset, on X11 (Dec 2026); Wayland not tested | `~/Projects/budkeeper` |
