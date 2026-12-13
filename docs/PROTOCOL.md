# ELAN7001 SPI Protocol Reference

> **Verification Policy:** Every command, register, and behavior in this document is explicitly categorized as:
> - **Hardware-Confirmed:** Directly observed on the target ASUS VivoBook X415EA (`/dev/spidev0.0` / `/dev/hidraw5` / sysfs).
> - **Source-Verified:** Confirmed in upstream `libfprint` (`elanspi.c`/`elanspi.h`), community forks (`LiorMast/libfprint-elan-3104`, `kavindamihiran/asus-x513-fingerprint-linux`), and `mincrmatt12/elan-spi-fingerprint` (`proto/main.cpp`, `regtable.h`), **not yet executed on target X415EA**.
> - **Hypothesis / Unverified:** Inferred or partially documented behavior requiring live hardware verification.

---

## 1. SPI Bus Parameters

| Parameter | Status | Value / Notes |
|---|---|---|
| Interface node | **Hardware-Confirmed** | `/dev/spidev0.0` → `spi-ELAN7001:00` (`pxa2xx-spi.3`, `intel-lpss`) |
| Max `spidev` message size (`bufsiz`) | **Hardware-Confirmed** | Currently `4096` bytes (`/sys/module/spidev/parameters/bufsiz`). Kernel `spidev_message()` bounds `tx_total` and `rx_total` (aligned to `ARCH_DMA_MINALIGN`) independently to `<= bufsiz`, returning `-EMSGSIZE` otherwise. |
| SPI Clock (`max_speed_hz`) | **Hardware-Confirmed** | `12,000,000 Hz` (`12 MHz`), via `SPI_IOC_RD_MAX_SPEED_HZ` |
| SPI Mode (`CPOL`, `CPHA`, `CS_HIGH`) | **Hardware-Confirmed** | Mode `0` (`0x00000000`: `CPOL=false`, `CPHA=false`, active-low CS) |
| Bits per word | **Hardware-Confirmed** | `8` bits/word |
| Bit order | **Hardware-Confirmed** | MSB-first (`lsb_first=false`) |
| Single-CS HV frame buffer requirement | **Source-Verified** | `>= 16,640` RX bytes (`16,642` total; `32768` recommended) for single-CS `0x10` HV frame readout (`80 × (80×2 + 48)`). Host currently has `4096`. |

---

## 2. Companion HID Reset (Touchpad `04F3:3128`)

| Operation | Payload | Status | Notes |
|---|---|---|---|
| `HIDIOCSFEATURE(5)` on `/dev/hidraw5` | `[0x0E, 0x00, 0x00, 0x00, 0x00]` | **Descriptor Hardware-Confirmed / Execution Unverified** | `384`-byte live descriptor confirms `Report ID 0x0E` (`UsagePage=0xFF00`, `usages=[0x01, 0xC5]`, `8` bits × `4`, `0..=255`) inside Mouse `Application` (`0x0001`). `proto/main.cpp` waits `20 ms` after reset; upstream `elanspi.c` does not delay. |

---

## 3. Hardware-Confirmed Device Identity (`0x03`, `0x08`, `0x09`, `0x0A`)

Every info probe uses `SPI_IOC_MESSAGE(2)` (`xfer[0]` TX `[cmd, 0xFF]`, `xfer[1]` RX `1` byte, `cs_change = 0`, `12 MHz` Mode `0`) and produced exact `+1` message, `+2` transfers, `+3` bytes (`+2` TX, `+1` RX), `0` errors, `0` timeouts on ASUS VivoBook X415EA:

| Opcode | Name | Raw Response | Status & Interpretation |
|---|---|---|---|
| `0x03` | SPI Status | **`0x41`** (`0b0100_0001`) | **Hardware-Confirmed (`0x41`).** Source-verified bit: Bit 2 (`0x04`) = image/line data ready (`0` in `0x41`). Unverified hypotheses: Bit 0 (`0x01`) = ready/reset flag; Bit 6 (`0x40`) = pre-reset sensor flag (observed clearing to `0x01` after `0x31` in community `eFSA80SC` logs); Bit 7 (`0x80`) = calibrated. |
| `0x08` | Raw Height | **`0x4F`** (`79`) | **Hardware-Confirmed (`0x4F`).** Source-derived height: `raw + 1 = 80` (`0x50`). |
| `0x09` | Raw Width | **`0x4F`** (`79`) | **Hardware-Confirmed (`0x4F`).** Source-derived width: `raw + 1 = 80` (`0x50`). Combined geometry: **`80 × 80`** (`eFSA80SC`). |
| `0x0A` | Raw IC Version | **`0x21`** (`0b0010_0001`) | **Hardware-Confirmed (`0x21`).** Source-derived IC version (`elanspi.c:370`): `(0x21 & 0x70) >> 4 = 2`, matching `eFSA80SC` (`sensor_id = 0x0E`, `80×80`, `is_otp_model = false`, `HV` 2-page protocol). |

