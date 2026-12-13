# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added (Enrollment/Verification Hardening & Standalone `pam_elan7001.so`)
- Added `crates/elan7001-pam` (`cdylib` target `libpam_elan7001.so`) linking runtime `libpam.so.0` and exporting `pam_sm_authenticate` / `pam_sm_setcred` wrapped in `catch_unwind`: returns `PAM_IGNORE` for `root` (unless `allow_root`), empty users, or unenrolled users without touching SPI, `PAM_AUTHINFO_UNAVAIL` on sensor/buffer errors, `PAM_SUCCESS` on match against `/var/lib/elan7001/templates`, and `PAM_AUTH_ERR` after `tries` mismatches so PAM falls back cleanly to `pam_unix.so` password auth.
- Hardened `TemplateStore` (`elan7001-matcher`): added `default_system_dir()` (`/var/lib/elan7001/templates`), `exists()`, `save_with_policy(..., replace)` (`StoreError::AlreadyExists` anti-clobber), and `load_all_for_user()` (tolerates corrupt individual files cleanly).
- Hardened `elan7001-cli` `enroll` / `enroll-pgm` with `--replace` anti-clobber preflight, multi-sample finger-lift wait (`FingerPresence::Empty` polling between captures), zero retained images during live `enroll`/`verify`, `--system` store option, and multi-finger default in live `verify` when `--finger` is omitted.
- Updated [docs/DESKTOP_INTEGRATION.md](docs/DESKTOP_INTEGRATION.md) with Ubuntu host PAM/GDM findings (`gdm-fingerprint` vs. `sudo` / `gdm-password`), `spidev.bufsiz=32768` persistence, backup, and instant rollback instructions.

### Added & Verified (First Hardware Capture Investigation)
- Verified first empty-sensor `capture-raw --single-frame` run on ASUS VivoBook X415EA (`init_status=0x41`, `post_reset=0x01` **without** HID reset, `gdac=0x0A4` in `7` iters, mean `3004`, `150,147` SPI bytes, `0` errors, `0` timeouts) and documented full pixel/byte analysis in [docs/CAPTURE_PIPELINE_AUDIT.md](docs/CAPTURE_PIPELINE_AUDIT.md) and [KNOWN_ISSUES.md](KNOWN_ISSUES.md).
- Added `--bg-out <bg.bin>` option to `capture-raw` (protected by the same pre-SPI no-clobber `--overwrite` guard as `--out` and `--raw-out`) so raw foreground and background pedestals can be captured alongside PGM output.

### Fixed (Image Normalization)
- Aligned `quantile_normalize_u8` in `elan7001-capture` to upstream `elanspi_process_frame` (`[0, 99, 155, 255]` with `lvl1 = max(lvl1, lvl0 + 1)`, `lvl2 = max(lvl2, lvl1 + 1)`, `lvl3 = max(lvl3, lvl2 + 1)`) and added unit test verifying empty-sensor half-zero noise distribution behavior.

### Hardened (Final `capture-raw` Pre-Capture Safety Review)
- Enforced no-clobber output protection on `capture-raw` (`validate_output_target` before any SPI access + `OpenOptions::create_new(true)` via `write_pgm_p5_with_policy` / `write_bytes_with_policy` unless `--overwrite` is explicitly passed).
- Explicitly rejected `--allow-split-cs` in `capture-raw`, `enroll`, and `verify` and locked `open_calibrated_session` to `allow_split_cs_fallback: false` and `driver == "spidev"` + `spidev.bufsiz >= 16640`.
- Added sysfs SPI statistics delta reporting (`messages`, `transfers`, `bytes_tx`, `bytes_rx`, `errors`, `timedout`) across success, timeout, and error exit paths in `run_capture_raw`.
- Recorded live host `spidev.bufsiz = 32768` (`zero_traffic = true`) in [KNOWN_ISSUES.md](KNOWN_ISSUES.md), [TODO.md](TODO.md), and [README.md](README.md).

