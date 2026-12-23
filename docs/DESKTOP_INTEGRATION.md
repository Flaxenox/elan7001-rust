# GNOME & Linux Desktop Authentication Integration Plan

> **Safety Warning:** Do **NOT** modify `/etc/pam.d/*`, `/etc/pam.d/common-auth`, or `/etc/pam.d/gdm-password` automatically, and never remove standard UNIX password fallback. Test only in an isolated PAM service file (`/etc/pam.d/elan7001-test` via `pamtester`) or secondary TTY first, after live hardware capture and genuine-vs-impostor matching have been validated with real fingerprints on this laptop.

---

## 1. Integration Architecture Options

Linux desktop login, screen unlock (GNOME Shell), `sudo`, and Polkit prompts support two standard integration paths:

### Option A: Independent PAM Module (`pam_elan7001.so`) — Recommended Standalone Path
Consistent with the project objective ("without depending on `libfprint` or `fprintd`"), `elan7001-rust` can expose a standard Linux PAM shared library (`pam_elan7001.so` built as a Rust `cdylib` against `libpam`) or thin PAM wrapper calling our root helper/daemon over an authenticated local Unix socket.

- **How it works:**
  1. PAM invokes `pam_sm_authenticate(pamh, flags, argc, argv)`.
  2. Module checks `PAM_USER`, checks if enrolled templates exist in `/var/lib/elan7001/<user>/`, and skips immediately with `PAM_IGNORE` (falling straight through to password prompt) if no templates exist or `--enable` fails.
  3. Sends PAM text prompt (`"Place finger on ELAN7001 sensor..."`), captures live frame(s) within timeout (or returns `PAM_AUTHINFO_UNAVAIL` / `PAM_IGNORE` on sensor error/timeout), verifies against the user's enrolled `EnrollmentTemplate`, and returns `PAM_SUCCESS` or increments retry / falls back to password.
- **Privilege model:** `pam_sm_authenticate` runs inside whatever process runs PAM (`sudo`, `login`, `gdm-password`, `gnome-screensaver` helper). `sudo` and `gdm` helpers have root/auth privileges or can talk to a small root `elan7001d` daemon over `/run/elan7001/daemon.sock` (`0660 root:root` or PAM socket) so unprivileged lock-screen helpers do not need raw `/dev/spidev0.0` permissions!
- **Pros:** Zero dependency on `libfprint` or `fprintd`; works cleanly with `sudo`, TTY `login`, `gdm`, `polkit`, and PAM stacks.
- **Cons:** GNOME's built-in "Fingerprint Login" toggle in Settings (`gnome-control-center`) talks specifically to `net.reactivated.Fprint` D-Bus; without Option B, enrollment uses `elan7001-cli` instead of GNOME Settings UI.

### Option B: Optional `net.reactivated.Fprint` D-Bus Compatibility Daemon (`fprintd` Drop-In)
If native GNOME Settings UI enrollment + GDM's dedicated `gdm-fingerprint` prompt are desired later, a small Rust D-Bus daemon (`elan7001-dbus` using `zbus`) can implement the standard `net.reactivated.Fprint.Manager` and `net.reactivated.Fprint.Device` interfaces while calling `elan7001-capture` + `elan7001-matcher` instead of `libfprint`.

- **Pros:** Native GNOME Control Center ("Users -> Fingerprint Login"), simultaneous password + fingerprint prompt in GDM (`pam_fprintd.so` / existing Ubuntu `fprintd` PAM integration).
- **Cons:** Replaces systemd service `fprintd.service` (must `systemctl mask fprintd` or conflict cleanly); larger D-Bus surface to maintain.

---

## 2. Recommended Rollout & Non-Lockout Safety Rules

1. **Prerequisite Gate:**
   - Verified real fingerprint capture (`80×80` ridge clarity on X415EA).
   - Measured FAR/FRR (`0` false accepts across multi-finger impostor matrix, comfortable genuine match rate across rotated/shifted presses).
   - Persistent `spidev.bufsiz >= 32768` configured cleanly (e.g., `/etc/modprobe.d/spidev-elan7001.conf`).
2. **Always Use `sufficient` Before `pam_unix.so`:**
   ```pam
   # /etc/pam.d/elan7001-test  (safe sandbox test config — NEVER edit system-wide first!)
   auth    sufficient    /usr/local/lib/security/pam_elan7001.so timeout=5
   auth    required      pam_unix.so try_first_pass
   account required      pam_unix.so
   ```
   - `sufficient` guarantees: if fingerprint succeeds, authentication passes; if fingerprint fails, times out, hits hardware error, or user has no enrolled templates, PAM **always** continues seamlessly to `pam_unix.so` password prompt.