---

## 4. Complete SPI Command Set (`eFSA80SC` / `0x0E`)

*(Status: **Source-Verified** except `0x03`, `0x08`, `0x09`, `0x0A` above which are **Hardware-Confirmed**)*

### 4.1 Control & Command Transfers

| Opcode | Name | SPI Framing | Delay After | Purpose / Notes |
|---|---|---|---|---|
| `0x01` | Start Capture | TX `[0x01]` (`1` byte) | Poll `0x03` every ~`500 µs`–`2 ms` | Starts HV frame acquisition; sensor sets bit `0x04` in `0x03` when ready. |
| `0x03` | Read SPI Status | TX `[0x03, 0xFF]`, RX `1` | — | Returns 1 status byte; bit `0x04` indicates capture ready. |
| `0x04` | Start Calibration | TX `[0x04]` (`1` byte) | `1 ms` (`proto/main.cpp`) | Prepares analog/AFE calibration registers prior to Page 0/1 writes. |
| `0x07` | Select Register Page | TX `[0x07, page]` (`2` bytes) | — | Selects register bank `page` (`0x00` or `0x01`) for HV (`eFSA80SC`) calibration/readout. |
| `0x08` | Read Height | TX `[0x08, 0xFF]`, RX `1` | — | Height = `raw + 1`. |
| `0x09` | Read Width | TX `[0x09, 0xFF]`, RX `1` | — | Width = `raw + 1`. |
| `0x0A` | Read IC Version | TX `[0x0A, 0xFF]`, RX `1` | — | IC version = `(raw & 0x70) >> 4`. |
| `0x10` | Read Image Data | TX `[0x10, 0x00]`, RX `16,640` | — | **Single CS asserted across TX+RX!** Returns `80 * (80 * 2 + 48)` bytes. |
| `0x31` | Software Reset | TX `[0x31]` (`1` byte) | **`>= 4 ms`** (`elanspi.c`, `proto`) | Resets SPI logic & state machine (`ELANSPI_INIT_SWRESETDELAY*`). |
| `reg \| 0x40` | Read Register | TX `[reg \| 0x40]`, RX `1` | — | `reg in 0x00..=0x3F`. (`proto/main.cpp` also works with `[reg \| 0x40, 0x00]` 2-byte FD). |
| `reg \| 0x80` | Write Register | TX `[reg \| 0x80, val]` (`2` bytes) | — | `reg in 0x00..=0x3F`. Register `0x00 = 0x5A` unlocks calibration writes; `0x00 = 0x00` re-locks. |

---

## 5. `eFSA80SC` Initialization, Calibration & Capture Sequence (Source-Verified)

### Step 1: Hardware + Software Reset & Sensor Identification
1. Optional / baseline-equivalent HID reset (`elanspi_do_hwreset`): `HIDIOCSFEATURE(5)` `[0x0E, 0x00, 0x00, 0x00, 0x00]` on touchpad hidraw, then sleep `20 ms`. *(Note: upstream `elanspi.c` skips the 20 ms wait; `mincrmatt12/proto` waits `20 ms`.)*
2. Software Reset: TX `[0x31]`, then sleep **`4 ms`**.
3. Query Info:
   - `0x08` → height (`0x4F` → `80`)
   - `0x09` → width (`0x4F` → `80`)
   - `reg 0x17` read (`0x17 | 0x40` → legacy OTP/feature byte; unused for `0x0E`)
   - `0x0A` → IC version (`0x21` → `(0x21 & 0x70) >> 4 == 2` → `sensor_id = 0x0E`, `is_otp_model = false`, `HV` mode).
4. Second Software Reset: TX `[0x31]`, then sleep **`4 ms`**.
5. OTP Read Skipped: `eFSA80SC` (`0x0E`) has `is_otp_model = false`; OTP phase (`ELANSPI_INIT_READOTP*`) is omitted.

