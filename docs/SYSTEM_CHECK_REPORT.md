# System Check & `libfprint` Removal Report

**Date:** 2026-12-23  
**Repository:** `/home/flaxenox/elan7001-rust`  
**Target Host:** `ASUSTeK COMPUTER INC. VivoBook_ASUSLaptop X415EA_X415EA` (BIOS `X415EA.316`)  
**OS / Kernel:** Arch Linux rolling (`7.3.9-arch1-1 x86_64`)  
**Desktop:** Hyprland (`wayland`)

---

## 1. Live System & Hardware Compatibility Check

| Component | Expected by Repo (Previous Ubuntu Baseline) | Observed on This Arch System | Status |
|---|---|---|---|
| Laptop / BIOS | ASUS VivoBook X415EA / `X415EA.316` | `VivoBook_ASUSLaptop X415EA_X415EA` / `X415EA.316` | **MATCH** |
| ACPI Fingerprint ID | `ELAN7001:00`, status `15`, `\_SB_.PC00.SPI0.FPRT` | `ELAN7001:00`, status `15`, `\_SB_.PC00.SPI0.FPRT` | **MATCH** |
| SPI PCI Controller | `0000:00:1e.2`, `intel-lpss`, `8086:A0AA`, subsys `1043:17D2` | `0000:00:1e.2`, `intel-lpss`, `8086:A0AA`, subsys `1043:17D2` | **MATCH** |
| SPI Bus / Device Node | `spi0` (`/dev/spidev0.0`) | **`spi1`** (`pxa2xx-spi.3/spi_master/spi1/spi-ELAN7001:00`; `spi0` is `spi-nor` flash) → will appear as **`/dev/spidev1.0`** | **MISMATCH — FIXED IN CODE** |
| Kernel Driver Binding | Bound to `spidev` | **Unbound** (`driver` symlink absent, `driver_override` empty, `spidev.ko.zst` present but not loaded) | **ACTION NEEDED** |
| `ELAN7001` udev Rule | Provided previously by `libfprint` | **None** in `/etc/udev/rules.d` or `/usr/lib/udev/rules.d`; `ELAN7001` is not in `modules.alias` | **MISMATCH — ADDED TO INSTALLER** |
| `spidev.bufsiz` | `>= 16640` (recommended `32768`) | Not loaded (`N/A`), no `/etc/modprobe.d/elan7001.conf` | **ACTION NEEDED** |
| Companion HID Touchpad | `0018:04F3:3128.0006`, `hid-multitouch`, `/dev/hidraw5` (`384`-byte descriptor) | `0018:04F3:3128.0006`, `hid-multitouch`, `/dev/hidraw5` (`384`-byte descriptor) | **MATCH** |
| `libpam` Runtime | `/lib/x86_64-linux-gnu/libpam.so.0` | `/usr/lib/libpam.so.0` (`/usr/lib/libpam.so.0.85.1`, PAM `1.7.4-1`, `/usr/lib/security/`) | **MISMATCH — FIXED IN `build.rs`** |
| Initramfs Tool | `update-initramfs` | **`mkinitcpio`** (`/etc/mkinitcpio.conf`) | **MISMATCH — SUPPORTED IN INSTALLER** |
| Package Manager | `dpkg-query` | `pacman` | **MISMATCH — REMOVED `dpkg-query`** |
| `libfprint` / `fprintd` | Required by `elan7001-tod` & old installer | **Not installed** | **REMOVED REQUIREMENT** |
| Rust Toolchain (`rustc`/`cargo`) | Required to compile & run tests | **Installed & verified** (compiled cleanly with 0 warnings) | **PASS** |
| PAM Stack | `/etc/pam.d/common-auth` (Ubuntu) | `/etc/pam.d/system-auth` (Arch, untouched) | **INFO (NEVER AUTO-EDITED)** |
| Desktop Environment | GNOME / GDM | Hyprland (`wayland`) — standalone PAM/CLI fits best | **INFO** |

### Key Hardware Finding: Why `spidev` Was Unbound
On Ubuntu, `libfprint`'s udev rule bound `spi-ELAN7001:00` to `spidev`. On Arch Linux without `libfprint`:
- `ELAN7001` does not appear in `/lib/modules/7.3.9-arch1-1/modules.alias`.
- `/dev/spidev*` does not exist until `spidev` is loaded with `bufsiz=32768` and bound via `driver_override`.
- Because `spi0` is occupied by `spi-nor` (`0000:00:1f.5`), `spi-ELAN7001:00` sits on `spi1` and will bind to **`/dev/spidev1.0`**, not `/dev/spidev0.0`.
- All SPI counters on `spi-ELAN7001:00` are currently `0` (clean baseline, no traffic or errors).

---

## 2. `libfprint` Dependencies Found & Removed

