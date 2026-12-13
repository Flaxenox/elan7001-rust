# First-Image Capture Pipeline Safety & Correctness Audit

**Scope:** Execution-order audit of the `elan7001-rust` initialization, calibration, single-frame acquisition, image processing, and PGM export pipeline against upstream `libfprint` (`elanspi.c`, `elanspi.h`, `fpi-spi-transfer.c`), `LiorMast` press-mode patches, `mincrmatt12/elan-spi-fingerprint` (`proto/main.cpp`, `regtable.h`), and Linux kernel `spidev`.

**Classification Legend:**
- **[HW-CONFIRMED-RO]:** Observed live on ASUS VivoBook X415EA (`ELAN7001`) as safe and read-only.
- **[SRC-SUPPORTED]:** Present verbatim in upstream `libfprint` / `mincrmatt12`, **not yet hardware-validated on X415EA**.
- **[UNKNOWN / HYPOTHESIS]:** Undocumented silicon behavior, timing, physical orientation, or OS controller assumption lacking proof.

---

## 1. Execution-Order Operation Trace

| Step | Rust Call Site | Exact Wire Bytes / Ioctl | Transaction Boundary & CS Behavior | Delay / Polling & Bounds | Error Handling & State Recovery | Classification |
|---|---|---|---|---|---|---|
| **0. Gate & Preflight** | `require_hardware_write_confirmation`, `open_calibrated_session`, `LinuxSpiTransport::open` | `O_RDONLY` sysfs + `SPI_IOC_RD_*` (`0` SPI TX bytes) | Zero SPI bus traffic | Fails if `!confirm_write`, `driver != "spidev"`, `bufsiz` missing, `bufsiz < 16640` (unless `--allow-split-cs`), `mode != 0`, `bpw != 8`, `lsb_first != false`, `max_speed_hz == 0` | Aborts before opening `/dev/spidev0.0` `O_RDWR` or sending any bus command; zero sensor mutation | **[HW-CONFIRMED-RO]** |
| **1. Initial Status Read** | `CaptureSession::read_info(0x03)` | `SPI_IOC_MESSAGE(2)`: `TX [0x03, 0xFF]`, `RX 1B` | Single ioctl, `cs_change = 0` continuously across TX+RX | Synchronous ioctl (`speed=12 MHz`), checks `bytes == 3` | Propagates error; no hardware state modified | **[HW-CONFIRMED-RO]** (observed `0x41`) |
| **2. Companion HID Reset (Opt-In Only)** | `LinuxHidResetClient::send_feature_reset` (ONLY if `cfg.perform_hid_reset && --allow-hid-reset`) | `HIDIOCGRAWINFO` check (`04F3:3128`), then `HIDIOCSFEATURE(5)` (`0xC005_4806`) `[0x0E, 0x00, 0x00, 0x00, 0x00]` on `/dev/hidraw5` | I2C HID control transfer (`hid-multitouch`) | Sleeps `20 ms` (`proto/main.cpp`; upstream `elanspi.c` sleeps `0 ms`) | Refuses mismatched VID:PID or `report[0] != 0x0E`; **touchpad hiccup risk unverified live on `ASUE1301:00`** | **Descriptor [HW-CONFIRMED-RO]; Execution [SRC-SUPPORTED] / [UNKNOWN side effects on X415EA]** |
| **3. Software Reset #1** | `Efsa80scCommand::SoftwareReset` (`session.rs`) | `SPI_IOC_MESSAGE(1)`: `TX [0x31]` | Single ioctl (`cs_change = 0`) | Sleeps `4 ms` (`SW_RESET_DELAY_MS`) | Mutates volatile chip logic; aborts cleanly on ioctl error | **[SRC-SUPPORTED]** (`0x31` effect pre/post-reset unverified on X415EA) |
| **4. Sensor Identity & `0x17` Check** | `read_info(0x08)`, `0x09`, `read_register_byte(0x17)`, `0x0A` | `0x08/0x09/0x0A`: `TX [cmd, 0xFF]`, `RX 1B`; `0x17`: `TX [0x57]`, `RX 1B` | Each via single `SPI_IOC_MESSAGE(2)` (`cs_change = 0`) | Fails with `UnsupportedSensorIdentity` unless `width==80, height==80, ic_version==2` | Halts before calibration writes if silicon identity mismatches `eFSA80SC` | **[HW-CONFIRMED-RO]** (`0x4F, 0x4F, 0x00, 0x21`) |
| **5. Software Reset #2 & Post-Reset Status** | `Efsa80scCommand::SoftwareReset` + `read_info(0x03)` | `TX [0x31]`, sleep `4 ms`, then `TX [0x03, 0xFF]` → `RX 1B` | Independent ioctls (`cs_change = 0`) | `4 ms` delay | Halts before page select/writes on failure | **[SRC-SUPPORTED]** (`post_reset_status` transition unverified on X415EA) |
| **6. Select Page 0 + `StartCalib` + Unlock** | `SelectPage(0)`, `StartCalibration`, `WriteRegister(0x00, 0x5A)` | `TX [0x07, 0x00]`, `TX [0x04]`, sleep `1 ms`, `TX [0x80, 0x5A]` | Separate `SPI_IOC_MESSAGE(1)` writes (`cs_change = 0`) | `1 ms` delay after `0x04` (`proto/main.cpp:394`; `0 ms` in `elanspi.c`) | Enters write-unlocked state; subsequent calibration wrapped in cleanup lock (`0x00=0x00`) | **[SRC-SUPPORTED]** (exact `0x04` internal effects & `1 ms` need unverified) |
| **7. Load HV Page 0 & Page 1 Tables** | `HV_PAGE0_TABLE` (`59` regs), `SelectPage(1)`, `HV_PAGE1_TABLE` (`64` regs), `SelectPage(0)` | `TX [reg \| 0x80, val]` (`59`× Page 0 + `64`× Page 1) + `TX [0x07, 0x01]` + `TX [0x07, 0x00]` | One `SPI_IOC_MESSAGE(1)` per write | Verified byte-for-byte identical between `elanspi.h` and `mincrmatt12/regtable.h` | On error, best-effort cleanup runs `SelectPage(0)` + `WriteRegister(0x00, 0x00)` | **[SRC-SUPPORTED]** (silicon register meanings mostly opaque; `[UNKNOWN]` internals) |
| **8. 10-Bit GDAC Binary Search** | `GdacSearchState` + `WriteRegister(0x06/0x07)` + `capture_raw_frame` | Writes `0x86, hi` and `0x87, lo`, captures `16,640`-B empty frame; up to `9` steps (`0x100`, step `0x100 -> 0x80 -> ... -> 1`) | Register writes + Step 10 acquisition per iteration | Converges if `\|mean - 3000\| < 100`, else writes `best_gdac`; `step >>= 1` occurs **before** `gdac` update (matches `elanspi.c:891` and `proto/main.cpp:441`) | **Cleanup:** always attempts `SelectPage(0)` + `WriteRegister(0x00, 0x00)` even if capture fails mid-search (`ELANSPI_CALIBHV_PROTECT`) | **[SRC-SUPPORTED]** (X415EA ADC mean response & convergence unverified live) |
| **9. Re-Lock Writes & Background Capture** | `WriteRegister(0x00, 0x00)` + `capture_raw_frame` | `TX [0x80, 0x00]`, then Step 10 capture | Independent ioctls | Saves `80×80` `u16` empty pedestal frame | Leaves sensor calibrated on Page 0 with `0x00=0x00` write-protected | **[SRC-SUPPORTED]** |
| **10. HV Acquisition & Readout** | `CaptureSession::capture_raw_frame` | `TX [0x01]`; poll `TX [0x03, 0xFF]` → `RX 1B` until `status & 0x04 != 0`; then `TX [0x10, 0x00]` → `RX 16,640B` | **`0x10` requires ONE `SPI_IOC_MESSAGE(2)` (`cs_change = 0`) holding CS asserted across `TX 2B` + `RX 16,640B`!** | `poll_timeout = 500 ms` (`poll_interval = 1 ms`) vs upstream `50 ms`; checks `bufsiz >= 16640` | Fails cleanly with `BufferTooSmall` (if `bufsiz < 16640`) or `DataReadyTimeout { last_status, waited, polls }` | **Cmds [SRC-SUPPORTED]; `16,640B` single-CS & timing [UNKNOWN] on X415EA** |
| **11. Frame Decode, Processing & PGM** | `decode_hv_frame`, `process_raw_frame`, `write_pgm_p5` | Offline CPU/disk only (strips `0xFF` padding from `16,640B` -> `12,800B` BE `u16`; `correct_with_bg`; `classify_finger_presence`; `rotate_pixels(Rotate90Left)`; `quantile_normalize_u8`; optional `gaussian_smooth_7tap`; `P5` PGM) | No hardware I/O | `decode_hv_frame_fixed_stride` available for cross-checking `48 + 160` layout | Rejects length mismatches before pixel reconstruction; `--single-frame` vs finger wait timeout (`ExitCode(1)`) | **[SRC-SUPPORTED] (`0xFF` strip, rotation) / [UNKNOWN] (`0xFFFF` clipping, physical orientation)** |