### Step 2: 2-Page HV Calibration (`elanspi_calibrate_hv_handler` / `CalibrateHV`)
1. `SelectPage(0x00)`: TX `[0x07, 0x00]`.
2. `StartCalib`: TX `[0x04]`, sleep `1 ms`.
3. Unlock Register Writes: `WriteReg(0x00, 0x5A)` (TX `[0x80, 0x5A]`).
4. Write `HV_PAGE0_TABLE` (`59` entries, `0x00..=0x3A` — note `0x00` is `0x5A`):
   - `{0x00, 0x5A}, {0x01, 0x00}, {0x02, 0x4F}, {0x03, 0x00}, {0x04, 0x4F}, {0x05, 0xA0}, {0x06, 0x00}, {0x07, 0x00}, {0x08, 0x00}, {0x09, 0x04}, {0x0A, 0x74}, {0x0B, 0x05}, {0x0C, 0x08}, {0x0D, 0x00}, {0x0E, 0x00}, {0x0F, 0x14}, {0x10, 0x3C}, {0x11, 0x41}, {0x12, 0x0C}, {0x13, 0x00}, {0x14, 0x00}, {0x15, 0x04}, {0x16, 0x02}, {0x17, 0x00}, {0x18, 0x01}, {0x19, 0xF4}, {0x1A, 0x00}, {0x1B, 0x00}, {0x1C, 0x00}, {0x1D, 0x00}, {0x1E, 0x00}, {0x1F, 0x00}, {0x20, 0x00}, {0x21, 0x80}, {0x22, 0x06}, {0x23, 0x00}, {0x24, 0x00}, {0x25, 0x00}, {0x26, 0x00}, {0x27, 0x00}, {0x28, 0x00}, {0x29, 0x04}, {0x2A, 0x5F}, {0x2B, 0xE2}, {0x2C, 0xA0}, {0x2D, 0x00}, {0x2E, 0xFF}, {0x2F, 0x40}, {0x30, 0x01}, {0x31, 0x38}, {0x32, 0x00}, {0x33, 0x00}, {0x34, 0x00}, {0x35, 0x1F}, {0x36, 0xFF}, {0x37, 0x00}, {0x38, 0x00}, {0x39, 0x00}, {0x3A, 0x00}`
5. `SelectPage(0x01)`: TX `[0x07, 0x01]`.
6. Write `HV_PAGE1_TABLE` (`64` entries, `0x00..=0x3F`):
   - `{0x00, 0x7B}, {0x01, 0x7F}, {0x02, 0x77}, {0x03, 0xD4}, {0x04, 0x7D}, {0x05, 0x19}, {0x06, 0x80}, {0x07, 0x40}, {0x08, 0x11}, {0x09, 0x00}, {0x0A, 0x00}, {0x0B, 0x14}, {0x0C, 0x00}, {0x0D, 0x00}, {0x0E, 0x32}, {0x0F, 0x02}, {0x10, 0x08}, {0x11, 0x6C}, {0x12, 0x00}, {0x13, 0x00}, {0x14, 0x32}, {0x15, 0x01}, {0x16, 0x16}, {0x17, 0x01}, {0x18, 0x14}, {0x19, 0x01}, {0x1A, 0x16}, {0x1B, 0x01}, {0x1C, 0x17}, {0x1D, 0x01}, {0x1E, 0x0A}, {0x1F, 0x01}, {0x20, 0x0A}, {0x21, 0x02}, {0x22, 0x08}, {0x23, 0x29}, {0x24, 0x00}, {0x25, 0x0C}, {0x26, 0x1A}, {0x27, 0x30}, {0x28, 0x1A}, {0x29, 0x30}, {0x2A, 0x00}, {0x2B, 0x00}, {0x2C, 0x01}, {0x2D, 0x16}, {0x2E, 0x01}, {0x2F, 0x17}, {0x30, 0x03}, {0x31, 0x2D}, {0x32, 0x03}, {0x33, 0x2D}, {0x34, 0x14}, {0x35, 0x00}, {0x36, 0x00}, {0x37, 0x00}, {0x38, 0x00}, {0x39, 0x03}, {0x3A, 0xFE}, {0x3B, 0x00}, {0x3C, 0x00}, {0x3D, 0x02}, {0x3E, 0x00}, {0x3F, 0x00}`