1. **Workspace `Cargo.toml`:**
   - Removed `"crates/elan7001-tod"` from `[workspace] members` and added it to `exclude` so workspace builds/tests never link against `libfprint-2.so.2` or `libfprint-2-tod.so.1`.
   - The legacy `crates/elan7001-tod` directory remains archived on disk (not deleted).
2. **`crates/elan7001-pam/build.rs`:**
   - Replaced hardcoded Debian/Ubuntu multiarch `-L` paths with portable directory checks covering `/usr/lib`, `/lib`, `/usr/lib64`, `/lib/x86_64-linux-gnu`, and `/usr/lib/x86_64-linux-gnu`, linking directly against runtime `libpam.so.0` (`/usr/lib/libpam.so.0` on Arch).
3. **`crates/elan7001-transport` (`sysfs.rs`, `diagnose.rs`):**
   - Added `SysfsRoot::discover_spidev_for_spi_device()` and `SysfsRoot::discover_hidraw_for_vid_pid()`.
   - Added `Stage1aTargets::discover(&sysfs)` so `elan7001-cli` and `pam_elan7001.so` automatically resolve `/dev/spidev1.0` (and dynamic `hidrawN`) instead of hardcoding `/dev/spidev0.0` (while keeping `Stage1aTargets::default()` intact for existing unit tests).
   - Wired `Stage1aTargets::discover(&sysfs)` into `crates/elan7001-cli/src/main.rs`, `crates/elan7001-cli/src/commands.rs`, and `crates/elan7001-pam/src/lib.rs`.
4. **`crates/elan7001-installer` (`Cargo.toml`, `system.rs`, `installer.rs`, `main.rs`, `tui.rs`):**
   - Converted from a `libfprint-2-tod` / `fprintd` / `dpkg-query` / Ubuntu-only installer into a **standalone** installer for `elan7001-cli` (`/usr/local/bin/elan7001-cli`) and `pam_elan7001.so` (auto-detected: `/usr/lib/security/pam_elan7001.so` on Arch/FHS or `/lib/x86_64-linux-gnu/security/pam_elan7001.so` on Debian/Ubuntu).
   - Replaced `dpkg-query` checks with direct runtime `libpam.so.0` discovery.
   - Removed all `libfprint-2-2`, `libfprint-2-tod1`, `fprintd`, `libpam-fprintd`, `busctl`, `fprintd-list`, `fprintd-enroll`, and `TOD_PLUGIN_*` requirements.
   - Added managed persistence configs (with full backup, `uninstall`, and `rollback` support) so `spidev` binds cleanly **without `libfprint`**:
     - `/etc/modprobe.d/elan7001.conf` (`options spidev bufsiz=32768`)
     - `/etc/modules-load.d/elan7001.conf` (`spidev`)
     - `/etc/udev/rules.d/70-elan7001-spidev.rules` (`driver_override="spidev"` + bind for `acpi:ELAN7001:*`)
   - Added initramfs auto-detection supporting both **`mkinitcpio -P`** (Arch) and **`update-initramfs -u`** (Debian/Ubuntu).
   - Preserved all safety guarantees: `/etc/pam.d/*` is never modified automatically, HID reset stays disabled, and `/var/lib/elan7001/templates` is untouched.
   - Added offline unit test `arch_unbound_spidev_installs_without_libfprint_and_uninstalls_cleanly` and `discovers_dynamic_spidev_bus_number_and_hidraw_node`.

---

## 3. Core Crates Verified Free of `libfprint`

The active workspace crates now have **zero** runtime or build dependencies on `libfprint` or `fprintd`:
- `elan7001-protocol` (pure Rust, zero deps)
- `elan7001-transport` (pure Rust + raw Linux ioctls, zero deps)
- `elan7001-capture` (pure Rust)
- `elan7001-matcher` (pure Rust)
- `elan7001-cli` (pure Rust)
- `elan7001-pam` (links only against runtime `libpam.so.0`)
- `elan7001-installer` (uses `ratatui` + `crossterm`, no `libfprint`/`fprintd`/`dpkg`)

*(Note: Comments and docstrings in `elan7001-protocol` and `elan7001-cli` still mention upstream `libfprint` `elanspi.c` purely as historical reverse-engineering provenance.)*

---

## 4. Verification Status

- **Workspace tests passed (61/61, 0 failures):**
  - `elan7001-capture`: 13 passed
  - `elan7001-cli`: 6 passed
  - `elan7001-installer`: 3 passed (including `arch_unbound_spidev_installs_without_libfprint_and_uninstalls_cleanly`)
  - `elan7001-matcher`: 9 passed
  - `elan7001-pam`: 1 passed
  - `elan7001-protocol`: 10 passed
  - `elan7001-transport`: 19 passed (including `discovers_dynamic_spidev_bus_number_and_hidraw_node`)
