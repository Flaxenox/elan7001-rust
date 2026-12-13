# Safe First Diagnostic Implementation Plan (Milestone 1)

> **Guiding Rule:** Read-only first. Never write arbitrary SPI commands, never modify registers (`reg | 0x80`), and never alter touchpad HID state during Milestone 1.

---

## Stage 1A — Zero-Traffic System & Device Inspection (Verified Complete)

Implemented in `elan7001-transport` (`sysfs`, `spidev`, `hidraw`, `hid_descriptor`, `diagnose`) and invoked via `cargo run --release -p elan7001-cli -- diagnose`.

### Observed Stage 1A Execution Results (Privileged & Unprivileged)
- **Zero-traffic verified:** `messages=+0, transfers=+0, bytes=+0 (tx=+0/rx=+0), zero_traffic=true`.
- **Sysfs SPI/ACPI verified (`[HARDWARE-CONFIRMED]`):** `/dev/spidev0.0` → `spi-ELAN7001:00` (`driver=spidev`, `modalias=acpi:ELAN7001:`, `bufsiz=4096`), host `intel-lpss` (`8086:A0AA`, subsys `1043:17D2`), ACPI `ELAN7001:00` (`\_SB_.PC00.SPI0.FPRT`, `status=15`).
- **Privileged `spidev` ioctl parameters (`[HARDWARE-CONFIRMED]`):**
  - `SPI_IOC_RD_MODE32`: `0` (`CPOL=false`, `CPHA=false`, active-low CS)
  - `SPI_IOC_RD_BITS_PER_WORD`: `8`
  - `SPI_IOC_RD_LSB_FIRST`: `false` (MSB-first)
  - `SPI_IOC_RD_MAX_SPEED_HZ`: `12,000,000 Hz` (`12 MHz`)
- **Privileged `hidraw` & Descriptor verified (`[HARDWARE-CONFIRMED]`):** `/dev/hidraw5` → `0018:04F3:3128.0006` (`hid-multitouch`, `ASUE1301:00 04F3:3128`), `HIDIOCGRAWINFO` (`bustype=0x0018, vendor=0x04f3, product=0x3128`), `384`-byte `report_descriptor` (`7` collections, `26` fields) confirming Feature Report `0x0E` (`UsagePage=0xFF00`, `usages=[1, 197]`, `8` bits × `4`, `0..=255`) inside `Application` (`0x0001`).
- **Unprivileged Permission Limitations:** Opening `/dev/spidev0.0` or `/dev/hidraw5` without `sudo` reports explicit `PermissionDenied` (`root:root 0600`).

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

## Stage 1B — Gated Read-Only SPI Sensor Probe (`elan7001-cli probe-status`)

Stage 1A hardware-confirmed `SPI mode 0`, `8 bits/word`, `MSB-first`, `12,000,000 Hz`, and `spidev.bufsiz = 4096`. Because every Stage 1B command uses at most `3` bytes (`<= 4096` with >1300x headroom), Stage 1B requires **no** `spidev.bufsiz` change and **no** chunk splitting.

### Observed Stage 1B Complete Results (Hardware-Confirmed)
- **`0x03` SPI Status (`probe-status`):** Returned **`0x41`** (`0b0100_0001`, decimal `65`); `+1` message, `+2` transfers (`+3` bytes: `+2` TX, `+1` RX), `0` errors, `0` timeouts. Bit 2 (`0x04`, image/line ready) is clear; Bit 0 (`0x01`) and Bit 6 (`0x40`) remain hypotheses.
- **`0x08` Raw Height (`probe-height`):** Returned **`0x4F`** (decimal `79`); `+1` message, `+2` transfers (`+3` bytes: `+2` TX, `+1` RX), `0` errors, `0` timeouts. Source-derived interpretation: `raw + 1 = 80`.
- **`0x09` Raw Width (`probe-width`):** Returned **`0x4F`** (decimal `79`); `+1` message, `+2` transfers (`+3` bytes: `+2` TX, `+1` RX), `0` errors, `0` timeouts. Source-derived interpretation: `raw + 1 = 80` (`80 × 80`).
- **`0x0A` Raw IC Version (`probe-version`):** Returned **`0x21`** (`0b0010_0001`); `+1` message, `+2` transfers (`+3` bytes: `+2` TX, `+1` RX), `0` errors, `0` timeouts. Source-derived interpretation: `(0x21 & 0x70) >> 4 = 2` (`eFSA80SC`, `sensor_id = 0x0E`, `is_otp_model = false`, HV 2-page calibration).
- **Upstream Read-Verified Register Baseline (`dump-regs`, active boot page unconfirmed):** Returned `0x07=0x00`, `0x17=0x00`, `0x27=0x00`, `0x28=0x00`, `0x3D=0xFD`; `+5` messages, `+10` transfers, `+10` bytes (`+5` TX, `+5` RX), `0` errors, `0` timeouts, `exact_match=true`.