7. `SelectPage(0x00)`: TX `[0x07, 0x00]`.
8. **10-bit GDAC Binary Search** (must run **without** finger on sensor):
   - Initial state: `gdac = 0x100` (`256`), `step = 0x100` (`256`), `target_mean = 3000`, `best_gdac = 0x100`, `best_diff = u64::MAX`.
   - Each iteration:
     1. Write `reg 0x06 = ((gdac >> 2) & 0xFF) as u8` and `reg 0x07 = (gdac & 0x03) as u8`.
     2. Capture one raw HV frame and compute integer pixel mean across all `6,400` pixels.
     3. Track `diff = |mean - 3000|`; update `(best_diff, best_gdac)` if strictly smaller.
     4. If `diff < 100` or `step == 0`, terminate search (writing `best_gdac` to `0x06`/`0x07` if not converged within `< 100`).
     5. Else if `mean > 3000`, `gdac += step`; else `gdac = gdac.saturating_sub(step)` (`gdac -= step`, clamped `0..=0x3FF`), then `step >>= 1`. *(Note: upstream `elanspi.c` had a union-aliasing bug that zeroed `gdac_value` during `capture_hv_handler`; `elan7001-rust` separates state fields cleanly so this cannot happen.)*
9. Re-protect Calibration Registers: `WriteReg(0x00, 0x00)` (TX `[0x80, 0x00]`).
10. Background Capture (`bg_frame`): Capture one empty sensor frame (`6,400` `u16` values) as the background pedestal for fixed-pattern noise subtraction (`elanspi_correct_with_bg`).

### Step 3: HV Frame Acquisition & Reconstruction (`CaptureRawImageHV`)
1. Send `StartCapture`: TX `[0x01]`.
2. Poll `ReadStatus` (`0x03`) until `(status & 0x04) != 0`, up to timeout (`50 ms` upstream; configurable `>= 200 ms`–`500 ms` in `elan7001-rust` with `500 µs`–`1 ms` polling interval to rule out marginal timing).
3. Send `ReadImageData`: `SPI_IOC_MESSAGE(2)` with `cs_change = 0`:
   - `xfer[0]`: TX `[0x10, 0x00]` (`2` bytes)
   - `xfer[1]`: RX `16,640` bytes (`80 * (80 * 2 + 48)`)
   - **Important:** `spidev.bufsiz` must be `>= 16640` (Linux `spidev` checks aligned `tx_total` and `rx_total` independently against `bufsiz`, or total transfer envelope) so CS stays asserted across the entire `16,640`-byte transfer!
4. Decode raw buffer:
   - Strip all `0xFF` alignment/padding bytes (`raw.iter().copied().filter(|&b| b != 0xFF)`).
   - Verify remaining byte count == `12,800` (`80 * 80 * 2`). *(Note: if future X415EA live readout shows real `0xFFFF` clipped pixels stripped to `< 12,800`, fixed line-stride decoding `row_stride = 208`, `48` header/padding + `160` pixel bytes will be evaluated as a fallback.)*
   - Assemble big-endian `u16` pairs: `u16::from_be_bytes([hi, lo])` → `6,400` pixels in `[u16; 6400]`.

---

## 6. Post-Capture Image Processing & Press-Sensor Tuning (Source-Verified)

- **Background Correction (`elanspi_correct_with_bg`):** Subtract baseline empty frame `bg[i]` per pixel (`val = pixel - bg + 3000`, clamped to `>= 0`; invalid/clipped check `pixel == 0 || val == 0 || val > 0xFFFF`).
- **Finger Presence / Quality Detection (`elanspi_guess_image`):**
  - `percent_invalid = invalid_count * 100 / 6400`
  - Variance `stddev^2` across valid pixels
  - Upstream thresholds: `MIN_EMPTY_INVALID_PERCENT = 6`, `MAX_REAL_INVALID_PERCENT = 3`, `MIN_REAL_STDDEV = 592^2 (350,464)`, `MAX_EMPTY_STDDEV = 350^2 (122,500)` (`100^2` in `LiorMast` press-mode fork).
- **Sensor Rotation:** `elanspi_id_table` specifies `ELANSPI_90LEFT_ROTATE` for touchpad `04F3:3128` (`ASUE1301:00` / VivoBook series), mapping pixel `(x, y)` via 90° left rotation.
- **Quantile Piecewise Contrast Normalization (`elanspi_process_frame`):** Compute sorted valid pixel distribution at `0%`, `30%`, `65%`, `100%` quantiles, mapping `[q0..q30] -> [0..64]`, `[q30..q65] -> [64..192]`, `[q65..q100] -> [192..255]` (`LiorMast` press-mode also applies 7-tap Gaussian smoothing `[34, 111, 218, 298, 218, 111, 34] / 1131`).