### Added & Verified
- **Hardware-Confirmed Stage 1B `dump-regs` Baseline (ASUS VivoBook X415EA):** Recorded live active-page read-only values `0x07=0x00`, `0x17=0x00`, `0x27=0x00`, `0x28=0x00`, `0x3D=0xFD` (`messages=+5, transfers=+10, bytes=+10 (tx=+5/rx=+5), errors=+0, timedout=+0, exact_match=true`) in [docs/PROTOCOL.md](docs/PROTOCOL.md), [docs/DIAGNOSTIC_PLAN.md](docs/DIAGNOSTIC_PLAN.md), [TODO.md](TODO.md), and [KNOWN_ISSUES.md](KNOWN_ISSUES.md).
- **Capture Pipeline Audit ([docs/CAPTURE_PIPELINE_AUDIT.md](docs/CAPTURE_PIPELINE_AUDIT.md)):** Documented every operation in execution order (wires, CS, delays, `bufsiz=4096`, HID gating, error recovery, and Confirmed vs. Source-Supported vs. Unknown classifications).

### Fixed (Capture Pipeline Audit)
- Aligned `GdacSearchState::step_with_mean` in `elan7001-protocol` to halve `step` *before* updating `gdac` (`elanspi.c:891` and `proto/main.cpp:441`).
- Added best-effort `SelectPage(0)` + `WriteRegister(0x00, 0x00)` write-protect restore on mid-calibration errors in `CaptureSession::initialize_and_calibrate` (`ELANSPI_CALIBHV_PROTECT`).
- Fixed `correct_with_bg` and `rotate_pixels` in `elan7001-capture` to match `elanspi_correct_with_bg` (`raw.saturating_sub(bg)` counting `raw < bg` as invalid) and `elanspi_lookup_pixel_with_rotation` (`Rotate90Left` index mapping).
- Fixed `run_capture_raw` in `elan7001-cli` to return `ExitCode(1)` on finger-wait timeout when `--single-frame` is not set.

### Hardened (Stage 1B `dump-regs` Safety Audit)
- Separated `dump-regs` / `probe-reg` onto dedicated read-only `SpiRegisterReadProbe` / `LinuxSpiRegisterProbe` (`SPI_IOC_MESSAGE(2)`, TX `[reg | 0x40]` 1 byte -> RX 1 byte, no write/reset/calib/capture methods exposed).
- Restricted default `dump-regs` scope to upstream `libfprint` (`elanspi.c`) read-verified registers `UPSTREAM_READ_VERIFIED_REGISTERS` (`[0x07, 0x17, 0x27, 0x28, 0x3D]`), explicitly excluding the remaining 59 unread registers unless `--include-unverified-0x00-0x3f` / `--allow-unverified` is explicitly requested.
- Enforced `!cfg.lsb_first` (MSB-first bit order) in `validate_spidev_mode0_config`, rejected missing sysfs `spidev.bufsiz` instead of defaulting silently, added per-register `50 ms` latency warnings, and preserved partial values + `stats_after` sysfs delta across mid-dump errors in `run_stage1b_register_reads`.

