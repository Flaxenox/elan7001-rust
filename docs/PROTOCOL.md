# ELAN7001 SPI Protocol Reference

> **Verification Policy:** Every command, register, and behavior in this document is explicitly categorized as either:
> - **Verified on Target Hardware** (directly observed via live sysfs or device interfaces on X415EA — Stage 1A covers zero-traffic sysfs/ioctl verification only; live SPI bus traffic awaits Stage 1B),
> - **Source-Verified in Upstream/Community Drivers** (confirmed in `libfprint` `elanspi.c`/`elanspi.h`, `mincrmatt12/elan-spi-fingerprint`, and downstream patches, **not yet verified live on X415EA**), or
> - **Unverified / Speculative** (requires hardware verification before use in production code).

---

## 1. SPI Bus Parameters

| Parameter | Status | Source / Notes |
|---|---|---|
| Interface node | **Hardware-Confirmed** | `/dev/spidev0.0` → `spi-ELAN7001:00` |
| Max `spidev` message size (`bufsiz`) | **Hardware-Confirmed** | Currently `4096` bytes (`/sys/module/spidev/parameters/bufsiz`). Kernel `spidev_message()` bounds `tx_total` and `rx_total` (aligned to `ARCH_DMA_MINALIGN`) independently to `<= bufsiz`, returning `-EMSGSIZE` otherwise. |
| SPI Clock (`max_speed_hz`) | **Hardware-Confirmed** | `12,000,000 Hz` (`12 MHz`), verified via `SPI_IOC_RD_MAX_SPEED_HZ` (zero traffic) |
| SPI Mode (`CPOL`, `CPHA`, `CS_HIGH`) | **Hardware-Confirmed** | Mode `0` (`0x00000000`: `CPOL=false`, `CPHA=false`, active-low CS), verified via `SPI_IOC_RD_MODE32` |
| Bits per word | **Hardware-Confirmed** | `8` bits/word, verified via `SPI_IOC_RD_BITS_PER_WORD` |
| Bit order | **Hardware-Confirmed** | MSB-first (`lsb_first=false`), verified via `SPI_IOC_RD_LSB_FIRST` |
| Single-CS HV frame buffer requirement | **Source-Code-Derived** | `>= 16,642` bytes (`32768` recommended) per `libfprint` `elanspi.c` / `fpi-spi-transfer.c` for `eFSA80SC` `0x10` frame readout; NOT required for Stage 1B `2-3` byte reads. |

---

## 2. Companion HID Reset (Touchpad `04F3:3128`)

| Operation | Payload | Status | Notes |
|---|---|---|---|
| `HIDIOCSFEATURE(5)` on `/dev/hidraw5` | `[0x0E, 0x00, 0x00, 0x00, 0x00]` | **Descriptor Verified on Target / Execution Unverified** | `elan7001-cli diagnose` parsed the live `384`-byte sysfs `report_descriptor` (`7` collections, `26` fields) and confirmed `Report ID 0x0E` (`UsagePage=0xFF00`, `usages=[0x01, 0xC5]`, `8` bits × `4`, `0..=255`) inside the `Application` collection (`0x0001`). `proto/main.cpp` sleeps 20 ms after reset; `elanspi.c` does not. |

---

## 3. SPI Commands (Source-Verified in `elanspi.c` / `proto/main.cpp` — Unverified Live on X415EA)

### 3.1 Single-Byte Commands (TX only)

| Opcode | Name (Driver) | Length | Notes |
|---|---|---|---|
| `0x01` | Start Capture | 1 byte (`[0x01]`) | Initiates sensor frame/line capture |
| `0x04` | Start Calibration | 1 byte (`[0x04]`) | Used prior to writing calibration register tables |
| `0x07` | Select Register Page | 2 bytes (`[0x07, page]`) | Used on HV/2-page sensors (`page` = `0` or `1`) |
| `0x31` | Software Reset | 1 byte (`[0x31]`) | Followed by `4 ms` delay (`ELANSPI_INIT_SWRESETDELAY*` / `usleep(4000)`) |

### 3.2 Device Info Read Commands (`SPI_IOC_MESSAGE(2)`: TX 2 bytes `[cmd, 0xFF]`, then RX 1 byte)

