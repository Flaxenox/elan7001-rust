# Safe First Diagnostic Implementation Plan (Milestone 1)

> **Guiding Rule:** Read-only first. Never write arbitrary SPI commands, never modify registers (`reg | 0x80`), and never alter touchpad HID state during Milestone 1.

---

## Stage 1A — Zero-Traffic System & Device Inspection (Verified Complete)

Implemented in `elan7001-transport` (`sysfs`, `spidev`, `hidraw`, `hid_descriptor`, `diagnose`) and invoked via `cargo run --release -p elan7001-cli -- diagnose`.

### Observed Stage 1A Execution Results (Unprivileged)
- **Zero-traffic verified:** `messages=+0, transfers=+0, bytes=+0 (tx=+0/rx=+0), zero_traffic=true`.
- **Sysfs SPI/ACPI verified:** `/dev/spidev0.0` → `spi-ELAN7001:00` (`driver=spidev`, `modalias=acpi:ELAN7001:`, `bufsiz=4096`), host `intel-lpss` (`8086:A0AA`, subsys `1043:17D2`), ACPI `ELAN7001:00` (`\_SB_.PC00.SPI0.FPRT`, `status=15`).
- **Sysfs HID & Descriptor verified:** `/dev/hidraw5` → `0018:04F3:3128.0006` (`hid-multitouch`, `ASUE1301:00 04F3:3128`), `384`-byte `report_descriptor` parsed (`7` collections, `26` fields) confirming Feature Report `0x0E` (`UsagePage=0xFF00`, `usages=[1, 197]`, `8` bits × `4`, `0..=255`) inside `Application` (`0x0001`).
- **Expected Permission Limitations:** Opening `/dev/spidev0.0` (`SPI_IOC_RD_*`) and `/dev/hidraw5` (`HIDIOCG*`) without root returned explicit `PermissionDenied` errors.

### Enforced Safety Boundaries
- Device nodes (`/dev/spidev0.0`, `/dev/hidraw5`) are opened strictly `O_RDONLY` (`read(true).write(false)`).
- `SPI_IOC_MESSAGE` and `HIDIOCSFEATURE` are not defined, linked, or invoked anywhere in the workspace.
- No SPI writes, no HID feature reports, no resets, no calibration, and no image capture are performed.
- If `open()` returns `EACCES`/`EPERM`, the exact `PermissionDenied` error and path are reported without privilege escalation.
- SPI statistics (`/sys/bus/spi/devices/spi-ELAN7001:00/statistics/`) are snapshotted before and after inspection to confirm `zero_traffic=true`.

### Collected Checks

1. **Sysfs & Udev Topology Verification:**
   - Verify `/sys/bus/acpi/devices/ELAN7001:00` (`status == 15`, `path`, `modalias`).
   - Verify `/sys/bus/spi/devices/spi-ELAN7001:00` (`driver == spidev`) and `/sys/class/spidev/spidev0.0/device`.
   - Read `/sys/module/spidev/parameters/bufsiz` and warn if `< 16642`.
   - Snapshot `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/{messages,transfers,bytes_tx,bytes_rx,errors,timedout}` before and after diagnostics.
2. **Kernel `spidev` Parameter Query (`SPI_IOC_RD_*`):**
   - Open `/dev/spidev0.0` read-only (`O_RDONLY` or `O_RDWR` without transfers) and invoke:
     - `SPI_IOC_RD_MODE32`
     - `SPI_IOC_RD_LSB_FIRST`
     - `SPI_IOC_RD_BITS_PER_WORD`
     - `SPI_IOC_RD_MAX_SPEED_HZ`
   - Record exact ACPI-configured SPI mode (CPOL/CPHA/CS polarity), word size, and clock speed.
3. **Read-Only Touchpad `hidraw` Verification:**
   - Enumerate `/sys/class/hidraw/hidraw*` to locate `0018:04F3:3128.*`.
   - Query `HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, and `HIDIOCGRDESC` (read-only) to confirm VID `0x04F3`, PID `0x3128`, and Report ID `0x0E` (4-byte feature) without calling `HIDIOCSFEATURE`.
4. **ACPI DSDT Inspection (Manual / Read-Only):**
   - With user-authorized `sudo`, inspect `ELAN7001` (`FPRT`) in `/sys/firmware/acpi/tables/DSDT` using `iasl -d` to confirm `SpiSerialBusV2` parameters and check whether any `GpioInt` / `GpioIo` resources exist.

---

## Stage 1B — Strictly Read-Only SPI Sensor Probe (`elan7001-cli diag probe`)

Only after Stage 1A confirms valid SPI mode, word size, and clock speed, execute **read-only** SPI opcodes documented in `elanspi.c` (NO `0x80` register writes, NO `0x31` swreset, NO `0x04` calibration, NO `0x01` capture, NO HID reset):

1. **Read SPI Status (`0x03`):**
   - Single `SPI_IOC_MESSAGE(2)` (TX `[0x03, 0xFF]`, RX 1 byte) while keeping CS asserted across write+read (matching `fpi-spi-transfer.c` single-message semantics).
2. **Read Geometry & Version Info:**
   - `0x08` (Raw Height), `0x09` (Raw Width), `0x0A` (Raw Version).
   - Compare raw values against `elanspi_sensor_table` (`0x4F, 0x4F` → `80x80` `eFSA80SC` expected).
3. **Read-Only Register Dump (`0x00..=0x3F`):**
   - Issue `reg | 0x40` (1-byte TX, 1-byte RX) for `0x00..=0x3F` (64 bytes total, well within `bufsiz = 4096`).
   - Log hex values and verify `SPI_IOC_RD_*` + SPI statistics delta (`messages`, `errors`, `timedout`).
4. **Touchpad Sanity Check:**
   - Confirm `/dev/hidraw5` was untouched and `hid-multitouch` continues normal operation.

---

## Exit Criteria for Milestone 1

- Exact `max_speed_hz`, `mode`, `bits_per_word`, and `lsb_first` documented in `docs/HARDWARE.md`.
- Exact sensor dimensions, version byte, `0x03` status byte, and initial `0x00..=0x3F` register baseline documented in `docs/PROTOCOL.md`.
- Zero `errors` and zero `timedout` in `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/`.
- Only after Milestone 1 results are verified and documented will Milestone 2 (`bufsiz` adjustment + controlled reset/calibration/single-frame capture) begin.
