# Phase 0 Hardware & Protocol Research Report

**Project:** `elan7001-rust`  
**Target Platform:** ASUS VivoBook X415EA (BIOS `X415EA.316`, Ubuntu Linux `7.3.0-15-generic`)  
**Scope:** Upstream Linux & `libfprint` analysis, reverse-engineering survey, SPI parameter & interface verification, timeout root-cause analysis, and safe diagnostic proposal.

---

## 1. Upstream Linux & `libfprint` Implementations

### 1.1 Linux Kernel (`spidev` & `spi-pxa2xx` & ACPI)
- **ACPI Enumeration (`drivers/spi/spi.c`):** `acpi_spi_add_resource()` parses ACPI `SpiSerialBusV2` (`ACPI_RESOURCE_TYPE_SERIAL_BUS` / `ACPI_RESOURCE_SERIAL_TYPE_SPI`) and populates `max_speed_hz`, `bits_per_word`, `chip_select`, and `mode` (`SPI_CPHA`, `SPI_CPOL`, `SPI_CS_HIGH`).
- **Controller (`drivers/spi/spi-pxa2xx.c`):** On this laptop, PCI device `0000:00:1e.2` (`8086:A0AA`, `intel-lpss`) instantiates `pxa2xx-spi.3` (`spi0`), with child `spi-ELAN7001:00`.
- **Generic Userspace Interface (`drivers/spi/spidev.c`):**
  - Default `bufsiz` module parameter is `4096` bytes (`static unsigned bufsiz = 4096`). Transfers exceeding `bufsiz` fail with `-EMSGSIZE`.
  - Read-only configuration ioctls (`SPI_IOC_RD_MODE`, `SPI_IOC_RD_MODE32`, `SPI_IOC_RD_LSB_FIRST`, `SPI_IOC_RD_BITS_PER_WORD`, `SPI_IOC_RD_MAX_SPEED_HZ`) return kernel-cached `spi_device` parameters without generating SPI bus traffic.
- **Udev Binding (`/lib/udev/rules.d/70-libfprint-2.rules`):** Upstream `libfprint` ships a udev rule matching `SUBSYSTEM=="spi", ENV{MODALIAS}=="acpi:ELAN7001:"` that loads `spidev` and writes `spidev` to `driver_override`, binding `spi-ELAN7001:00` to `/dev/spidev0.0`.

### 1.2 Upstream `libfprint` (`elanspi.c`, `elanspi.h`, `fpi-spi-transfer.c`)
- **PID Table (`libfprint/drivers/elanspi.h:347`):** `04F3:3128` with `ELAN7001` is already listed in `elanspi_id_table`:
  `{.udev_types = ELANSPI_UDEV_TYPES, .spi_acpi_id = "ELAN7001", .hid_id = {.vid = 0x04f3, .pid = 0x3128}, .driver_data = ELANSPI_90LEFT_ROTATE}`
  This explains why stock `fprintd` detects `ElanTech Embedded Fingerprint Sensor`.
- **Driver Architecture (`libfprint/drivers/elanspi.c`):**
  - Opens `FPI_DEVICE_UDEV_SUBTYPE_SPIDEV` (`/dev/spidev0.0`) and `FPI_DEVICE_UDEV_SUBTYPE_HIDRAW` (`/dev/hidraw5`, `04F3:3128`).
  - Runs an async state machine (`elanspi_init_ssm_handler`): read status `0x03`, HID feature reset (`0x0E`), SW reset `0x31`, `4 ms` delay, read height (`0x08`), width (`0x09`), reg `0x17`, version (`0x0A`), SW reset `0x31`, optional OTP setup, calibration (`old` vs `hv`), and background frame capture.
  - Supports two protocols: "old" line-by-line sensors (`sensor_id != 0x0E`) and "HV" full-frame sensors (`sensor_id == 0x0E`, `eFSA80SC`, `80x80`).
  - Forces `FP_SCAN_TYPE_SWIPE` (`elanspi.c:1702`) with `ELANSPI_MAX_FRAME_HEIGHT = 43` and NBIS `bz3_threshold = 24`.