3. **Never Lock Out `root` or Recovery:**
   - Do not enable fingerprint auth for `root` by default (`user == "root"` returns `PAM_IGNORE` unless explicitly opted in).
   - Keep an active root SSH/TTY shell open while testing `sudo` or GDM PAM rules.
4. **Instant Rollback Procedure:**
   - To disable `pam_elan7001.so` immediately: comment out or delete the `pam_elan7001.so` line from the PAM config file, or simply remove `/var/lib/elan7001/<user>/` templates (or `rm /usr/local/lib/security/pam_elan7001.so` if `sufficient` / `-optional` `[success=done ignore=ignore default=ignore]` control syntax is used):
     ```pam
     auth  [success=1 default=ignore]  /usr/local/lib/security/pam_elan7001.so
     ```
     Using `[success=1 default=ignore]` skips the next line (`pam_unix.so`) on match, and **always ignores any module error/missing `.so`** cleanly!

---

## 3. Standalone PAM Implementation & Ubuntu Integration (`pam_elan7001.so`)

### Host Inspection Findings (Ubuntu / GNOME GDM)
Read-only inspection of this host confirmed:
- `/etc/pam.d/gdm-fingerprint` requires `pam_fprintd.so`, which communicates exclusively over the `net.reactivated.Fprint` D-Bus interface (`fprintd.service` is `static`/`inactive`). It cannot be extended to call a custom local driver without replacing `fprintd`.
- `/etc/pam.d/gdm-password` and `/etc/pam.d/sudo` both `@include common-auth`, where `/etc/pam.d/common-auth` starts with:
  `auth [success=2 default=ignore] pam_unix.so nullok`
- `/lib/x86_64-linux-gnu/security/` holds PAM modules (`root:root`) and `/lib/x86_64-linux-gnu/libpam.so.0` exports `pam_get_item`, `pam_strerror`, and `pam_get_user`.

### Built Module (`crates/elan7001-pam`)
- `cargo build --release -p elan7001-pam` produces `target/release/libpam_elan7001.so` exporting `pam_sm_authenticate` and `pam_sm_setcred`.
- Reads templates exclusively from root-owned `/var/lib/elan7001/templates` (`0700` dirs / `0600` files) by default (`allow_root` is off unless passed explicitly in PAM args).
- Returns `PAM_IGNORE` (never blocks password auth) for `root` (unless `allow_root`), empty user, or unenrolled users without touching SPI; returns `PAM_AUTHINFO_UNAVAIL` if `/dev/spidev0.0` / `spidev.bufsiz >= 16640` / calibration fails; returns `PAM_SUCCESS` on multi-finger `verify_probe` match; returns `PAM_AUTH_ERR` after `tries` mismatches so PAM falls cleanly through to `pam_unix.so`.
- Never performs HID reset (`allow_hid_reset: false`).

### Exact Manual Installation, Persistence & Rollback (Run Only After Matcher Validation + User Approval)
1. Persist `spidev.bufsiz=32768` across reboots:
   `echo 'options spidev bufsiz=32768' | sudo tee /etc/modprobe.d/spidev-elan7001.conf`
2. Install shared library (`root:root`, `0755`):
   `sudo install -m 0755 -o root -g root target/release/libpam_elan7001.so /lib/x86_64-linux-gnu/security/pam_elan7001.so`
3. Backup PAM configs before any edit:
   `sudo mkdir -p /root/pam-backup-elan7001 && sudo cp -a /etc/pam.d/sudo /etc/pam.d/gdm-password /etc/pam.d/common-auth /root/pam-backup-elan7001/`
4. Test on `sudo` first (keep an open root shell!) by placing **before** `@include common-auth` in `/etc/pam.d/sudo`:
   `auth sufficient pam_elan7001.so timeout=15 tries=3`
   (Password prompt still runs whenever fingerprint fails, times out, hits an unavailable device, or user is not enrolled.)
5. After `sudo` works reliably, add the same `auth sufficient pam_elan7001.so timeout=15 tries=3` line before `@include common-auth` in `/etc/pam.d/gdm-password` (for GNOME GDM login & lock screen).
6. **Instant Rollback:**
   `sudo cp -a /root/pam-backup-elan7001/{sudo,gdm-password,common-auth} /etc/pam.d/ && sudo rm -f /lib/x86_64-linux-gnu/security/pam_elan7001.so`
