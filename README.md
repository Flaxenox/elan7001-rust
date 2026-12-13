# elan7001-rust

Independent userspace Linux fingerprint driver in **Rust** for the **ELAN7001** SPI fingerprint sensor (targeted on the **ASUS VivoBook X415EA**), without depending on `libfprint` or `fprintd`.

> **Development Status:** **Phase 1B (Phase 2 Active) — `0x03` (`0x41`), `0x08` (`0x4F`), `0x09` (`0x4F`) Verified; `probe-version` (`0x0A`) Next**  
> Stage 1A zero-traffic diagnostics, Stage 1B Phase 1 (`0x03` → `0x41`), and Stage 1B Phase 2 geometry (`0x08` → `0x4F`, `0x09` → `0x4F`, source-derived **`80 × 80`** geometry — not yet independently confirmed) succeeded on the target ASUS VivoBook X415EA with exact `+1` message, `+2` transfers, `+3` bytes per probe, `0` errors, `0` timeouts. Next gated command: `probe-version` (`0x0A`). Register reads, resets, calibration, capture, and HID writes remain unexecuted/disabled.

---

## Target Hardware

| Component | Observed Value |
|---|---|
| Laptop | ASUS VivoBook X415EA (`VivoBook_ASUSLaptop X415EA_X415EA`) |
| BIOS | `X415EA.316` |
| Fingerprint ACPI ID | `ELAN7001` (`\_SB_.PC00.SPI0.FPRT`, status `15`) |
| SPI Controller | Intel LPSS `pxa2xx-spi.3` (`0000:00:1e.2`, PCI `8086:A0AA`, subsys `1043:17D2`) |
| SPI Device | `spi-ELAN7001:00` (`MODALIAS=acpi:ELAN7001:`) |
| Kernel Driver / Node | `spidev` → `/dev/spidev0.0` |
| Touchpad (Companion HID) | `ASUE1301:00 04F3:3128` (`0018:04F3:3128.0006`, `hid-multitouch`) |
| OS / Kernel | Ubuntu Linux (`7.3.0-15-generic`) |

See [docs/HARDWARE.md](docs/HARDWARE.md) for full sysfs, HID descriptor, and SPI statistics observations.

---

## Project Goals

1. **Pure Userspace Rust Implementation:** Communicate directly via Linux `spidev` (`/dev/spidevN.M`) and `hidraw` (only if hardware reset is verified necessary, without interfering with `hid-multitouch` touchpad input).
2. **No `libfprint` / `fprintd` Dependency:** Independent library + CLI/daemon architecture.
3. **Strict Modularity:**
   - `elan7001-transport`: Safe wrappers around Linux `spidev` & `hidraw` ioctls, sysfs discovery, and `bufsiz` checks.
   - `elan7001-protocol`: Typed, verified ELAN SPI register/command codecs, state machines, and sensor tables.
   - `elan7001-capture`: Background subtraction, calibration, finger presence detection, frame normalization/denoising.
   - `elan7001-matcher`: Independent fingerprint feature extraction / matching (evaluated for small press/swipe sensor geometry).
   - `elan7001-cli`: Safe read-only diagnostic tools, capture inspection, and enrollment/verification CLI.
4. **Evidence-First Engineering:** Research first, verify with read-only diagnostics second, implement protocol commands third. Never transmit arbitrary or unverified SPI commands.

---

## Diagnostic Usage & Safety Boundaries

### Stage 1A (Zero-Traffic)
```bash
cargo run --release -p elan7001-cli -- diagnose
```
- Opens `/dev/spidev0.0` and `/dev/hidraw5` strictly `O_RDONLY`, invokes only `SPI_IOC_RD_*` and `HIDIOCG*` ioctls, and verifies `zero_traffic=true` via before/after SPI statistics.

