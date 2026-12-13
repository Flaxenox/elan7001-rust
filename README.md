# elan7001-rust

Independent userspace Linux fingerprint driver in **Rust** for the **ELAN7001** SPI fingerprint sensor (targeted on the **ASUS VivoBook X415EA**), without depending on `libfprint` or `fprintd`.

> **Development Status:** **Phase 1A — Privileged Zero-Traffic Hardware Diagnostics Complete**  
> The modular 5-crate Rust workspace builds cleanly, passes `cargo test --workspace` (15 unit tests), `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo fmt --all -- --check`. Privileged `elan7001-cli diagnose` hardware-confirmed `SPI mode 0`, `8 bits/word`, `MSB-first`, `12,000,000 Hz`, `spidev.bufsiz=4096`, `HIDIOCGRAWINFO 0018:04F3:3128`, `384`-byte HID descriptor (`7` collections, `26` fields, Feature Report `0x0E`), and `zero_traffic=true` (`+0` messages, `+0` transfers, `+0` bytes). Awaiting explicit approval for the Stage 1B read-only SPI probe.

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

## Stage 1A Diagnostic Usage & Safety Boundaries

```bash
cargo run --release -p elan7001-cli -- diagnose
```

Stage 1A enforces strict zero-traffic safety boundaries:
- Opens `/dev/spidev0.0` and `/dev/hidraw5` strictly `O_RDONLY` (never `O_RDWR`).
- Queries only read-only ioctls (`SPI_IOC_RD_MODE32`, `SPI_IOC_RD_BITS_PER_WORD`, `SPI_IOC_RD_LSB_FIRST`, `SPI_IOC_RD_MAX_SPEED_HZ`, `HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, `HIDIOCGRDESC`).
- Never defines or invokes `SPI_IOC_MESSAGE`, `HIDIOCSFEATURE`, SPI writes, resets, calibration, or image capture.
- Snapshots `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/` before and after inspection to verify `zero_traffic=true`.
- Reports `PermissionDenied` explicitly without escalating privileges.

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
