# Native `libfprint` TOD Architecture Proposal (`elan7001-tod`)

## 1. Objective & System Path

Target stack:

```
ELAN7001 hardware (/dev/spidev0.0, acpi:ELAN7001:)
  -> libfprint-2-tod plugin (/usr/lib/x86_64-linux-gnu/libfprint-2/tod-1/libfprint-2-tod-elan7001.so)
    -> libfprint-2 (host package libfprint-2-2)
      -> fprintd (/var/lib/fprint/ host template storage)
        -> pam_fprintd + GNOME Settings (Users -> Fingerprint Login)
```

## 2. Why `libfprint-2-tod` (`tod-1`) in Rust (`crates/elan7001-tod`)

1. **Zero `libfprint` fork or `dpkg-divert` required:** Ubuntu installs `libfprint-2-2` and `libfprint-2-tod1` (`1:1.95.2+tod1-1ubuntu2`) with built-in TOD loading from `/usr/lib/x86_64-linux-gnu/libfprint-2/tod-1` (overridable via `FP_TOD_DRIVERS_DIR` for staging/testing).
2. **Clean shadowing of built-in `elanspi`:** Verified via `fp_context_enumerate()`: when a TOD `.so` declares `FPI_DEVICE_UDEV_SUBTYPE_SPIDEV` with `spi_acpi_id = "ELAN7001"`, `libfprint` reports **1** device (`driver=elan7001`) instead of 2 (built-in `elanspi` does not attach concurrently).
3. **`FpDevice` + `FPI_PRINT_RAW` instead of `FpImageDevice` + NBIS:** Upstream `elanspi` forces `FpImageDevice` + swipe + NBIS (`bozorth3`), which mismatches the physical `80x80` press sensor. Subclassing `FpDevice` directly with `FP_SCAN_TYPE_PRESS` lets our Rust driver keep **`fprintd`'s native `/var/lib/fprint/` storage** (serialized via `FpPrint` `"fpi-data"` `GVariant` bytes) while running our calibrated `elan7001-capture` acquisition and `elan7001-matcher` verification in-process.
4. **No extra C glue or system `-dev` packages required:** `crates/elan7001-tod` compiles directly to a Rust `cdylib` (`libfprint_2_tod_elan7001.so`) linked against system runtime `libfprint-2.so.2`, `libfprint-2-tod.so.1`, `libgobject-2.0.so.0`, and `libglib-2.0.so.0`.

## 3. Incremental Staging Plan

### Stage 1 — Proof-of-Concept Enumeration (Completed & Verified)

- Crate: `crates/elan7001-tod` (`src/ffi.rs`, `src/lib.rs`, `build.rs`).
- Exports `fpi_tod_shared_driver_get_type()`.
- Registers `FpiDeviceElan7001Tod` subclass of `FpDevice`:
  - `id = "elan7001"`
  - `device_type = FP_DEVICE_TYPE_UDEV`
  - `udev_types = FPI_DEVICE_UDEV_SUBTYPE_SPIDEV`, `spi_acpi_id = "ELAN7001"` (does **not** claim HID `/dev/hidraw5`, preserving touchpad functionality)
  - `scan_type = FP_SCAN_TYPE_PRESS`
  - `nr_enroll_stages = 5`
  - Auto-initialized features include `VERIFY`, `IDENTIFY`, and `ALWAYS_ON` (`0x106`).
- Hardware safety in Stage 1: device operations return `FP_DEVICE_ERROR_NOT_SUPPORTED`; enumeration issues **zero** SPI or HID transfers.

### Stage 2 — Full TOD Driver Operations (Implemented & Offline Validated)

- Exposed `serialize_template` / `deserialize_template` in `elan7001-matcher` (`store.rs`).
- `crates/elan7001-tod` (`src/ffi.rs`, `src/backend.rs`, `src/lib.rs`) implements:
  1. **`open` / `close`:** Resolves `/dev/spidevN.M` via `fpi_device_get_udev_data(device, FPI_DEVICE_UDEV_SUBTYPE_SPIDEV)`, enforces `spidev.bufsiz >= 16640`, `allow_split_cs_fallback: false`, `perform_hid_reset: false`, and calibrates the 3-frame pedestal baseline.
  2. **`enroll` (`5` press stages):** Reports `FP_FINGER_STATUS_NEEDED` / `PRESENT`, captures 120ms-settled frames, emits `FP_DEVICE_RETRY_CENTER_FINGER` on poor ridge scans, enforces finger lift between stages, and stores `ELAN7001-TPL-V1` in `FpPrint` (`FPI_PRINT_RAW` + `"fpi-data"` `"ay"` `GVariant`).
  3. **`verify` / `identify`:** Matches live scans against stored `FpPrint` / `GPtrArray` prints via `verify_probe` and dispatches all completions on the caller `GMainContext` (`g_main_context_ref_thread_default` + `g_main_context_invoke_full`), honoring `GCancellable` / `cancel`.
  4. **CLI independence:** `elan7001-cli` and `elan7001-pam` remain completely intact.

### Stage 3 — TUI Installer & Ubuntu Integration (`crates/elan7001-installer`)

- `elan7001-installer` replaces `.deb` packaging with a `ratatui` + `crossterm` interactive TUI plus CLI subcommands (`tui`, `status`, `doctor`, `install`, `repair`, `uninstall`, `rollback`).
- Runs compatibility checks (Ubuntu, `x86_64`, `libfprint-2-2`, `libfprint-2-tod1`, `fprintd`, `spidev.bufsiz >= 16640`, symbol export, conflicting `*elan*.so` detection).
- Shows an explicit plan before requesting root (`sudo`) confirmation, saves root-owned backups in `/var/lib/elan7001-installer/backups/<timestamp>/`, persists `options spidev bufsiz=32768` in `/etc/modprobe.d/elan7001.conf` (+ `update-initramfs -u`), safely reloads `spidev` when `refcnt == 0`, installs `/usr/lib/x86_64-linux-gnu/libfprint-2/tod-1/libfprint-2-tod-elan7001.so` (`root:root`, `0644`), restarts `fprintd`, verifies discovery, and offers `fprintd-enroll` / GNOME Settings guidance without modifying `/etc/pam.d/*`.
- Removal/rollback: run `elan7001-installer uninstall` or `elan7001-installer rollback` to restore built-in `elanspi`, `/etc/modprobe.d/elan7001.conf` state, and any displaced plugins cleanly.