- **Release builds passed with 0 warnings** (after removing unused `SystemOps::current_user` from `elan7001-installer`):
  - `target/release/elan7001-cli`
  - `target/release/libpam_elan7001.so`
  - `target/release/elan7001-installer`
- **Dynamic linkage verified (`ldd` & `nm`):**
  - `elan7001-cli`: links only `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`
  - `libpam_elan7001.so`: links only `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `libpam.so.0` (plus `libaudit.so.1`, `libcap-ng.so.0`), zero `libfprint`/`libglib` linkage; exports `pam_sm_authenticate` and `pam_sm_setcred`
- **Live read-only installer checks passed:**
  - `./target/release/elan7001-installer doctor` → `Compatible: true` (`Arch Linux`, `x86_64`, `/usr/lib/libpam.so.0`, `/usr/lib/security`, `mkinitcpio`, release CLI & PAM verified; warns only on unbound `spidev` and not-yet-written persistence configs)
  - `./target/release/elan7001-installer install --dry-run` → clean 8-step plan with zero `libfprint`/`fprintd`/`dpkg` steps
- **No privileged system changes made yet:** `/etc/*`, kernel modules (`spidev`), `driver_override`, and `/etc/pam.d/*` remain untouched until you run `install`.

---

## 5. Recommended Next Steps

1. **Install standalone driver & bind `spidev` (`bufsiz=32768`, `/dev/spidev1.0`):**
   ```bash
   ./target/release/elan7001-installer install
   ```
2. **Run read-only hardware diagnostics (zero writes to sensor):**
   ```bash
   sudo elan7001-cli diagnose
   sudo elan7001-cli probe-status
   sudo elan7001-cli probe-height
   sudo elan7001-cli probe-width
   sudo elan7001-cli probe-version
   sudo elan7001-cli dump-regs
   ```
3. **Optional PAM integration (only after validating real finger captures & matching):**
   Add `auth sufficient pam_elan7001.so timeout=8 tries=2` manually to a test PAM config or `/etc/pam.d/sudo` first while keeping a root shell open (Arch uses `/etc/pam.d/system-auth`, not Ubuntu's `/etc/pam.d/common-auth`).

---

## 6. Live Hardware Verification Results (Arch Linux `/dev/spidev1.0`)

Installed via standalone `elan7001-installer` (zero `libfprint`/`fprintd`), verified `spidev` bound to `spi-ELAN7001:00` at **`/dev/spidev1.0`** with **`bufsiz=32768`** (`mode=0`, `8`-bit, MSB-first, `12 MHz`).

| Command | Result (Arch Cold Boot, Pre-Reset) | Previous Ubuntu Baseline | Errors / Timeouts | SPI Delta Match |
|---|---|---|---|---|
| `sudo elan7001-cli diagnose` | `spi-ELAN7001:00` → `/dev/spidev1.0`, `bufsiz=32768`, `0018:04F3:3128.0006` → `/dev/hidraw5` | `/dev/spidev0.0`, `bufsiz=32768` | `0 / 0` | `zero_traffic=true` |
| `sudo elan7001-cli probe-status` (`0x03`) | `0x03` (`0b00000011`, `data_ready=false`) | `0x41` | `0 / 0` | `exact_match=true` (`+1` msg, `+2` xfer, `+3` B) |
| `sudo elan7001-cli probe-height` (`0x08`) | `0x4F` (`80`) | `0x4F` (`80`) | `0 / 0` | `exact_match=true` |
| `sudo elan7001-cli probe-width` (`0x09`) | `0x4F` (`80`) | `0x4F` (`80`) | `0 / 0` | `exact_match=true` |
| `sudo elan7001-cli probe-version` (`0x0A`) | `0x27` (`(raw & 0x70) >> 4 = 2` → **`eFSA80SC`**) | `0x21` (`ic_version = 2`) | `0 / 0` | `exact_match=true` |
| `sudo elan7001-cli dump-regs` | `0x07=0x00, 0x17=0x64, 0x27=0x00, 0x28=0x00, 0x3D=0xFF` | `0x07=0x00, 0x17=0x00, 0x27=0x00, 0x28=0x00, 0x3D=0xFD` | `0 / 0` | `exact_match=true` (`+5` msg, `+10` xfer, `+10` B) |

**Notes:**
- `SensorIdentity::from_raw_efsa80sc(0x4F, 0x4F, 0x27)` accepts this unit as `eFSA80SC` (`80×80`, `ic_version=2`).
- The pre-reset differences (`0x03=0x03`, `0x0A=0x27`, `0x17=0x64`, `0x3D=0xFF`) are consistent with a cold-boot uninitialized register state (Ubuntu previously had `fprintd` running before probes).
- Fixed a cosmetic label bug in [main.rs](file:///home/flaxenox/elan7001-rust/crates/elan7001-cli/src/main.rs) where `diagnose` printed the hardcoded `/dev/spidev0.0` constant instead of the discovered `/dev/spidev1.0` (verified with `cargo test -p elan7001-cli` and rebuilt `target/release/elan7001-cli`).

### First Empty-Sensor Live Capture (Arch Linux `/dev/spidev1.0`, No `libfprint`, No HID Reset)

```
Sensor calibrated: identity=0x0E (80x80), init_status=0x03, post_reset=0x01, hid_reset=false,
  gdac=0x0A4 (iters=7, search_mean=3004, bg_mean=3005, bg_std=200.3, bg_inter_std=35.3,
  frame_spread=1, bg_range=2874..4368, bg_frames=3)
Saved /tmp/empty.pgm (80x80), presence=Empty, valid=3400, invalid=46%, stddev_sq=79, mean=6.2
SPI statistics delta: messages=+200, transfers=+242, bytes=+200094 (tx=+384/rx=+199710), errors=+0, timedout=+0
```

- Matches the exact `gdac=0x0A4` and `post_reset=0x01` seen on the previous Ubuntu baseline, with `bg_mean=3005` (target `3000`) and **`0` errors / `0` timeouts**.
- `hid_reset=false` works cleanly; companion touchpad `/dev/hidraw5` was never written.

### First Finger-On-Sensor Live Capture & Quality Check (Arch Linux `/dev/spidev1.0`)

```
Sensor calibrated: identity=0x0E (80x80), init_status=0x81, post_reset=0x01, hid_reset=false,
  gdac=0x0A4 (iters=7, search_mean=3001, bg_mean=3000, bg_std=199.5, bg_inter_std=35.4,
  frame_spread=1, bg_range=2871..4356, bg_frames=3)
Saved /tmp/finger1.pgm (80x80), presence=Fingerprint, valid=6400, invalid=0%, stddev_sq=606791, mean=6328.3
SPI statistics delta: messages=+295, transfers=+408, bytes=+599667 (tx=+550/rx=+599117), errors=+0, timedout=+0

inspect-pgm /tmp/finger1.pgm:
  80x80, range=255, std_dev=50.75, mean_grad=27.30, active_grad=38.29, coh=0.80, quality_acceptable=true
  Extracted keypoints: 75 (top strength=7443.4)
```

- Full `6400/6400` valid pixels (`0%` invalid), crisp ridge coherence (`coh=0.80`), `75` Shi-Tomasi keypoints extracted, and `0` SPI errors/timeouts.

### Live Enrollment & Genuine Verification (Arch Linux `/dev/spidev1.0`, Zero `libfprint`)

- **Enroll (`flaxenox/right-index`, 5/5 samples):** `74, 75, 83, 71, 72` keypoints → saved to `/var/lib/elan7001/templates/flaxenox/right-index.tpl` (mode `0600`).
- **Calibration stability:** Every run converged to `gdac=0x0A4` (`iters=7`, `bg_mean=3000..3001`, `frame_spread=0..2`, `hid_reset=false`).
- **Genuine verification (`min_inliers=8`):**
  - Run 1: `Match { score: 28 }` (`inliers=28`, `putative=39`, `mean_cos=0.977`, `rot=1.7 deg`, `best_sample=0`)
  - Run 2: `Match { score: 37 }` (`inliers=37`, `putative=36`, `mean_cos=0.973`, `rot=4.4 deg`, `best_sample=0`)
  - Run 3: `Match { score: 26 }` (`inliers=26`, `putative=32`, `mean_cos=0.978`, `rot=9.1 deg`, `best_sample=2`)
  - Run 4: `Match { score: 37 }` (`inliers=37`, `putative=38`, `mean_cos=0.981`, `rot=5.3 deg`, `best_sample=4`)
  - Run 5: `Match { score: 33 }` (`inliers=33`, `putative=39`, `mean_cos=0.978`, `rot=0.6 deg`, `best_sample=0`)
- **Impostor / wrong-finger rejection (`min_inliers=8`):**
  - Run 1: `NoMatch { score: 2 }` (`inliers=2`, `putative=13`, `mean_cos=0.961`, `rot=-1.5 deg`, `best_sample=4`)
  - Run 2: `NoMatch { score: 2 }` (`inliers=2`, `putative=22`, `mean_cos=0.941`, `rot=14.0 deg`, `best_sample=2`)
- **Observed separation:** Genuine `26..37` inliers (mean `32.2`, `5/5` matched) vs. Impostor `2` inliers (`2/2` rejected) — **13× gap** around `min_inliers=8`. Recommend testing more fingers/angles; `min_inliers=10` is a comfortable conservative setting for PAM.
- **Note on `/usr/local/bin/elan7001-cli`:** Run `./target/release/elan7001-installer repair` to refresh the installed binary with the updated `diagnose` `/dev/spidev1.0` display label fix.
