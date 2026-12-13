# Known Issues & Development Tracking

> **Policy:** Never delete historical findings when an issue is resolved. Mark entries as `[RESOLVED]` with verification evidence and date.

---

## 1. Confirmed Bugs & Failures

### KI-001: `libfprint` Enrollment Fails with `timed out waiting for image`
- **Status:** `CONFIRMED` (Baseline observation on target hardware; we are replacing `libfprint`, not patching it)
- **Observed Behavior:** `fprintd` detects `ElanTech Embedded Fingerprint Sensor`, then logs:
  `Device reported an error during identify for enroll: timed out waiting for image`
- **Source Location in Upstream `libfprint`:** `libfprint/drivers/elanspi.c` (`elanspi_capture_hv_handler`, `ELANSPI_CAPTHV_RECV_IMAGE`).
- **Evidence on Target Machine:**
  - `journalctl -u fprintd` logged the exact string twice (`16:53:00` and `16:53:37`).
  - `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/` recorded `33771` RX bytes across `775` messages (`transfer_bytes_histo_4096-8191 = 8`, `transfer_bytes_histo_256-511 = 2`), which equals two `16640`-byte reads (`2 * (4 * 4096 + 256)`) plus status/register reads.

### KI-002: `spidev.bufsiz` Default (4096) Splits HV Frame Transfers
- **Status:** `CONFIRMED` (Hardware/OS configuration blocker for full-frame HV reads)
- **Details:** `/sys/module/spidev/parameters/bufsiz` defaults to `4096` in Linux (`drivers/spi/spidev.c`). An HV `eFSA80SC` (`80x80`) frame readout requires `16,640` RX bytes (`80 * (80 * 2 + 48)`) plus `2` TX bytes (`0x10, 0x00`), totaling `16,642` bytes.
- **Impact:** Single `SPI_IOC_MESSAGE` transfers >4096 bytes fail with `-EMSGSIZE` unless `bufsiz >= 16642` (community drivers recommend `32768`).
- **Potential Fix (for later capture phase):**
  - Configure `options spidev bufsiz=32768` (or `65536`) in `/etc/modprobe.d/`, OR test multi-segment `SPI_IOC_MESSAGE(N)` within a single ioctl if `spidev` allows `bufsiz` per-message vs per-transfer (note: `spidev.c` checks *total* message length against `bufsiz`, so increasing `spidev.bufsiz` is required for single-CS `>4096`-byte `spidev` reads).
- **Testing Status:** Not yet modified on host (awaiting Phase 1 read-only diagnostics first).

### KI-003: Upstream `libfprint` `fpi-spi-transfer.c` Inverted `cs_change` Check
- **Status:** `CONFIRMED` (Upstream `libfprint` bug; design avoidance in `elan7001-rust`)
- **Details:** In `libfprint/fpi-spi-transfer.c` (`transfer_chunk`), `if (full_length < *transferred + len)` is always false because `*transferred + len <= full_length`. Thus `cs_change` is never set when splitting transfers across `block_size` chunks, deasserting Chip Select mid-frame after 4096 bytes.
- **Impact on `elan7001-rust`:** Our `elan7001-transport` crate must enforce single-ioctl transfers checked against `/sys/module/spidev/parameters/bufsiz` and return an explicit `BufferTooSmall` error rather than silently splitting CS-sensitive frame reads.

### KI-004: Upstream `elanspi.c` HV Calibration Union Aliasing (`gdac_value` Clobbered to `0`)
- **Status:** `CONFIRMED` (Upstream `libfprint` bug documented by `LiorMast/libfprint-elan-3104` commit `60d93caeb7b278ec9bbd65aa13a83457132d8f03`)
- **Details:** In `elanspi.c`, `old_data.line_ptr = 0` inside `elanspi_capture_hv_handler` overwrites the upper byte of `hv_data.gdac_value` in the shared C union (`0x100 -> 0x000`).
- **Impact on `elan7001-rust`:** Rust `enum` state representation eliminates C union aliasing bugs by construction.

### KI-005: Upstream `elanspi.c` `WAITUP` / `capture_ssm` Lifecycle Race
- **Status:** `CONFIRMED` (Upstream `libfprint` bug documented by `kavindamihiran/asus-x513-fingerprint-linux` patch `02-elanspi-capture-race-fix.patch`)
- **Details:** Reporting finger-up before SSM completion starts a second capture state machine before the first finishes, causing `EBADF` / stuck claims on deactivation.

---

## 2. Hardware Communication Issues & Blockers

### BLK-001: Root / Device Node Permissions for `/dev/spidev0.0` and `/dev/hidraw5`
- **Status:** `ACTIVE BLOCKER` (For unprivileged execution; bypassed via explicit `sudo` during authorized diagnostics)
- **Details:** Both `/dev/spidev0.0` (`crw------- root:root`) and `/dev/hidraw5` (`crw------- root:root`) are root-only by default. Running `elan7001-cli diagnose` unprivileged explicitly reported `PermissionDenied` for both nodes, whereas privileged `sudo cargo run --release -p elan7001-cli -- diagnose` succeeded cleanly.
- **Potential Fixes:**
  - Run diagnostic binary with explicit user-authorized privilege (`sudo`) during Phase 1, or create a scoped udev rule matching `SUBSYSTEM=="spidev", ATTRS{modalias}=="acpi:ELAN7001:"` (avoiding blanket `0666` on all `hidraw*` devices, which would expose keyboard/touchpad input).
