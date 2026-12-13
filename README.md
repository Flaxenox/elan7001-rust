# elan7001-rust

Independent userspace Linux fingerprint driver in **Rust** for the **ELAN7001** (`eFSA80SC`) SPI fingerprint sensor (targeted on the **ASUS VivoBook X415EA**), without depending on `libfprint` or `fprintd`.

> **Development Status:** **First Empty-Sensor Capture Verified (`eFSA80SC`, GDAC `0x0A4`, `0` Errors/Timeouts Without HID Reset); Next: First Live Finger Capture**
>
> Live hardware diagnostics (`diagnose`, `0x03=0x41`, `0x08=0x4F`, `0x09=0x4F`, `0x0A=0x21`, `dump-regs` `[0x07=0x00, 0x17=0x00, 0x27=0x00, 0x28=0x00, 0x3D=0xFD]`) and first empty-sensor `capture-raw --single-frame` succeeded on ASUS VivoBook X415EA with `bufsiz=32768` and `hid_reset=false` (`post_reset=0x01`, GDAC `0x0A4`, `+188` msgs, `+150,147` bytes, `0` errors, `0` timeouts). Finger-on-sensor ridge capture and matching validation come next.
>
> **Important Safety Notice:** Reset (`0x31`), HID reset (`0x0E`), calibration, register writes (`reg | 0x80`), and image capture (`0x01`/`0x10`) have **NOT** been executed against live hardware yet and are strictly gated behind `--confirm-hardware-write` (and `--allow-hid-reset`). All read-only diagnostic commands remain isolated from state-changing paths.

---

## Target Hardware

| Component | Observed Value |
|---|---|
| Laptop | ASUS VivoBook X415EA (`VivoBook_ASUSLaptop X415EA_X415EA`) |
| BIOS | `X415EA.316` |
| Fingerprint ACPI ID | `ELAN7001` (`\_SB_.PC00.SPI0.FPRT`, status `15`) |
| SPI Controller | Intel LPSS `pxa2xx-spi.3` (`0000:00:1e.2`, PCI `8086:A0AA`, subsys `1043:17D2`) |
| SPI Device | `spi-ELAN7001:00` (`MODALIAS=acpi:ELAN7001:`) |
| Kernel Driver / Node | `spidev` → `/dev/spidev0.0` (Mode `0`, `8`-bit, MSB-first, `12 MHz`, live `bufsiz=32768`) |
| Touchpad (Companion HID) | `ASUE1301:00 04F3:3128` (`0018:04F3:3128.0006`, `hid-multitouch`, `/dev/hidraw5`) |
| Confirmed Sensor Responses | `0x03=0x41`, `0x08=0x4F` (`80`), `0x09=0x4F` (`80`), `0x0A=0x21` (`eFSA80SC`); active-page regs `0x07=0x00`, `0x17=0x00`, `0x27=0x00`, `0x28=0x00`, `0x3D=0xFD` |
| OS / Kernel | Ubuntu Linux (`7.3.0-15-generic`) |

See [docs/HARDWARE.md](docs/HARDWARE.md) and [docs/PROTOCOL.md](docs/PROTOCOL.md) for complete verified details.

---

## Implemented Architecture

