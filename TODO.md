# TODO & Roadmap

## Phase 0: Hardware & Protocol Research (Current)
- [x] Investigate upstream Linux (`spidev`, `spi.c` ACPI parsing) and `libfprint` (`elanspi.c`, `elanspi.h`, `fpi-spi-transfer.c`).
- [x] Survey community reverse-engineering (`mincrmatt12/elan-spi-fingerprint`) and downstream patches (`elanspi-press`, `LiorMast/libfprint-elan-3104`, `kavindamihiran/asus-x513-fingerprint-linux`).
- [x] Verify `/dev/spidev0.0` ↔ `spi-ELAN7001:00` ↔ ACPI `ELAN7001:00` mapping via sysfs.
- [x] Verify touchpad `ASUE1301:00 04F3:3128` HID report descriptor for Vendor Feature Report `0x0E`.
- [x] Analyze `journalctl` and SPI statistics to diagnose `timed out waiting for image`.
- [x] Document verified vs. unverified protocol details and safe diagnostic plan.

## Phase 1: Safe Read-Only Diagnostics (Next — Awaiting Approval)
- [ ] Scaffold Rust workspace (`elan7001-transport`, `elan7001-protocol`, `elan7001-cli`, etc.).
- [ ] Implement zero-bus-traffic sysfs & `spidev` ioctl inspector (`SPI_IOC_RD_MODE32`, `SPI_IOC_RD_BITS_PER_WORD`, `SPI_IOC_RD_MAX_SPEED_HZ`, `SPI_IOC_RD_LSB_FIRST`, `bufsiz`).
- [ ] Implement read-only `hidraw` descriptor/info check (`HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, `HIDIOCGRDESC`) verifying `04F3:3128` without writing feature reports.
- [ ] Implement strictly read-only SPI sensor identification probe (`0x03` status, `0x08` height, `0x09` width, `0x0A` version, read-only register dump `0x00..0x3F` using `reg | 0x40` with NO register writes, NO `0x31` swreset, and NO HID reset first).
- [ ] Inspect ACPI DSDT `_CRS` for `\_SB_.PC00.SPI0.FPRT` (read-only) to check SPI speed/mode and any GPIO resources.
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
