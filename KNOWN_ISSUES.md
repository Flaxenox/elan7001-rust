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
- **Status:** `[PARTIALLY RESOLVED]` (2026-12-13 — host live `bufsiz=32768` verified via `diagnose` with zero traffic; transient until reboot unless persisted in `/etc/modprobe.d/`)
- **Details:** `/sys/module/spidev/parameters/bufsiz` defaults to `4096` in Linux (`drivers/spi/spidev.c`). An HV `eFSA80SC` (`80x80`) frame readout requires `16,640` RX bytes (`80 * (80 * 2 + 48)`) plus `2` TX bytes (`0x10, 0x00`).
- **Impact:** Single-CS `SPI_IOC_MESSAGE` transfers `> 4096` bytes fail with `-EMSGSIZE` unless `bufsiz >= 16640` (`32768` recommended).
- **Mitigation Implemented in `elan7001-transport` & `elan7001-cli`:** `open_calibrated_session` enforces `bufsiz >= 16640` before issuing any capture/calibration commands, `--allow-split-cs` is explicitly rejected on all real-hardware CLI subcommands (`capture-raw`, `enroll`, `verify`), and `LinuxSpiTransport` fails with `TransportError::BufferTooSmall` if too small.
- **Host Status:** Confirmed `spidev.bufsiz = 32768` on current running kernel via zero-traffic `diagnose` (`messages=+0, transfers=+0, bytes=+0`).

### KI-003: Upstream `libfprint` `fpi-spi-transfer.c` Inverted `cs_change` Check
- **Status:** `CONFIRMED` (Upstream `libfprint` bug; design avoidance in `elan7001-rust`)
- **Details:** In `libfprint/fpi-spi-transfer.c` (`transfer_chunk`), `if (full_length < *transferred + len)` is always false because `*transferred + len <= full_length`. Thus `cs_change` is never set when splitting transfers across `block_size` chunks, deasserting Chip Select mid-frame after 4096 bytes.
- **Impact on `elan7001-rust`:** Enforced via `BufferTooSmall` preflight in `elan7001-transport`.

### KI-004: Upstream `elanspi.c` HV Calibration Union Aliasing (`gdac_value` Clobbered to `0`)
- **Status:** `CONFIRMED` (Upstream `libfprint` bug documented by `LiorMast/libfprint-elan-3104` commit `60d93caeb7b278ec9bbd65aa13a83457132d8f03`)
- **Details:** In `elanspi.c`, `old_data.line_ptr = 0` inside `elanspi_capture_hv_handler` overwrites the upper byte of `hv_data.gdac_value` in the shared C union (`0x100 -> 0x000`).
- **Impact on `elan7001-rust`:** `GdacSearchState` in `elan7001-protocol` holds calibration state in dedicated Rust struct fields; C union aliasing is impossible.

### KI-005: Upstream `elanspi.c` `WAITUP` / `capture_ssm` Lifecycle Race
- **Status:** `CONFIRMED` (Upstream `libfprint` bug documented by `kavindamihiran/asus-x513-fingerprint-linux` patch `02-elanspi-capture-race-fix.patch`)
- **Details:** Reporting finger-up before SSM completion starts a second capture state machine before the first finishes, causing `EBADF` / stuck claims on deactivation.

---

## 2. Hardware Communication Issues & Blockers

### BLK-001: Root / Device Node Permissions for `/dev/spidev0.0` and `/dev/hidraw5`
- **Status:** `ACTIVE BLOCKER` (For unprivileged execution; bypassed via explicit `sudo` during authorized diagnostics)
- **Details:** Both `/dev/spidev0.0` (`crw------- root:root`) and `/dev/hidraw5` (`crw------- root:root`) are root-only by default.
- **Potential Fixes:** Authorized `sudo`, scoped udev rule on `spidev`, or privileged root daemon for desktop login integration (`docs/DESKTOP_INTEGRATION.md`).

### BLK-002: ACPI `SpiSerialBusV2` / DSDT GPIO Inspection
- **Status:** `[PARTIALLY RESOLVED]` (2026-12-13 — `spidev` parameters and live sensor ID `0x0E` confirmed; DSDT GPIO inspection still pending)
- **Details:** `/sys/firmware/acpi/tables/DSDT` is `0400 root:root`. Live `SPI_IOC_RD_*` confirmed Mode `0`, `8` bits/word, MSB-first, `12 MHz`, and Stage 1B confirmed `0x03=0x41`, `0x08=0x4F`, `0x09=0x4F`, `0x0A=0x21`. Whether DSDT declares `GpioInt`/`GpioIo` under `\_SB_.PC00.SPI0.FPRT` remains unverified.

### BLK-003: Missing System C Linker (`cc` / `gcc`)
- **Status:** `[RESOLVED]` (2026-12-13) — Installed by user; workspace compiles and tests cleanly.

---

## 3. Unverified Assumptions (Pending Live Hardware Verification)

1. **`80 × 80` Raw Frame Layout (`0xFF` Stripping vs Fixed Line Stride):** Source confirms `80 * (80*2 + 48) = 16,640` bytes with `0xFF`-stripping yielding `6,400` `u16` pixels (`eFSA80SC`), backed by `0x08=0x4F`, `0x09=0x4F`, `0x0A=0x21` (`ic_version=2`). Not yet confirmed by a live full-frame capture (`0x10`) because `spidev.bufsiz=4096` and capture commands are not yet authorized.
2. **HID Reset Necessity & Touchpad `04F3:3128` Side Effects:** `HIDIOCSFEATURE(5)` `[0x0E, 0, 0, 0, 0]` on `/dev/hidraw5` is descriptor-verified, but not yet executed live on X415EA.
3. **Physical Sensor Mounting Rotation:** `elanspi.h` maps `04F3:3128` to `ELANSPI_90LEFT_ROTATE`; must be visually verified once real `PGM` captures are inspected.
4. **Live Register Active Page & Undocumented Register Side Effects:** Read-only `dump-regs` hardware-confirmed `0x07=0x00`, `0x17=0x00`, `0x27=0x00`, `0x28=0x00`, `0x3D=0xFD` on the currently active page (`+5` msgs, `+10` xfers, `+10` bytes, `0` errors, `0` timeouts), **but** the active boot register page (`0` vs `1`) is not yet independently established without issuing `0x07`. No public `eFSA80SC` register datasheet exists, so default `dump-regs` continues to exclude the `59` unread addresses.
5. **`0x03` Status Bit 6 (`0x40`) Meaning:** Live `0x03` returned `0x41` (`0x40 | 0x01`); exact meaning of bit `0x40` pre-reset and whether `0x31` clears it to `0x01` remain unverified on X415EA.

---

## 4. Failed Experiments & Results

- *None in `elan7001-rust` (`diagnose`, `0x03`, `0x08`, `0x09`, and `0x0A` all succeeded with `0` errors and `0` timeouts).*
- Historical baseline failure: Stock Ubuntu `fprintd 1.94.5` + `libfprint-2-2 1:1.95.2+tod1-1ubuntu2` with `spidev.bufsiz=4096` failed during enrollment with `timed out waiting for image`.