---

## 2. Existing Reverse-Engineering & Community Forks

1. **`mincrmatt12/elan-spi-fingerprint` (2020–2021):**
   - Original reverse-engineering of Windows `WbfSpiDriver.dll` (`proto/main.cpp`, `notes.txt`, `regtable.h`, `sensortable.h`, `elanfp.gar`).
   - Documented the HID reset (`HIDIOCSFEATURE(5)` with Report ID `0x0E`) as a substitute for missing ACPI GPIO reset, the `0x40`/`0x80` register read/write bits, `0x0E` HV `16,640`-byte padded image readout, and the requirement for `options spidev bufsiz=32768`.
2. **Community Press-Mode & SIGFM Forks (`LiorMast/libfprint-elan-3104`, `elanspi-press`, `rizaldiabyannata/elanspi-press-sigfm`, `kavindamihiran/asus-x513-fingerprint-linux`):**
   - Identified that `eFSA80SC` (`80x80`, ~4x4 mm) behaves poorly under swipe stitching + NBIS/bozorth3 and works significantly better with press-mode capture or SIGFM (SIFT + RANSAC) matching.
   - Discovered critical bugs in upstream `elanspi.c`:
     - HV calibration `old_data.line_ptr = 0` union aliasing (`gdac_value` clobbered from `0x100` to `0x000`).
     - `WAITUP` / `capture_ssm` state machine race condition on cancellation/deactivation.

---

## 3. Expected SPI Communication Parameters

- **Observed Host Parameters:**
  - `/dev/spidev0.0` currently bound with `bufsiz = 4096`.
  - Neither `libfprint` (`fpi-spi-transfer.c`) nor `mincrmatt12`'s `proto/main.cpp` explicitly sets `SPI_IOC_WR_MODE`, `SPI_IOC_WR_BITS_PER_WORD`, or `SPI_IOC_WR_MAX_SPEED_HZ`; both rely on the ACPI `SpiSerialBusV2` defaults initialized by `acpi_spi_add_resource()` on `pxa2xx-spi.3`.
- **Required Verification:** Before transmitting SPI commands, Phase 1 must query `SPI_IOC_RD_MODE32`, `SPI_IOC_RD_BITS_PER_WORD`, `SPI_IOC_RD_LSB_FIRST`, and `SPI_IOC_RD_MAX_SPEED_HZ` on `/dev/spidev0.0` (which produces zero bus activity) and verify ACPI `DSDT` `SpiSerialBusV2` parameters.
- **Buffer Requirement:** Reading a full HV frame (`16,640` bytes + `2` cmd bytes = `16,642` bytes) in a single SPI CS assertion requires `spidev.bufsiz >= 16642` (standard community setting: `32768`).

---

## 4. Verification of `/dev/spidev0.0` ↔ `spi-ELAN7001:00`

**Confirmed.** Sysfs links directly verify the chain:
- `/sys/class/spidev/spidev0.0/device` → `../../../spi-ELAN7001:00`
- `/sys/bus/spi/devices/spi-ELAN7001:00/firmware_node` → `.../ELAN7001:00` (`\_SB_.PC00.SPI0.FPRT`)
- `/sys/bus/acpi/devices/ELAN7001:00/physical_node` → `.../0000:00:1e.2/pxa2xx-spi.3/spi_master/spi0/spi-ELAN7001:00`

Additionally, `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/` recorded `775` synchronous SPI messages (`33,771` RX bytes) immediately corresponding to `fprintd`'s two failed enrollment runs.

---

## 5. Root Cause Analysis: Why Image Acquisition Times Out (`timed out waiting for image`)

The exact string `"timed out waiting for image"` is emitted **only** in `elanspi_capture_hv_handler` (`libfprint/drivers/elanspi.c:770`, `ELANSPI_CAPTHV_RECV_IMAGE`) when `!(self->sensor_status & 4)` persists beyond `ELANSPI_HV_CAPTURE_TIMEOUT_USEC` (`50 ms`).