---

## 7. Register-Read Audit (`0x00..=0x3F`, `reg | 0x40`)

- **Hardware-Confirmed Pre-Reset Baseline (Currently Active Register Page, X415EA):**
  Executed `elan7001-cli dump-regs` strictly read-only (`SPI_IOC_MESSAGE(2)`: TX `[reg | 0x40]` 1B, RX 1B, no page selection `0x07`, no reset, no calibration, no writes, no capture, no HID access):
  - `reg 0x07` (`cmd 0x47`) = **`0x00`** (`0b00000000`, dec `0`)
  - `reg 0x17` (`cmd 0x57`) = **`0x00`** (`0b00000000`, dec `0`)
  - `reg 0x27` (`cmd 0x67`) = **`0x00`** (`0b00000000`, dec `0`)
  - `reg 0x28` (`cmd 0x68`) = **`0x00`** (`0b00000000`, dec `0`)
  - `reg 0x3D` (`cmd 0x7D`) = **`0xFD`** (`0b11111101`, dec `253`)
  - Verified SPI statistics delta: `messages=+5, transfers=+10, bytes=+10 (tx=+5/rx=+5), errors=+0, timedout=+0, exact_match=true`.
  - *(Note: Which register page `0` or `1` is active prior to `0x07` is not independently established; no semantic register meanings are inferred from these raw values.)*
- **Source-Confirmed Registers Read by Upstream `libfprint` (`elanspi.c`):**
  - `0x17` (`elanspi.c:973`, `ELANSPI_INIT_READ_REG17`): Read unconditionally during initialization of all variants, including `eFSA80SC`.
  - `0x07` (`elanspi.c:1081`), `0x27` (`elanspi.c:1050`), `0x28` (`elanspi.c:1036`), `0x3D` (`elanspi.c:1014`): Explicitly read by `elanspi_read_register` in upstream OTP initialization paths (`0x07` is also `GDAC_L` on Page 0).
  - **Framing Verified (`elanspi.c:311-319`):** `SPI_IOC_MESSAGE(2)` with `xfer[0]` TX `[reg | 0x40]` (`1` byte, `cs_change = 0`) and `xfer[1]` RX `1` byte (`cs_change = 0`), matching the `503` `0-1` byte historical transfers in `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/`.
- **Community Observation (`mincrmatt12/proto/main.cpp:698`):**
  - Executed `for (int i = 0; i < 0x40; ++i) ReadRegister(spi_fd, i)` *after* `DoHidReset()` on tested ASUS laptops without reported failure.
- **Unverified / Excluded from Default Dump (`59` addresses):**
  - `0x00..=0x06`, `0x08..=0x16`, `0x18..=0x26`, `0x29..=0x3C`, `0x3E..=0x3F` are **never** read in upstream `libfprint` `elanspi.c`, and no public ELAN silicon datasheet confirms they are free of read-to-clear or stateful side effects (`0x3B..=0x3F` are also absent from `HV_PAGE0_TABLE`). Therefore, default `elan7001-cli dump-regs` restricts reads strictly to `[0x07, 0x17, 0x27, 0x28, 0x3D]` and excludes the remaining `59` addresses.

---

## 8. Strictly Unverified Details on Target Hardware (Pending Live Tests)

1. Live read-only values for upstream-read registers (`[0x07, 0x17, 0x27, 0x28, 0x3D]`) and which register page (`0` or `1`) is active on boot.
2. Live behavior of `0x31` SW reset (whether `0x41` transitions to `0x01`) and whether `HIDIOCSFEATURE(5)` `[0x0E, 0, 0, 0, 0]` is required before `0x31` on X415EA or affects `ASUE1301:00` touchpad responsiveness.
3. Exact live GDAC convergence curve and raw `16,640`-byte frame layout (`0xFF` padding positions vs. fixed `48 + 160` stride) on X415EA after `spidev.bufsiz` is raised to `>= 32768`.
4. Exact physical mounting orientation (`Rotate90Left` vs `NoRotate`/`Rotate180`/`Rotate90Right`) and column-bias noise characteristics of X415EA silicon.
5. Whether X415EA DSDT defines `GpioInt`/`GpioIo` resources under `\_SB_.PC00.SPI0.FPRT`.