1. **`elan7001-protocol`** (`#![forbid(unsafe_code)]`):
   - `Stage1bReadCommand` (`0x03`, `0x08`, `0x09`, `0x0A`), `ReadRegisterCommand` (`0x00..=0x3F` → `reg | 0x40`).
   - Full `eFSA80SC` (`0x0E`) command codecs, verified `HV_PAGE0_TABLE` (`59` entries) and `HV_PAGE1_TABLE` (`64` entries), `GdacSearchState` 10-bit binary search (avoiding `libfprint`'s C union bug), and `decode_hv_frame` (`16,640`-byte `0xFF`-stripping + fixed-stride alternative) to `80×80` `u16` frames.
2. **`elan7001-transport`**:
   - Zero-traffic Stage 1A `sysfs`, `SPI_IOC_RD_*`, `HIDIOCG*`, and pure-Rust HID descriptor parser.
   - Read-only Stage 1B single-command info probes and `run_stage1b_register_reads`.
   - `SpiTransport` / `LinuxSpiTransport` (`SPI_IOC_MESSAGE` single-CS transfers enforcing `spidev.bufsiz >= 16640`, explicit `BufferTooSmall` errors with remediation instructions, and opt-in `allow_split_cs_fallback`) and `HidResetClient` / `LinuxHidResetClient` (`HIDIOCSFEATURE(5)` validated against `04F3:3128`).
3. **`elan7001-capture`** (`#![forbid(unsafe_code)]`):
   - `CaptureSession` orchestration (`initialize_and_calibrate`, `capture_raw_frame`, `capture_and_process_frame`).
   - Background pedestal subtraction (`correct_with_bg`), finger-presence classifier (`classify_finger_presence`), rotation (`Rotate90Left` etc.), quantile contrast normalization (`0%/30%/65%/100%`), 7-tap separable Gaussian smoothing, and `P5` PGM read/write.
4. **`elan7001-matcher`** (`#![forbid(unsafe_code)]`):
   - Image quality evaluation (`QualityReport`), local Z-score ridge normalization (`local_ridge_normalize`).
   - Rotation-aligned `3×3 × 8` (`72`-dim) local gradient descriptors around Shi-Tomasi ridge keypoints with parabolic orientation interpolation (`extract_sample`).
   - Multi-sample `EnrollmentTemplate`, mutual-nearest-neighbor + 2D rigid RANSAC geometric verification (`verify_probe`), and restrictive-permission (`0700`/`0600`) XDG `TemplateStore`.
5. **`elan7001-cli`** (`#![forbid(unsafe_code)]`):
   - Read-only diagnostics (`diagnose`, `probe-status`, `probe-height`, `probe-width`, `probe-version`, `probe-reg`, `dump-regs`).
   - Gated hardware commands requiring `--confirm-hardware-write` (`capture-raw`, `enroll`, `verify`).
   - Pure offline biometric/PGM commands (`inspect-pgm`, `enroll-pgm`, `verify-pgm`, `list-templates`, `delete-template`).

---

## CLI Usage

### Read-Only Hardware Diagnostics (Zero Writes)
```bash
sudo cargo run --release -p elan7001-cli -- diagnose
sudo cargo run --release -p elan7001-cli -- probe-status
sudo cargo run --release -p elan7001-cli -- probe-height
sudo cargo run --release -p elan7001-cli -- probe-width
sudo cargo run --release -p elan7001-cli -- probe-version
sudo cargo run --release -p elan7001-cli -- dump-regs          # Next read-only step (upstream-read regs [0x07, 0x17, 0x27, 0x28, 0x3D] only)
```

### Offline PGM / Matcher Workflow (No Hardware Required)
```bash
cargo run --release -p elan7001-cli -- inspect-pgm sample.pgm
cargo run --release -p elan7001-cli -- enroll-pgm <user> <finger> s1.pgm s2.pgm s3.pgm
cargo run --release -p elan7001-cli -- verify-pgm <user> <finger> probe.pgm
cargo run --release -p elan7001-cli -- list-templates
cargo run --release -p elan7001-cli -- delete-template <user> <finger>
```

### Gated Live Capture / Enroll / Verify (Requires `--confirm-hardware-write` & `bufsiz >= 16640`)
```bash
# Single-CS 16,640-byte readout requires raising spidev.bufsiz first:
sudo modprobe -r spidev && sudo modprobe spidev bufsiz=32768

# Capture single test frame to PGM (writes calibration tables & polls capture; refuses overwrite unless --overwrite):
sudo cargo run --release -p elan7001-cli -- capture-raw --out frame.pgm --confirm-hardware-write
```

---

## Known Limitations & Hardware Verification Status

- Live X415EA tests have confirmed `diagnose`, `0x03`, `0x08`, `0x09`, and `0x0A` only. `dump-regs`, `0x31` reset, HID reset `0x0E`, HV calibration convergence, real `16,640`-byte frame capture, physical mounting orientation (`Rotate90Left`), and real capacitive skin matching still require live user-authorized hardware testing.
- `elan7001-matcher` thresholds (`min_inliers = 8`, `QualityConfig`) are currently validated on synthetic curved-ridge data and unit/CLI E2E tests and must be tuned against live X415EA skin captures (`dry`/`wet`/partial overlap) before desktop PAM integration.
- GNOME / Linux PAM integration design & safe non-lockout rollout steps are documented in [docs/DESKTOP_INTEGRATION.md](docs/DESKTOP_INTEGRATION.md) (deferred until live capture/matching is verified).

---

## Documentation Index

- [docs/RESEARCH_REPORT.md](docs/RESEARCH_REPORT.md) — Phase 0 hardware & upstream software research
- [docs/HARDWARE.md](docs/HARDWARE.md) — ASUS VivoBook X415EA topology, sysfs, and HID metadata
- [docs/PROTOCOL.md](docs/PROTOCOL.md) — Complete `eFSA80SC` SPI & HID protocol reference (Hardware-Confirmed vs. Source-Verified vs. Unverified)
- [docs/DIAGNOSTIC_PLAN.md](docs/DIAGNOSTIC_PLAN.md) — Safe incremental hardware verification plan
- [docs/CAPTURE_PIPELINE_AUDIT.md](docs/CAPTURE_PIPELINE_AUDIT.md) — Complete first-image capture pipeline safety & correctness audit
- [docs/DESKTOP_INTEGRATION.md](docs/DESKTOP_INTEGRATION.md) — Standalone PAM & GNOME/GDM integration plan with rollback
- [KNOWN_ISSUES.md](KNOWN_ISSUES.md) — Confirmed bugs, blockers, and unverified assumptions
- [TODO.md](TODO.md) — Roadmap and verification checklist
- [CHANGELOG.md](CHANGELOG.md) — Project milestones and change log
