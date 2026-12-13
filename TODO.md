# TODO & Roadmap

## Phase 0: Hardware & Protocol Research (Current)
- [x] Investigate upstream Linux (`spidev`, `spi.c` ACPI parsing) and `libfprint` (`elanspi.c`, `elanspi.h`, `fpi-spi-transfer.c`).
- [x] Survey community reverse-engineering (`mincrmatt12/elan-spi-fingerprint`) and downstream patches (`elanspi-press`, `LiorMast/libfprint-elan-3104`, `kavindamihiran/asus-x513-fingerprint-linux`).
- [x] Verify `/dev/spidev0.0` ↔ `spi-ELAN7001:00` ↔ ACPI `ELAN7001:00` mapping via sysfs.
- [x] Verify touchpad `ASUE1301:00 04F3:3128` HID report descriptor for Vendor Feature Report `0x0E`.
- [x] Analyze `journalctl` and SPI statistics to diagnose `timed out waiting for image`.
- [x] Document verified vs. unverified protocol details and safe diagnostic plan.

## Phase 1A: Zero-Traffic Hardware Diagnostics (Completed)
- [x] Scaffold 5-crate Rust workspace (`elan7001-transport`, `elan7001-protocol`, `elan7001-capture`, `elan7001-matcher`, `elan7001-cli`).
- [x] Implement zero-bus-traffic sysfs & `spidev` ioctl inspector (`SPI_IOC_RD_MODE32`, `SPI_IOC_RD_BITS_PER_WORD`, `SPI_IOC_RD_MAX_SPEED_HZ`, `SPI_IOC_RD_LSB_FIRST`, `bufsiz`).
- [x] Implement read-only `hidraw` descriptor/info check (`HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, `HIDIOCGRDESC`) and pure-Rust HID descriptor parser identifying UsagePage `0xFF00` / Feature Report `0x0E`.
- [x] Implement `elan7001-cli diagnose` output distinguishing `HARDWARE-CONFIRMED`, `SOURCE-CODE-DERIVED`, and `UNKNOWN` items.
- [x] Add unit tests with mocked sysfs trees, mocked ioctl probes, and HID descriptor fixtures (`cargo test`, `cargo clippy`, and `cargo fmt --check` all pass).
- [x] Install host C linker (`gcc` / `build-essential`) and verify `cargo test --workspace` + unprivileged `cargo run --release -p elan7001-cli -- diagnose` (`zero_traffic=true`).
- [x] Commit (`feat: add zero-traffic hardware diagnostics`) and push Milestone 1A.
- [x] Run privileged Stage 1A `diagnose` and hardware-confirm `SPI_IOC_RD_*` (`mode=0, 8bpw, MSB-first, 12 MHz`), `HIDIOCGRAWINFO` (`0018:04F3:3128`), `384`-byte HID descriptor (`0x0E`), and `zero_traffic=true`.

## Phase 1B: Read-Only SPI Sensor Probe (Incremental Gate Active)
- [x] **Phase 1 (Verified on Hardware):** Implemented and executed gated `0x03` SPI status probe (`elan7001-cli probe-status`). Observed `0x41` with exact `+1` message, `+2` transfers, `+3` bytes, `0` errors, `0` timeouts.
- [x] **Phase 2 (In Progress — `probe-height` & `probe-width` Verified, `probe-version` Next):** Implemented independently selectable `0x08` (`probe-height`), `0x09` (`probe-width`), and `0x0A` (`probe-version`) probes (no automatic batch execution; `reg | 0x40`, resets, calibration, page select, capture, and HID writes remain disabled).
- [x] Run user-authorized `probe-height` (`0x08`): observed raw `0x4F` (`79`, source-derived `raw + 1 = 80`), `+1` message, `+2` transfers, `+3` bytes, `0` errors, `0` timeouts.
- [x] Run user-authorized `probe-width` (`0x09`): observed raw `0x4F` (`79`, source-derived `raw + 1 = 80`), `+1` message, `+2` transfers, `+3` bytes, `0` errors, `0` timeouts (source-derived `80 × 80` geometry).
- [x] Run user-authorized `probe-version` (`0x0A`): observed raw `0x21` (`(0x21 & 0x70) >> 4 = 2` → `eFSA80SC`, `sensor_id = 0x0E`, `is_otp_model = false`).
- [ ] Inspect ACPI DSDT `_CRS` for `\_SB_.PC00.SPI0.FPRT` (read-only) to check for any GPIO resources.
- [x] **Phase 3 Software Ready (`dump-regs` Hardware-Verified):** Implemented read-only `probe-reg` & `dump-regs` (`SpiRegisterReadProbe`, default restricted to upstream `elanspi.c` read-verified registers `[0x07, 0x17, 0x27, 0x28, 0x3D]`; 59 unread registers excluded; NO writes, NO resets, NO page select).
- [x] Run user-authorized `sudo cargo run --release -p elan7001-cli -- dump-regs`: confirmed `0x07=0x00`, `0x17=0x00`, `0x27=0x00`, `0x28=0x00`, `0x3D=0xFD` on active page (`+5` msgs, `+10` xfers, `+10` bytes, `0` errors, `0` timeouts, `exact_match=true`).
- [x] Complete safety & correctness audit of full first-image capture pipeline ([docs/CAPTURE_PIPELINE_AUDIT.md](docs/CAPTURE_PIPELINE_AUDIT.md)) and apply identified upstream parity/cleanup fixes.
- [x] Update `docs/PROTOCOL.md`, `KNOWN_ISSUES.md`, `CHANGELOG.md`, `README.md`, and `docs/DESKTOP_INTEGRATION.md` with `0x0A` (`0x21`) findings and full `eFSA80SC` protocol documentation.

## Phase 2: Controlled Reset, Calibration & Live Capture Verification
- [x] Implement `spidev.bufsiz >= 16640` preflight enforcement (`BufferTooSmall`) + opt-in split-CS testing flag in `elan7001-transport`.
- [x] Implement `--confirm-hardware-write`-gated `capture-raw`, `0x31` SW reset, optional `--allow-hid-reset` (`0x0E`), 2-page HV calibration (`HV_PAGE0_TABLE`, `HV_PAGE1_TABLE`, alias-free `GdacSearchState`), and `P5` PGM export.
- [x] Verify `spidev.bufsiz >= 32768` live on ASUS VivoBook X415EA via zero-traffic `diagnose` (`bufsiz = 32768`, `zero_traffic = true`).
- [x] Complete final safety review of `capture-raw` (`--allow-split-cs` rejected, no-clobber `--overwrite` guard pre-SPI, `driver=spidev` & `bufsiz>=16640` enforced pre-write, SPI stats delta printed on all paths).
- [x] Execute first bounded empty-sensor capture (`capture-raw --out /tmp/elan7001-empty.pgm --single-frame --confirm-hardware-write`, `hid_reset=false`): confirmed `0x31` clears `0x41 -> 0x01`, GDAC converged `0x0A4` in `7` iterations (mean `3004`), `+188` msgs / `+221` xfers / `+150,147` bytes (`0` errors, `0` timeouts), and decoded smooth `80×80` noise (`valid=3244`, `invalid=49%`, `mean=7.0`, `stddev_sq=108`).
- [x] Capture first **real finger** sample (`--out`, `--raw-out`, `--bg-out`): confirmed continuous `80×80` fingerprint ridges (`valid=6400/6400`, `invalid=0%`, local SNR ~45.5 dB, 64 keypoints).
- [ ] Run small genuine-vs-impostor corpus validation (`3–5` same-finger + `2–3` impostor captures) via `enroll-pgm` / `verify-pgm`.

## Phase 3: Acquisition, Matching & Desktop Integration
- [x] Implement `elan7001-capture` (background subtraction, finger-presence detection, quantile contrast normalization, 7-tap Gaussian smoothing, `P5` PGM export, stateful simulator tests).
- [x] Implement `elan7001-matcher` (quality assessment, local Z-score normalization, `3×3 × 8` oriented gradient keypoints, multi-sample `EnrollmentTemplate`, mutual-NN + 2D rigid RANSAC, `0700`/`0600` `TemplateStore` including root-owned `/var/lib/elan7001/templates` + anti-overwrite `save_with_policy`, synthetic + CLI E2E tests).
- [x] Harden live `elan7001-cli` `enroll` (finger-lift wait, `--replace` guard, system store default) and `verify` (multi-finger lookup when `--finger` omitted).
- [x] Implement standalone `crates/elan7001-pam` (`libpam_elan7001.so`) and inspect host `/etc/pam.d/*` (`gdm-fingerprint` D-Bus-only vs. `gdm-password` / `sudo` + `pam_unix.so` fallback).
- [ ] Validate live `enroll` / `verify` on X415EA hardware, install `pam_elan7001.so` after explicit approval, and test `sudo` + GNOME GDM login/unlock with password fallback.
