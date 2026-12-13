# ELAN7001 SPI Protocol Reference

> **Verification Policy:** Every command, register, and behavior in this document is explicitly categorized as either:
> - **Verified on Target Hardware** (directly observed via live sysfs or device interfaces on X415EA — Stage 1A covers zero-traffic sysfs/ioctl verification only; live SPI bus traffic awaits Stage 1B),
> - **Source-Verified in Upstream/Community Drivers** (confirmed in `libfprint` `elanspi.c`/`elanspi.h`, `mincrmatt12/elan-spi-fingerprint`, and downstream patches, **not yet verified live on X415EA**), or
> - **Unverified / Speculative** (requires hardware verification before use in production code).

---

## 1. SPI Bus Parameters

| Parameter | Status | Source / Notes |
|---|---|---|
| Interface node | **Verified on Target** | `/dev/spidev0.0` → `spi-ELAN7001:00` |
| Max `spidev` message size (`bufsiz`) | **Verified on Target** | Currently `4096` bytes (`/sys/module/spidev/parameters/bufsiz`); must be `>= 16642` (typically `32768`) for single-CS HV frame readout |
| SPI Clock (`max_speed_hz`) | **Unverified** | Configured by ACPI `SpiSerialBusV2` in DSDT; neither `elanspi.c` nor `proto/main.cpp` overrides it. Must inspect via `SPI_IOC_RD_MAX_SPEED_HZ`. |
| SPI Mode (`CPOL`, `CPHA`, `CS_HIGH`) | **Unverified** | Configured by ACPI `SpiSerialBusV2`. Must inspect via `SPI_IOC_RD_MODE32`. |
| Bits per word | **Unverified** | Expected 8-bit (`SPI_IOC_RD_BITS_PER_WORD` check required). |
| Bit order | **Unverified** | Expected MSB-first (`SPI_IOC_RD_LSB_FIRST` check required). |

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

### 3.2 Device Info Read Commands (TX 2 bytes `[cmd, 0xFF]`, then RX 1 byte)

*(Note: `proto/main.cpp` sent 3-byte full duplex `[cmd, 0xFF, 0xFF]` and read byte index 2; `elanspi.c` writes 2 bytes `[cmd, 0xFF]` then reads 1 byte.)*

| Opcode | Field | Post-Processing in `elanspi.c` |
|---|---|---|
| `0x03` | SPI Status | Bit 2 (`0x04`): image/line ready; (`notes.txt` notes bit 0 / bit 7 meanings, unverified) |
| `0x08` | Raw Sensor Height | `sensor_height = raw + 1` |
| `0x09` | Raw Sensor Width | `sensor_width = raw + 1` |
| `0x0A` | Raw IC Version | `(raw_version & 0x70) >> 4` (for `0x50x0x50` / `0x40x0x58` sensors) |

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
3. Whether X415EA's `ELAN7001` actually reports `0x4F, 0x4F` (+1 = `80x80`) and `ic_version = 2` (`eFSA80SC`), or another variant.
4. Whether X415EA requires `0xFF`-stripping (`16,640` bytes) or fixed 2-byte line stride (`x571` note in `proto/main.cpp`).
5. Optimal SPI clock speed and inter-transfer timing on `pxa2xx-spi.3`.
