# Hardware Identification & Configuration (ASUS VivoBook X415EA)

All facts in this document were directly observed on the target machine via read-only sysfs, `dpkg`, `journalctl`, and kernel device nodes.

---

## 1. Platform Summary

| Property | Observed Value | Source |
|---|---|---|
| Product Name | `VivoBook_ASUSLaptop X415EA_X415EA` | `/sys/class/dmi/id/product_name` |
| BIOS Version | `X415EA.316` | `/sys/class/dmi/id/bios_version` |
| Linux Kernel | `7.3.0-15-generic` | `uname -r` |
| Installed `libfprint` | `1:1.95.2+tod1-1ubuntu2` | `dpkg -l` |
| Installed `fprintd` | `1.94.5-4maysync1` | `dpkg -l` |

---

## 2. Fingerprint Sensor SPI & ACPI Topology

### 2.1 ACPI Device
- **Sysfs Path:** `/sys/bus/acpi/devices/ELAN7001:00`
- **ACPI Namespace Path:** `\_SB_.PC00.SPI0.FPRT` (`/sys/bus/acpi/devices/ELAN7001:00/path`)
- **ACPI Status:** `15` (`0x0F`: present, enabled, functioning, shown in UI)
- **MODALIAS:** `acpi:ELAN7001:`
- **Physical Node:** `../../../../pci0000:00/0000:00:1e.2/pxa2xx-spi.3/spi_master/spi0/spi-ELAN7001:00`

### 2.2 SPI Host Controller
- **PCI Device:** `0000:00:1e.2` (`PCI_ID=8086:A0AA`, `PCI_SUBSYS_ID=1043:17D2`, `PCI_CLASS=C8000`)
- **PCI Driver:** `intel-lpss`
- **Platform Device:** `pxa2xx-spi.3` (`driver -> pxa2xx-spi`)
- **SPI Master:** `spi0`

### 2.3 SPI Slave Device & `spidev` Binding
- **SPI Device:** `/sys/bus/spi/devices/spi-ELAN7001:00`
- **Bound Driver:** `spidev` (`driver_override` contains `spidev`)
- **Device Node:** `/dev/spidev0.0` (`crw------- root:root`, major `153`, minor `0`)
- **Class Link:** `/sys/class/spidev/spidev0.0/device -> ../../../spi-ELAN7001:00`
- **Udev Binding Rule:** `/lib/udev/rules.d/70-libfprint-2.rules`:
  ```udev
  ACTION=="add|change", SUBSYSTEM=="spi", ENV{MODALIAS}=="acpi:ELAN7001:", RUN{builtin}+="kmod load spi:spidev", RUN+="/bin/sh -c 'echo spidev > %S%p/driver_override && echo %k > %S%p/subsystem/drivers/spidev/bind'"
  ```
- **Current `spidev.bufsiz`:** `4096` (`/sys/module/spidev/parameters/bufsiz`)
- **Power Management State:** `power/control = auto`, `power/runtime_status = unsupported`

### 2.4 Verified `spidev` Kernel Parameters (Privileged Stage 1A `SPI_IOC_RD_*`)
Directly queried from `/dev/spidev0.0` via `elan7001-cli diagnose` with zero SPI bus traffic (`+0` messages, `+0` transfers, `+0` bytes):
- **`SPI_IOC_RD_MODE32`:** `0` (`SPI_MODE_0`: `CPOL=false`, `CPHA=false`, active-low CS `CS_HIGH=false`)
- **`SPI_IOC_RD_BITS_PER_WORD`:** `8`
- **`SPI_IOC_RD_LSB_FIRST`:** `false` (MSB-first)
- **`SPI_IOC_RD_MAX_SPEED_HZ`:** `12,000,000 Hz` (`12 MHz`)

### 2.5 Observed Historical SPI Bus Statistics (`/sys/bus/spi/devices/spi-ELAN7001:00/statistics/`)
Observed after baseline `fprintd` enrollment attempts (which logged `timed out waiting for image` twice):
- `messages`: `775`
- `transfers`: `1268`
- `bytes`: `35293` (`bytes_tx`: `1522`, `bytes_rx`: `33771`)
- `errors`: `0`, `timedout`: `0`, `transfers_split_maxsize`: `0`
- `spi_sync`: `775`, `spi_sync_immediate`: `775`, `spi_async`: `0`
- Transfer size histogram:
  - `0-1` bytes: `503`
  - `2-3` bytes: `755`
  - `256-511` bytes: `2`
  - `4096-8191` bytes: `8`
  - All other buckets: `0`

Note: `2 * (4 * 4096 + 256) = 33,280` bytes, matching two `16,640`-byte reads (`80 * (80 * 2 + 48)`) split across `4096`-byte `spidev` chunks. Additionally, `755` transfers in `2-3` bytes and `503` transfers in `0-1` bytes reflect `libfprint`'s `SPI_IOC_MESSAGE(2)` framing (2-byte TX + 1-byte RX for `0x03`/`0x08`/`0x09`/`0x0A`, and 1-byte TX + 1-byte RX for register reads).

---

## 3. Touchpad & Companion HID Interface

- **Sysfs HID Device:** `/sys/bus/hid/devices/0018:04F3:3128.0006` (`/sys/devices/pci0000:00/0000:00:15.1/i2c_designware.1/i2c-1/i2c-ASUE1301:00/0018:04F3:3128.0006`)
- **HID_ID:** `0018:000004F3:00003128` (Bus `0x18` = I2C, Vendor `0x04F3` = Elan Microelectronics, Product `0x3128`)
- **HID_NAME:** `ASUE1301:00 04F3:3128`
- **Kernel Driver:** `hid-multitouch`
- **Hidraw Node:** `/dev/hidraw5` (`crw------- root:root`)
- **HIDIOCGRAWINFO (Privileged Stage 1A):** `bustype=0x0018`, `vendor=0x04f3`, `product=0x3128`
- **Class Link:** `/sys/class/hidraw/hidraw5/device -> ../../../0018:04F3:3128.0006`
- **Report Descriptor Size:** `384` bytes (verified identically via both `HIDIOCGRDESCSIZE`/`HIDIOCGRDESC` and sysfs `report_descriptor`; parsed into `7` collections and `26` report fields)

### 3.1 Observed Vendor-Defined HID Feature Report (`0x0E`)
From `/sys/bus/hid/devices/0018:04F3:3128.0006/report_descriptor` starting at byte offset `0x42`:
```text
06 00 FF    Usage Page (Vendor Defined 0xFF00)
09 01       Usage (0x01)
85 0E       Report ID (0x0E = 14)
09 C5       Usage (0xC5)
15 00       Logical Minimum (0)
26 FF 00    Logical Maximum (255)
75 08       Report Size (8 bits)
95 04       Report Count (4)
B1 02       Feature (Data, Variable, Absolute)
C0          End Collection
```
This confirms the touchpad controller firmware exposes a 4-byte vendor feature report (`usages=[0x01, 0xC5]`, `report_size=8`, `report_count=4`, `logical_range=0..=255`) at Report ID `0x0E` (5 bytes total on `HIDIOCSFEATURE(5)` including report ID) on `UsagePage=0xFF00` inside the enclosing Mouse `Application` collection (`UsagePage=0x0001`), matching the hardware reset mechanism used in `libfprint`'s `elanspi.c`.
