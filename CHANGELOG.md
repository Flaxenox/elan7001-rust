# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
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