Combined evidence from `journalctl`, sysfs SPI statistics, and upstream source reveals **multiple compounding causes**:

1. **Primary Hardware-Bus Cause — `spidev.bufsiz = 4096` + `fpi-spi-transfer.c` Inverted `cs_change` Bug:**
   - Sysfs `statistics/` shows `transfer_bytes_histo_4096-8191 = 8` and `transfer_bytes_histo_256-511 = 2` (`2 * (4 * 4096 + 256) = 33,280` bytes) across the two `fprintd` failure runs — meaning **each session completed exactly one `16,640`-byte read split into 5 separate `SPI_IOC_MESSAGE` ioctls**, and **timed out on the very next capture**.
   - In `libfprint/fpi-spi-transfer.c:343`, the chunk-splitting guard is written backwards: `if (full_length < *transferred + len)`, which is always false. Consequently, `cs_change` is never set and Chip Select deasserts after the first `4096` bytes of the `0x10` frame transfer, truncating/desynchronizing the sensor's SPI readout state so subsequent capture polls never assert `status & 0x04`.
2. **HV Calibration `GDAC` Union Aliasing Bug (`elanspi.c:747`):**
   - `elanspi_capture_hv_handler` writes `self->old_data.line_ptr = 0`, which aliases the high byte of `self->hv_data.gdac_value`, silently corrupting `0x100` to `0x000` during calibration.
3. **Aggressive `50 ms` HV Status Polling Timeout (`elanspi.h:384`):**
   - `ELANSPI_HV_CAPTURE_TIMEOUT_USEC` is `50 ms` (half the `100 ms` old-sensor timeout) and uses tight synchronous polling without backoff.
4. **Reset Timing Uncertainty:**
   - `elanspi.c` sends `0x31` SW reset immediately after `HIDIOCSFEATURE(5)` with no delay, whereas `proto/main.cpp` waited `20 ms`.
5. **Swipe vs. Press Mismatch (Post-Capture Blocker):**
   - Even after fixing capture timeouts, upstream `elanspi.c` configures `FP_SCAN_TYPE_SWIPE` (`ELANSPI_MAX_FRAME_HEIGHT = 43`) for a sensor (`80x80` HV) that typically operates as a press sensor on VivoBooks.

---

## 6. Relevant Source-Code & System References

- Upstream `libfprint`:
  - `libfprint/drivers/elanspi.c` (lines 94–124 HID reset, 239–330 SPI helpers, 333–411 sensor detection, 692–916 HV capture/calibration, 919–1145 init SSM, 1693–1713 class init)
  - `libfprint/drivers/elanspi.h` (lines 43–60 sensor table, 184–329 HV Page 0/1 tables, 342–355 `elanspi_id_table` incl. `04f3:3128`)
  - `libfprint/fpi-spi-transfer.c` (lines 27–28 `bufsiz`, 293–363 `transfer_chunk` & line 343 bug)
  - `libfprint/70-libfprint-2.rules` (udev `spidev` binding for `ELAN7001`)
- Linux Kernel:
  - `drivers/spi/spi.c` (`acpi_spi_add_resource`, lines 3090–3155)
  - `drivers/spi/spidev.c` (`bufsiz = 4096` line 85, `SPI_IOC_RD_*` lines 378–399)
- Community Reverse Engineering & Fixes:
  - `mincrmatt12/elan-spi-fingerprint` (`README.md`, `notes.txt`, `proto/main.cpp`, `modprobe/increase-spidev.conf`)
  - `LiorMast/libfprint-elan-3104` (commit `60d93caeb` HV calibration fix; press mode + SIGFM)
  - `kavindamihiran/asus-x513-fingerprint-linux` (`patches/01-elanspi-3104-sigfm.patch`, `patches/02-elanspi-capture-race-fix.patch`)