### Added
- Complete `eFSA80SC` (`0x0E`, `80×80`, `ic_version=2`) software driver pipeline across all 5 crates (`42` unit & offline integration tests passing):
  - **Live Hardware Identification Verified:** Recorded hardware-confirmed `0x0A` probe response `0x21` (`ic_version=2`, matching `eFSA80SC`, `sensor_id=0x0E`, `is_otp_model=false`) alongside `0x03=0x41`, `0x08=0x4F`, `0x09=0x4F` in [docs/PROTOCOL.md](docs/PROTOCOL.md).
  - **`elan7001-protocol` (`efsa80sc` module):** Added checked `ReadRegisterCommand` (`0x00..=0x3F` -> `reg | 0x40`), `Efsa80scCommand` (`0x01`, `0x04`, `0x07`, `0x31`, `reg | 0x80`, `0x10`), verbatim 59-entry `HV_PAGE0_TABLE` & 64-entry `HV_PAGE1_TABLE`, alias-free 10-bit `GdacSearchState`, and `decode_hv_frame` (`0xFF`-stripping + fixed-stride alternative).
  - **`elan7001-transport`:** Added `iowr_checked`/`ioctl_iowr_bytes` for `HIDIOCSFEATURE(5)` (`0xC005_4806`), `HidResetClient`/`LinuxHidResetClient` (pre-validating `04F3:3128`), persistent `SpiTransport`/`LinuxSpiTransport` enforcing `spidev.bufsiz >= 16640` via `TransportError::BufferTooSmall` (plus opt-in `allow_split_cs_fallback`), and Stage 1B Phase 3 `run_stage1b_register_reads`.
  - **`elan7001-capture`:** Implemented `CaptureSession` (init, optional HID reset, dual `0x31` SW reset, 2-page HV calibration, GDAC convergence, background pedestal capture, generous `500 ms` `0x03 & 0x04` polling), `correct_with_bg`, `classify_finger_presence`, `rotate_pixels`, piecewise quantile normalization (`0/30%/65%/100%`), 7-tap Gaussian smoothing, and `P5` PGM encode/decode/I/O, verified with a stateful mock `eFSA80SC` simulator.
  - **`elan7001-matcher`:** Implemented image `QualityReport` validation, `local_ridge_normalize`, `3×3 × 8` (`72`-dim) rotation-aligned local gradient descriptors with parabolic sub-bin orientation interpolation, multi-sample `EnrollmentTemplate` + mutual-NN + rigid 2D RANSAC matcher (`verify_probe`), and `0700`/`0600` XDG `TemplateStore`, verified against shifted/rotated/contrast-biased synthetic genuine vs. impostor ridges.
  - **`elan7001-cli`:** Added read-only `probe-reg` & `dump-regs`, pure-offline `inspect-pgm` / `enroll-pgm` / `verify-pgm` / `list-templates` / `delete-template`, and `--confirm-hardware-write`-gated `capture-raw` / `enroll` / `verify`.
  - **Desktop Integration Architecture ([docs/DESKTOP_INTEGRATION.md](docs/DESKTOP_INTEGRATION.md)):** Documented independent `pam_elan7001.so` vs. optional `net.reactivated.Fprint` D-Bus path, password-preserving `sufficient` PAM rules, and instant rollback without touching `/etc/pam.d/*`.
- Stage 1B Phase 2 independently selectable geometry & version probes (`probe-height` `0x08`, `probe-width` `0x09`, `probe-version` `0x0A`):
  - Verified live `probe-height` (`0x08` → `0x4F`) and `probe-width` (`0x09` → `0x4F`) on X415EA: exact `+1` message, `+2` transfers, `+3` bytes (`+2` TX, `+1` RX), `0` errors, `0` timeouts per probe; source-derived `80 × 80` geometry (`probe-version` `0x0A` awaits execution).
  - Generalized `Stage1bReadCommand` (`0x03`, `0x08`, `0x09`, `0x0A` only) with source-code-derived decoders (`raw + 1`, `(raw & 0x70) >> 4`) clearly separated from hardware-confirmed raw bytes.
  - Strict opcode allowlist (`0x03 | 0x08 | 0x09 | 0x0A`) and `tx[1] == 0xFF` validation in `SpiInfoProbe` / `LinuxSpiInfoProbe`; each command executes individually without batch automation.
  - Documented live Stage 1B Phase 1 `0x03` probe result (`0x41`, `+1` message, `+2` transfers, `+3` bytes, `0` errors, `0` timeouts) and confirmed vs. hypothesized bit meanings.
