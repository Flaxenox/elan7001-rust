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

## 3. Current Project Status Toward Integration

- **Current Phase:** Offline capture/matching pipeline ready in `elan7001-capture` and `elan7001-matcher`; PAM/D-Bus crate intentionally deferred until live X415EA capture and matcher validation succeed on real finger images.