- **Testing Status:** Confirmed in both unprivileged and privileged Stage 1A runs.

### BLK-002: ACPI `SpiSerialBusV2` Parameters Not Exposed Directly in Sysfs
- **Status:** `[PARTIALLY RESOLVED]` (2026-12-13 — `spidev` parameters verified; DSDT GPIO inspection still pending)
- **Details:** `/sys/firmware/acpi/tables/DSDT` is `0400 root:root`, and `/sys/bus/spi/devices/spi-ELAN7001:00/` does not expose `max_speed_hz`, `mode`, or `bits_per_word` as sysfs text files.
- **Resolution & Remaining Gap:** Privileged Stage 1A `SPI_IOC_RD_*` queries hardware-confirmed `mode=0`, `8 bits/word`, `lsb_first=false`, and `max_speed_hz=12,000,000`. Checking whether DSDT declares any `GpioInt`/`GpioIo` resources for `\_SB_.PC00.SPI0.FPRT` remains pending authorized DSDT inspection.

### BLK-003: Missing System C Linker (`cc` / `gcc`) Blocks Native Binary Linking
- **Status:** `[RESOLVED]` (2026-12-13)
- **Details:** `rustc 1.100.1` and `cargo 1.100.1` initially failed to link binaries because `gcc`/`build-essential` was not installed (`error: linker 'cc' not found`).
- **Resolution & Verification:** Host C build toolchain was installed by the user. `cargo test --workspace` (12 unit tests), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and `cargo run --release -p elan7001-cli -- diagnose` all executed and passed.

---

## 3. Unverified Assumptions (Must Be Tested Before Protocol Implementation)

1. **Exact Sensor Silicon Variant & Geometry Confirmation:** Sysfs SPI stats (`16,640`-byte reads), `elanspi` HV timeout strings, and the live `0x08` (`0x4F`) + `0x09` (`0x4F`) raw bytes (source-derived **`80 × 80`** geometry) point toward `eFSA80SC` (`sensor_id = 0x0E`, `80x80`, HV mode, non-OTP) or `eFSA80SA` (`0x0C`, `80x80`, old mode), **but** the `80 × 80` (`raw + 1`) interpretation is source-code-derived (not independently confirmed until frame readout), and `0x0A` (version) and `0x17` have not yet been read from the hardware.
2. **HID Reset Necessity & Side Effects on Touchpad `04F3:3128`:** While `ASUE1301:00 04F3:3128` exposes Vendor Feature Report `0x0E` (4 bytes), it is not yet verified whether opening `/dev/hidraw5` and issuing `HIDIOCSFEATURE(5)` for `{0x0E, 0, 0, 0, 0}` is strictly required when `SPIStatus` already shows ready, or if any post-reset delay (`20 ms` in prototype vs `0 ms` in `libfprint`) is needed, and whether touchpad pointer/multitouch input experiences any transient hiccup.
3. **Physical Sensor Mounting & Scan Type:** `elanspi.h` sets `ELANSPI_90LEFT_ROTATE` for `04F3:3128` and `FP_SCAN_TYPE_SWIPE` globally; whether the X415EA sensor is physically used as a press sensor (like X513/X412 `eFSA80SC`) and its exact orientation remain to be verified once safe image capture is achieved.
4. **GPIO Interrupts / Wake-on-Touch:** Whether `ELAN7001:00` in X415EA DSDT declares any GPIO interrupt/reset lines (ACPI `_CRS` `GpioInt`/`GpioIo`) is currently unverified without reading DSDT.
5. **Pre-Reset Read Response & Active Register Page:** Live `0x03` (`0x41`), `0x08` (`0x4F`), and `0x09` (`0x4F`) probes all responded cleanly prior to any software or HID reset. Whether `0x0A` also returns a valid pre-reset byte and whether register page `0` or `1` is active on initial `reg | 0x40` reads remain unverified.
6. **`0x03` Status Bit 6 (`0x40`) Meaning:** Live `0x03` returned `0x41` (`0x40 | 0x01`). Bit 2 (`0x04`, image/line ready) is source-confirmed `0`; Bit 0 (`0x01`) is hypothesized as reset/ready (`notes.txt`); Bit 6 (`0x40`) was also observed in community `eFSA80SC` pre-reset `0x4D` logs (clearing to `0x01` on `0x31` SW reset), but its exact hardware meaning is undocumented and unverified.

---

## 4. Failed Experiments & Results

- *None yet in `elan7001-rust` (Stage 1B `0x03`, `0x08`, and `0x09` probes all succeeded with `0` errors and `0` timeouts).*
- Historical baseline failure: Stock Ubuntu `fprintd 1.94.5` + `libfprint-2-2 1:1.95.2+tod1-1ubuntu2` with `spidev.bufsiz=4096` failed during enrollment with `timed out waiting for image`.
