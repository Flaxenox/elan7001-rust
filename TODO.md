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
- [ ] Run user-authorized `probe-version` (`0x0A`) and record raw byte in `docs/PROTOCOL.md`.
- [ ] Inspect ACPI DSDT `_CRS` for `\_SB_.PC00.SPI0.FPRT` (read-only) to check for any GPIO resources.
- [ ] **Phase 3 (Gated on Phase 2 results):** Enable read-only `0x00..=0x3F` register dump (`reg | 0x40`) with NO register writes, NO `0x31` swreset, and NO HID reset.
- [ ] Update `docs/PROTOCOL.md`, `docs/HARDWARE.md`, `KNOWN_ISSUES.md`, and `CHANGELOG.md` with observed diagnostic outputs.

## Phase 2: Controlled Reset & Calibration Verification
- [ ] Verify whether `spidev.bufsiz` must be raised (`>= 32768`) before attempting any `0x10` frame read.
- [ ] Verify software reset (`0x31`) and (only if needed) HID reset (`0x0E` feature report) while monitoring touchpad functionality (`hid-multitouch`).
- [ ] Verify HV calibration register sequence (`Page 0` / `Page 1` / `GDAC` search) without the `line_ptr` union bug.
- [ ] Capture raw background and finger test frames and verify sensor dimensions & orientation (`ELANSPI_90LEFT_ROTATE` vs others).

## Phase 3: Independent Acquisition & Matching Pipeline
- [ ] Implement `elan7001-capture` (background subtraction, quantile contrast normalization, Gaussian denoising, finger-presence detection).
- [ ] Evaluate press-mode vs. swipe-mode capture on actual X415EA sensor captures.
- [ ] Design & benchmark `elan7001-matcher` (e.g., keypoint/ridge or SIFT-like/ORB/minutiae matcher in pure Rust or well-isolated FFI) with reproducible false-accept / false-reject test corpus.
- [ ] Build reproducible unit/integration tests with mocked SPI traces and recorded synthetic/anonymized test fixtures (never commit real biometric prints to git).