---

## 2. Specific Audit Conclusions

### 2.1 The 4096-Byte `spidev.bufsiz` & Chip-Select Finding
- On the target ASUS VivoBook X415EA, `/sys/module/spidev/parameters/bufsiz` is currently **`4096` bytes** (`[HW-CONFIRMED-RO]`).
- Linux kernel `drivers/spi/spidev.c` (`spidev_message()`) independently bounds `tx_total` and `rx_total` (aligned per transfer to `ARCH_DMA_MINALIGN` = 64 bytes on x86_64) against `bufsiz`, returning `-EMSGSIZE` otherwise.
- `eFSA80SC` HV frame readout (`0x10 0x00`) reads **`16,640` RX bytes** (`260 × 64` bytes, fitting `bufsiz >= 16640`; `32768` recommended) while keeping Chip Select continuously asserted across `TX [0x10, 0x00]` and all `16,640` RX bytes.
- **Split-CS (`--allow-split-cs` / `write_then_read_split`) Is Invalid as a Default:** Even with `cs_change = 1` on `SPI_IOC_MESSAGE(1)`, separate `ioctl()` syscalls on Intel LPSS `pxa2xx-spi.3` do **not** guarantee uninterrupted CS retention between kernel worker runs. Upstream `libfprint` (`fpi-spi-transfer.c`) failed on this laptop with `8` `4096`-byte chunks + `2` `256`-byte chunks observed in sysfs stats before timing out. **Conclusion:** Raising `spidev.bufsiz >= 16640` (e.g., `sudo modprobe -r spidev && sudo modprobe spidev bufsiz=32768`) is a hard prerequisite for live first capture; `--allow-split-cs` must **not** be used.