- Stage 1B Phase 1 gated `0x03` SPI status probe infrastructure (`probe-status` subcommand, verified on X415EA):
  - `Stage1bPhase1Command::ReadSpiStatus` in `elan7001-protocol` (single-variant enum; `0x08`, `0x09`, `0x0A`, `reg | 0x40`, and mutating opcodes remain disabled).
  - `SpiIocTransfer`, `spi_ioc_message()`, `SpiStatusProbe` / `LinuxSpiStatusProbe`, and `run_stage1b_status_probe()` in `elan7001-transport` using `SPI_IOC_MESSAGE(2)` (`TX [0x03, 0xFF]`, `RX 1 byte`, `cs_change = 0`), preflight validation, byte-count validation, and exact `+1 message, +2 transfers, +3 bytes` statistics delta verification.
  - Mocked unit tests for `SPI_IOC_MESSAGE` encoding, `0x03` opcode guard, exact delta pass/mismatch detection, slow transfer warnings, wrong-driver preflight rejection, `TimedOut` propagation, and `probe-status` CLI formatting.
- 5-crate Rust workspace scaffolding (`elan7001-transport`, `elan7001-protocol`, `elan7001-capture`, `elan7001-matcher`, `elan7001-cli`).
- Stage 1A zero-traffic diagnostics (`cargo run --release -p elan7001-cli -- diagnose`):
  - Sysfs SPI/ACPI/PCI and `hidraw` topology verification + SPI statistics before/after delta check.
  - Pure-Rust HID 1.11 report descriptor parser identifying Vendor-Defined Collection (`0xFF00`) and Feature Report `0x0E`.
  - Read-only `SPI_IOC_RD_*` and `HIDIOCG*` ioctl probes with explicit `PermissionDenied` reporting.
  - Mocked sysfs/ioctl/HID descriptor unit tests across workspace (`15` tests passing: `11` transport, `2` cli, `1` protocol, `1` matcher).
  - Verified live unprivileged and privileged `elan7001-cli diagnose` output on ASUS VivoBook X415EA:
    - Hardware-confirmed SPI parameters (`mode=0`, `8 bits/word`, `lsb_first=false`, `max_speed_hz=12,000,000`, `spidev.bufsiz=4096`).
    - Hardware-confirmed companion HID (`HIDIOCGRAWINFO: bustype=0x0018, vendor=0x04f3, product=0x3128`, `384`-byte descriptor with `7` collections, `26` fields, Feature Report `0x0E`).
    - Verified `zero_traffic=true` (`+0` messages, `+0` transfers, `+0` bytes) before and after ioctl queries.
    - Explicit `PermissionDenied` reported when invoked without `sudo` on `/dev/spidev0.0` and `/dev/hidraw5`.
- Phase 0 hardware and protocol research report ([docs/RESEARCH_REPORT.md](docs/RESEARCH_REPORT.md)).
- Hardware identification and system topology documentation for ASUS VivoBook X415EA ([docs/HARDWARE.md](docs/HARDWARE.md)).
- Initial protocol specification distinguishing verified vs. unverified SPI and HID behaviors ([docs/PROTOCOL.md](docs/PROTOCOL.md)).
- Safe, read-only Milestone 1 diagnostic plan ([docs/DIAGNOSTIC_PLAN.md](docs/DIAGNOSTIC_PLAN.md)).
- Project tracking files: [KNOWN_ISSUES.md](KNOWN_ISSUES.md), [TODO.md](TODO.md), and [README.md](README.md).

### Fixed (Stage 1A Code & Safety Review)
- Avoided masking parent-directory `PermissionDenied` behind `Path::exists()` in `diagnose.rs` by invoking `probe_config`/`probe_hidraw` directly.
- Validated touchpad VID:PID from parsed sysfs `HID_ID` (`parse_hid_id`) and ACPI `hid`/`physical_node` fields rather than relying solely on sysfs directory basenames.
- Tightened `SpiStatisticsDelta::is_zero_traffic()` to require zero delta across all `statistics/` counters (`non_zero_deltas.is_empty()`), including `errors`, `timedout`, and `spi_sync`.
- Hardened HID report descriptor parser (`hid_descriptor.rs`) to reject `Pop` underflow, `End Collection` underflow, unclosed collections at EOF, and >16-bit `Usage Page` values, while tracking `ancestor_usage_pages` for nested collections.
- Rejected non-positive `HIDIOCGRDESCSIZE` responses in `hidraw.rs` and deduplicated read-only `ioctl` FFI into private `ioctl_raw.rs`.