*(Source-Code-Derived framing: `libfprint`'s `elanspi.c` + `fpi-spi-transfer.c` issue a single `SPI_IOC_MESSAGE(2)` with `cs_change = 0` so CS stays continuously asserted across `xfer[0]` TX `[cmd, 0xFF]` and `xfer[1]` RX 1 byte while clocking `0x00`; `proto/main.cpp` issued a single 3-byte full-duplex transfer `[cmd, 0xFF, 0xFF]` and read byte 2. Historical `spi-ELAN7001:00` stats show `503` transfers in `0-1` and `755` in `2-3`, matching `SPI_IOC_MESSAGE(2)`.)*

| Opcode | Field | Status | Post-Processing / Observations |
|---|---|---|---|
| `0x03` | SPI Status | **Hardware-Confirmed (`0x41`)** | Live X415EA Stage 1B Phase 1 returned **`0x41`** (`0b0100_0001`, `+1` msg, `+2` xfers, `+3` bytes, `0` errors, `0` timeouts). Confirmed meaning (from `elanspi.c`): Bit 2 (`0x04`) = image/line ready (`0` in `0x41`). Unverified hypotheses: Bit 0 (`0x01`) = reset/ready flag (`notes.txt`), Bit 6 (`0x40`) = observed in `0x41` and pre-reset `eFSA80SC` `0x4D` in community logs (undocumented; cleared to `0x01` after `0x31` SW reset in `elan-spi-fingerprint#3`), Bit 7 (`0x80`) = calibrated (`notes.txt`). |
| `0x08` | Raw Sensor Height | **Hardware-Confirmed (`0x4F`) / Interpretation Source-Derived** | Live X415EA Stage 1B Phase 2 returned **`0x4F`** (`79`, `+1` msg, `+2` xfers, `+3` bytes [`+2` TX, `+1` RX], `0` errors, `0` timeouts). Source-code-derived interpretation (`elanspi.c:963`): `raw + 1 = 80` (`0x50`). |
| `0x09` | Raw Sensor Width | **Hardware-Confirmed (`0x4F`) / Interpretation Source-Derived** | Live X415EA Stage 1B Phase 2 returned **`0x4F`** (`79`, `+1` msg, `+2` xfers, `+3` bytes [`+2` TX, `+1` RX], `0` errors, `0` timeouts). Source-code-derived interpretation (`elanspi.c:971`): `raw + 1 = 80` (`0x50`). Combined with `0x08 = 0x4F`, yields source-derived **`80 × 80`** geometry (not independently confirmed until `0x0A` version and actual image readout). |
| `0x0A` | Raw IC Version | **Source-Code-Derived** | `elanspi.c:370` computes `(raw_version & 0x70) >> 4` (for `0x50x0x50` / `0x40x0x58` sensors), distinguishing `eFSA80SA` (`1`) vs `eFSA80SC` (`2`). |

### 3.3 Register Access Commands

| Operation | TX Wire Format | RX Length | Notes |
|---|---|---|---|
| Read Register `reg` | `[reg \| 0x40]` (1 byte in `elanspi.c`, or `[reg \| 0x40, 0x00]` full-duplex in `proto`) | 1 byte | `reg` in `0x00..=0x3F` |
| Write Register `reg` | `[reg \| 0x80, value]` (2 bytes) | 0 | `reg = 0x00, value = 0x5A` unprotects writes; `0x00` re-protects |

### 3.4 Image Readout (`0x10`)

| Sensor Family | TX | RX Length | Decoding |
|---|---|---|---|
| Old sensors (`sensor_id != 0x0E`) | `[0x10, 0x00]` per line | `sensor_width * 2` per line | Big-endian `u16` (`high * 256 + low`) per pixel after polling `status & 0x04` |
| HV sensor (`sensor_id == 0x0E`, `eFSA80SC`) | `[0x10, 0x00]` once | `sensor_height * (sensor_width * 2 + 48)` = `16,640` bytes (`80x80`) | Filter out `0xFF` padding bytes, assemble big-endian `u16` pixel pairs |

---

## 4. Sensor Identification & Calibration Summary (From `elanspi.h`)

- `elanspi_sensor_table` lists IDs `0x00`..`0x0E`.
- `0x0E` (`eFSA80SC`): `width = 0x50 (80)`, `height = 0x50 (80)`, `ic_version = 2`, `is_otp_model = false`.
- `elanspi_id_table` already maps `{ acpi: "ELAN7001", hid: 0x04F3:0x3128, rotation: ELANSPI_90LEFT_ROTATE }`.
- HV calibration (`sensor_id == 0x0E`) writes Page 0 (`0x00..0x3A`, 59 regs) and Page 1 (`0x00..0x3F`, 64 regs), then binary-searches 10-bit `GDAC` (`reg 0x06 = gdac >> 2`, `reg 0x07 = gdac & 3`) toward target image mean `3000`.

---

## 5. Strictly Unverified Details

1. Meaning of all bits in `0x03` SPI Status across cold boot, post-HID-reset, post-SW-reset, and post-calibration on X415EA.
2. Exact reason `elanspi` `0x03` status bit 2 (`0x04`) never sets on Capture #2 on X415EA (`spidev` CS drop vs. `GDAC=0` vs. 50 ms timeout vs. missing reset delay).
3. Whether X415EA's `ELAN7001` reports `ic_version = 2` (`eFSA80SC`) vs `1` (`eFSA80SA`) on `0x0A`, and whether the `0x4F` + `0x4F` → `80 × 80` source-derived geometry holds through actual image readout (`0x08` and `0x09` both returned `0x4F` pre-reset).
4. Which register page (`0` or `1`) is active prior to `0x07` page selection during a strictly read-only Stage 1B `reg | 0x40` dump.
5. Whether X415EA requires `0xFF`-stripping (`16,640` bytes) or fixed 2-byte line stride (`x571` note in `proto/main.cpp`).
6. Whether `12,000,000 Hz` (`12 MHz`) ACPI default speed is stable across large reads or requires adjustment on `pxa2xx-spi.3`.