### 2.2 Frame Layout, Orientation & Background Correction
- **`16,640` length & `0xFF` stripping:** Supported by both `elanspi.c:706-722, 783` and the target laptop's own historical `fprintd` SPI statistics (`33,280` bytes across two captures = `2 × 16,640`), **but** unverified on live X415EA frames: if any valid pixel has MSB or LSB `0xFF`, `0xFF`-stripping will drop bytes and fail `UnexpectedUnpackedLength` (hence retaining `decode_hv_frame_fixed_stride` for post-capture comparison).
- **Orientation (`Rotate90Left`):** Assigned from `04F3:3128` in `elanspi.h`, but physical orientation on VivoBook X415EA's touchpad/palmrest can only be confirmed visually from real PGM output.
- **Audit Fixes Applied During Review:**
  1. `GdacSearchState::step_with_mean` fixed to halve `step` **before** updating `gdac`, matching `elanspi.c:891-903` and `proto/main.cpp:441-444`.
  2. `initialize_and_calibrate` wrapped with best-effort `SelectPage(0)` + `WriteRegister(0x00, 0x00)` cleanup on mid-calibration error (`ELANSPI_CALIBHV_PROTECT`).
  3. `correct_with_bg` fixed to compute `raw.saturating_sub(bg)` counting `raw < bg` as invalid (`elanspi_correct_with_bg`), and `rotate_pixels` fixed to match `elanspi_lookup_pixel_with_rotation` (`src_x = y, src_y = w - 1 - x` for `Rotate90Left`).
  4. `run_capture_raw` fixed to exit non-zero (`1`) on finger-wait timeout unless `--single-frame` was explicitly requested.

### 2.3 Companion HID Reset (`0x0E`) Boundary
- Exact report payload `[0x0E, 0x00, 0x00, 0x00, 0x00]` matches both the live `384`-byte HID descriptor (`Report ID 0x0E`, `UsagePage 0xFF00`, `8 bits × 4`) and `elanspi.c` / `proto/main.cpp`.
- `LinuxHidResetClient` enforces `HIDIOCGRAWINFO` VID/PID `04F3:3128` and `report[0] == 0x0E` prior to `HIDIOCSFEATURE(5)`.
- Because SPI commands `0x03`, `0x08`, `0x09`, `0x0A`, and `dump-regs` all answered cleanly **without** HID reset (and `0x03=0x41` already has bit `0` set!), live testing must try **without `--allow-hid-reset` first** to avoid touching the active `ASUE1301:00` touchpad unless `0x31` / capture proves HID reset necessary.