### Read-Only Register Probing & Gated Capture Readiness (Next Hardware Steps)
- **Read-only (`probe-reg 0x17` / `dump-regs`):** Uses dedicated `SpiRegisterReadProbe` (`LinuxSpiRegisterProbe` — no write/reset/calib/capture methods) executing `SPI_IOC_MESSAGE(2)` (`TX [reg | 0x40]` 1B, `RX` 1B, `cs_change = 0`) with preflight `mode=0, 8bpw, MSB-first` checks and per-transfer latency warnings.
- **Default Safe Scope (`[0x07, 0x17, 0x27, 0x28, 0x3D]`):** Default `dump-regs` only reads the `5` addresses explicitly read by `elanspi_read_register` in upstream `libfprint` `elanspi.c`; the remaining `59` undocumented/write-only addresses are excluded unless explicitly overridden (`--include-unverified-0x00-0x3f` / `--allow-unverified`).
- **Mid-dump Abort Preservation:** If any read fails partway through, `stats_after`, partial register values, warnings, and sysfs delta verification are still captured and printed.
- **State-changing operations (`capture-raw`, `enroll`, `verify`):** Require explicit `--confirm-hardware-write` (and `--allow-hid-reset` when resetting `/dev/hidraw5`) plus `spidev.bufsiz >= 16640` (`options spidev bufsiz=32768`), keeping all read-only `diagnose`/`probe-*`/`dump-regs` commands isolated from writes.
- **Safety Guarantees:**
  - `tx[0]` is allowlist-checked (`0x03 | 0x08 | 0x09 | 0x0A` with `tx[1] == 0xFF`); any other opcode fails with `SafetyCheckFailed`.
  - Uses a single `SPI_IOC_MESSAGE(2)` ioctl per command (`xfer[0]` TX `[cmd, 0xFF]` with `cs_change = 0`, `xfer[1]` RX `1` byte with `cs_change = 0`).
  - Preflight verifies `spi-ELAN7001:00`, `driver == "spidev"`, `mode == 0`, `bits_per_word == 8`, `max_speed_hz > 0`, and `bufsiz >= 2`.
  - Postflight verifies kernel byte return (`3`) and exact statistics delta (`+1` message, `+2` transfers, `+3` bytes, `+2` TX, `+1` RX, `0` errors, `0` timedout).

### Framing & Chip-Select Guarantees (Source-Code-Derived)
- Each probe command uses a single `SPI_IOC_MESSAGE(2)` ioctl (`xfer[0]` TX with `cs_change = 0`, `xfer[1]` RX with `cs_change = 0`), leaving `speed_hz = 0` and `bits_per_word = 0` to inherit the verified `12 MHz` / `8`-bit kernel setup.
- Per Linux `drivers/spi/spi.c` (`spi_transfer_one_message`), `cs_change = 0` between `xfer[0]` and `xfer[1]` keeps CS asserted continuously across command and response bytes, then deasserts CS on completion — matching `libfprint`'s `fpi-spi-transfer.c` and the historical `503`/`755` `0-1`/`2-3` byte transfers in `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/`.

### Strict Prohibitions (Hard-Enforced in Code)
- **NO** `reg | 0x80` register writes.
- **NO** `0x07` page-select writes, `0x31` software resets, `0x04` calibration, or `0x01`/`0x10` capture commands.
- **NO** `HIDIOCSFEATURE` writes or any access to `/dev/hidraw5`.
- **NO** arbitrary or undocumented opcodes.

### Phased Read-Only Execution Sequence
1. **Preflight:** Re-run Stage 1A topology + `bufsiz` check and snapshot `spi-ELAN7001:00/statistics/` before any transfer.
2. **Single-Command Gate (`0x03` SPI Status):** Send **only** `SPI_IOC_MESSAGE(2)` (`tx=[0x03, 0xFF]`, `rx=1 byte`). Log raw status byte and verify statistics incremented by exact expected `+1` message, `+2` transfers (`+2` TX, `+1` RX), `errors=+0`, `timedout=+0`.
3. **Geometry & Version Identification (`0x08`, `0x09`, `0x0A`):**
   - `0x08` (`tx=[0x08, 0xFF]`, `rx=1`), `0x09` (`tx=[0x09, 0xFF]`, `rx=1`), `0x0A` (`tx=[0x0A, 0xFF]`, `rx=1`).
   - Record raw bytes verbatim and check whether sensor responds cleanly without prior reset (if `0x00`/`0xFF`, report that without issuing a reset).
4. **Read-Only Register Baseline (`0x00..=0x3F`):**
   - For each `reg` in `0x00..=0x3F`, issue `SPI_IOC_MESSAGE(2)` (`tx=[reg | 0x40]`, `rx=1`).
   - Note explicitly that active page (`0` vs `1` on HV sensors) is unverified without `0x07` page selection.
5. **Postflight:** Snapshot `spi-ELAN7001:00/statistics/` after probing and verify exact transfer count (`68` messages, `136` transfers, `errors=+0`, `timedout=+0`) and zero change to touchpad state.

---

## Exit Criteria for Milestone 1

- Exact `max_speed_hz`, `mode`, `bits_per_word`, and `lsb_first` documented in `docs/HARDWARE.md` *(Complete in Stage 1A)*.
- Exact sensor dimensions, version byte, `0x03` status byte, and initial `0x00..=0x3F` register baseline documented in `docs/PROTOCOL.md` *(Stage 1B)*.
- Zero `errors` and zero `timedout` in `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/`.
- Only after Milestone 1 results are verified and documented will Milestone 2 (`bufsiz` adjustment + controlled reset/calibration/single-frame capture) begin.