### Stage 1B Phase 1 & Phase 2 (Gated Single-Command Read Probes — Requires User Authorization)
```bash
sudo cargo run --release -p elan7001-cli -- probe-status   # 0x03 (verified: 0x41)
sudo cargo run --release -p elan7001-cli -- probe-height   # 0x08 (verified: 0x4F; source-derived +1 = 80)
sudo cargo run --release -p elan7001-cli -- probe-width    # 0x09 (verified: 0x4F; source-derived +1 = 80)
sudo cargo run --release -p elan7001-cli -- probe-version  # 0x0A only (next)
```
- Each subcommand executes **only** its single `SPI_IOC_MESSAGE(2)` transfer (`TX [cmd, 0xFF]`, `RX 1 byte`, `cs_change=0`), never batching commands automatically.
- Verifies preflight topology (`spi-ELAN7001:00`, `driver=spidev`, `mode=0`, `8 bpw`, `max_speed_hz > 0`, `bufsiz >= 2`), kernel transfer byte count (`3`), and exact statistics delta (`+1` message, `+2` transfers, `+3` bytes, `0` errors, `0` timeouts).
- All other opcodes (`reg | 0x40`, resets, calibration, page select, capture, `HIDIOCSFEATURE`) remain disabled.

---

## Workspace Structure

```text
elan7001-rust/
├── Cargo.toml                  # Workspace manifest
├── README.md
├── CHANGELOG.md
├── KNOWN_ISSUES.md
├── TODO.md
├── docs/
│   ├── HARDWARE.md             # Verified local hardware & sysfs/HID mapping
│   ├── PROTOCOL.md             # Verified vs. unverified SPI/HID protocol details
│   ├── RESEARCH_REPORT.md      # Phase 0 research report & upstream analysis
│   └── DIAGNOSTIC_PLAN.md      # Safe, read-only diagnostic execution plan
└── crates/
    ├── elan7001-transport/     # Linux spidev/hidraw read-only ioctls, sysfs, HID descriptor parser
    ├── elan7001-protocol/      # Verification classifications & source-derived constants (no TX cmds yet)
    ├── elan7001-capture/       # Image acquisition boundary (scaffold)
    ├── elan7001-matcher/       # Feature extraction & matching boundary (scaffold)
    └── elan7001-cli/           # Stage 1A zero-traffic `diagnose` CLI
```

---

## Key Research Findings (Summary)

1. **`/dev/spidev0.0` is confirmed** to be `spi-ELAN7001:00` via `/sys/class/spidev/spidev0.0/device`.
2. **Touchpad HID Descriptor Confirmed:** `ASUE1301:00 04F3:3128` declares Vendor-Defined Feature Report ID `0x0E` (4 bytes), matching the `elanspi` HID reset mechanism (`{0x0E, 0x00, 0x00, 0x00, 0x00}`).
3. **Root Causes of `timed out waiting for image`:**
   - `spidev.bufsiz` is `4096` bytes on this system; HV frame reads (`16,640` bytes for `80x80` `eFSA80SC`) are split across 5 `SPI_IOC_MESSAGE` ioctls (`4x4096 + 256`), and `libfprint`'s `fpi-spi-transfer.c` has an inverted `cs_change` comparison (`full_length < *transferred + len`), dropping CS mid-frame.
   - `libfprint`'s `elanspi.c` contains an HV calibration union aliasing bug (`old_data.line_ptr = 0` overwrites the high byte of `hv_data.gdac_value`).
   - `ELANSPI_HV_CAPTURE_TIMEOUT_USEC` is only 50 ms, and HV `0xe` sensors use press-style geometry while upstream `elanspi` forces `FP_SCAN_TYPE_SWIPE`.

Full details are in [docs/RESEARCH_REPORT.md](docs/RESEARCH_REPORT.md) and [docs/PROTOCOL.md](docs/PROTOCOL.md).

---

## Documentation Index

- [docs/RESEARCH_REPORT.md](docs/RESEARCH_REPORT.md) — Complete Phase 0 hardware & upstream software research report
- [docs/HARDWARE.md](docs/HARDWARE.md) — VivoBook X415EA hardware topology, sysfs paths, and SPI/HID details
- [docs/PROTOCOL.md](docs/PROTOCOL.md) — Verified vs. unverified SPI & HID protocol reference
- [docs/DIAGNOSTIC_PLAN.md](docs/DIAGNOSTIC_PLAN.md) — Safe, read-only diagnostic plan (Milestone 1)
- [KNOWN_ISSUES.md](KNOWN_ISSUES.md) — Tracked bugs, blockers, unverified assumptions, and historical findings
- [TODO.md](TODO.md) — Roadmap and prioritized tasks
- [CHANGELOG.md](CHANGELOG.md) — Milestone and change history

---

## License

TBD (to be finalized for upstream/ecosystem compatibility, e.g. dual MIT/Apache-2.0 or LGPL-2.1-or-later).