### 2.4 Final First-Capture Safety Review Hardening (`capture-raw`)
1. **No-Clobber Output Policy (`--overwrite` required):** `validate_output_target` checks parent directory and refuses existing `--out` / `--raw-out` / `--bg-out` targets **before** opening `/dev/spidev0.0` or mutating sensor state, and `write_pgm_p5_with_policy` / `write_bytes_with_policy` enforce `OpenOptions::create_new(true)` unless `--overwrite` is explicitly passed.
2. **Split-CS Rejected:** `--allow-split-cs` is explicitly rejected in `parse_capture_raw`, `parse_enroll_hw`, and `parse_verify_hw`; `open_calibrated_session` enforces `driver == "spidev"`, `bufsiz >= 16640`, and `allow_split_cs_fallback: false` before any SPI write.
3. **Full Statistics Visibility:** `run_capture_raw` snapshots `/sys/bus/spi/devices/spi-ELAN7001:00/statistics/` before calibration and prints the exact SPI delta on success, finger-wait timeout, and error exit paths.

---

## 3. First Live Empty-Sensor Capture Investigation (`/tmp/elan7001-empty.pgm`)

**Observed Hardware Run:** `capture-raw --out /tmp/elan7001-empty.pgm --single-frame --confirm-hardware-write` (no finger on sensor, `hid_reset=false`, `spidev.bufsiz=32768`).
- **SPI Protocol & GDAC:**
  - `init_status = 0x41` → `0x31` SW reset cleared bit 6 (`post_reset_status = 0x01`) **without HID reset (`0x0E`)**.
  - Binary GDAC search converged in `7` iterations (`0x100 → 0x080 → 0x0C0 → 0x0A0 → 0x0B0 → 0x0A8 → 0x0A4`, mean `3004`).
  - Wire totals (`+188` messages, `+221` transfers, `+150,147` bytes, `0` errors, `0` timeouts) match `152` setup/calib/GDAC messages (`306`B) + `9` captures (`7` calib + `1` bg + `1` fg) × `16,643`B + `18` `0x03` polls (`54`B, `2` polls/frame) **to the exact byte**.
- **Decoder & Why Image Appeared Noisy (`Empty`, `valid=3244`, `invalid=49%`, `stddev_sq=108`, `mean=7.0` vs PGM `mean=71.62`):**
  1. The frame had **no finger** (`--single-frame` on empty sensor). Spatial autocorrelation in `/tmp/elan7001-empty.pgm` (`horiz lag-1 = 0.872`, `vert lag-1 = 0.936`, `col_means std = 9.9` vs `row_means std = 5.7`) confirms coherent 2D readout and real hardware row-band structure (rotated to columns via `Rotate90Left`), proving `decode_hv_frame` `0xFF` stripping did not shear rows.
  2. For two independent empty captures at `mean ≈ 3004`, `P(fg[i] < bg[i]) ≈ 50%`, so `elanspi_correct_with_bg` clamped `3156 / 6400 = 49%` of pixels to `0` (`valid = 3244`), leaving small positive half-normal noise (`mean = 7.0`, `stddev_sq = 108`).
  3. Quantile stretching (`0%, 30%, 65%, 100%`) hit `q0 = q30 = 0` and stretched `1..8` noise counts into `[64..192]` (`[99..155]` in upstream `elanspi.c`), after which `gaussian_smooth_7tap` blurred `0` and `~143` into `min=8, max=142, mean=71.62`.
- **Fix Applied (`quantile_normalize_u8` + `--bg-out`):** Updated `quantile_normalize_u8` in [image.rs](file:///home/flaxenox/Projects/elan7001-rust/crates/elan7001-capture/src/image.rs) to match `elanspi_process_frame` (`[0, 99, 155, 255]` with strictly increasing bounds `lvl1 = max(lvl1, lvl0 + 1)`, `lvl2 >= lvl1 + 1`, `lvl3 >= lvl2 + 1`) and added `--bg-out <bg.bin>` to `capture-raw` so the next **real finger** capture saves unprocessed foreground + background pedestals alongside the PGM.
