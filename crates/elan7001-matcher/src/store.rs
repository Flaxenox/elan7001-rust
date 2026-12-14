//! Pure-Rust local fingerprint template persistence (`ELAN7001-TPL-V1`).
//!
//! Stores enrolled user/finger templates with restrictive POSIX permissions
//! (`0700` directory, `0600` files) and rejects path-traversal identifiers.

use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::features::{FingerprintSample, Keypoint, DESCRIPTOR_LEN};
use crate::matcher::EnrollmentTemplate;

const MAGIC_HEADER: &str = "ELAN7001-TPL-V1";

#[derive(Debug)]
pub enum StoreError {
    InvalidIdentifier(String),
    Io(String),
    CorruptTemplate(String),
    NotFound {
        user: String,
        finger: String,
    },
    AlreadyExists {
        user: String,
        finger: String,
        path: PathBuf,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier(id) => write!(
                f,
                "invalid template identifier '{id}': only [A-Za-z0-9._-] allowed"
            ),
            Self::Io(msg) => write!(f, "template store I/O error: {msg}"),
            Self::CorruptTemplate(msg) => write!(f, "corrupt template file: {msg}"),
            Self::NotFound { user, finger } => {
                write!(
                    f,
                    "no enrolled template for user '{user}' finger '{finger}'"
                )
            }
            Self::AlreadyExists { user, finger, path } => write!(
                f,
                "template for {user}/{finger} already exists at '{}' (use --replace to overwrite)",
                path.display()
            ),
        }
    }
}

impl std::error::Error for StoreError {}

/// Manages local fingerprint template storage on disk.
#[derive(Debug, Clone)]
pub struct TemplateStore {
    root: PathBuf,
}

impl TemplateStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves default XDG data directory (`$XDG_DATA_HOME/elan7001/templates` or
    /// `$HOME/.local/share/elan7001/templates`).
    pub fn default_user_dir() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("elan7001/templates");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".local/share/elan7001/templates");
            }
        }
        PathBuf::from(".elan7001-templates")
    }

    /// Root-owned default system template store used by PAM and privileged `enroll`/`verify`.
    pub fn default_system_dir() -> PathBuf {
        PathBuf::from("/var/lib/elan7001/templates")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn exists(&self, user: &str, finger: &str) -> Result<bool, StoreError> {
        let path = self.template_path(user, finger)?;
        Ok(path.exists())
    }

    fn validate_ident(ident: &str) -> Result<(), StoreError> {
        if ident.is_empty()
            || ident == "."
            || ident == ".."
            || !ident
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        {
            return Err(StoreError::InvalidIdentifier(ident.to_string()));
        }
        Ok(())
    }

    fn template_path(&self, user: &str, finger: &str) -> Result<PathBuf, StoreError> {
        Self::validate_ident(user)?;
        Self::validate_ident(finger)?;
        Ok(self.root.join(user).join(format!("{finger}.tpl")))
    }

    fn ensure_secure_dir(dir: &Path) -> Result<(), StoreError> {
        fs::create_dir_all(dir)
            .map_err(|e| StoreError::Io(format!("create '{}': {e}", dir.display())))?;
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(dir, perms)
            .map_err(|e| StoreError::Io(format!("chmod 0700 '{}': {e}", dir.display())))?;
        Ok(())
    }

    /// Saves a user/finger `EnrollmentTemplate` atomically with `0600` permissions,
    /// refusing to overwrite existing enrollment unless `replace == true`.
    pub fn save_with_policy(
        &self,
        template: &EnrollmentTemplate,
        replace: bool,
    ) -> Result<PathBuf, StoreError> {
        let path = self.template_path(&template.user, &template.finger)?;
        if !replace && path.exists() {
            return Err(StoreError::AlreadyExists {
                user: template.user.clone(),
                finger: template.finger.clone(),
                path,
            });
        }
        Self::ensure_secure_dir(&self.root)?;
        if let Some(parent) = path.parent() {
            Self::ensure_secure_dir(parent)?;
        }

        let serialized = serialize_template(template);
        let tmp_path = path.with_extension("tpl.tmp");
        fs::write(&tmp_path, serialized)
            .map_err(|e| StoreError::Io(format!("write '{}': {e}", tmp_path.display())))?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| StoreError::Io(format!("chmod 0600 '{}': {e}", tmp_path.display())))?;
        fs::rename(&tmp_path, &path)
            .map_err(|e| StoreError::Io(format!("rename '{}': {e}", path.display())))?;
        Ok(path)
    }

    /// Saves or overwrites a user/finger `EnrollmentTemplate` atomically with `0600` permissions.
    pub fn save(&self, template: &EnrollmentTemplate) -> Result<PathBuf, StoreError> {
        self.save_with_policy(template, true)
    }

    /// Loads all valid enrolled finger templates for `user`, skipping corrupt entries cleanly.
    pub fn load_all_for_user(&self, user: &str) -> Result<Vec<EnrollmentTemplate>, StoreError> {
        Self::validate_ident(user)?;
        let user_dir = self.root.join(user);
        if !user_dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let entries = fs::read_dir(&user_dir)
            .map_err(|e| StoreError::Io(format!("read_dir '{}': {e}", user_dir.display())))?;
        for entry in entries {
            let entry = entry.map_err(|e| StoreError::Io(e.to_string()))?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("tpl") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if let Ok(tpl) = self.load(user, stem) {
                        out.push(tpl);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.finger.cmp(&b.finger));
        Ok(out)
    }

    pub fn load(&self, user: &str, finger: &str) -> Result<EnrollmentTemplate, StoreError> {
        let path = self.template_path(user, finger)?;
        let content = fs::read_to_string(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                StoreError::NotFound {
                    user: user.to_string(),
                    finger: finger.to_string(),
                }
            } else {
                StoreError::Io(format!("read '{}': {e}", path.display()))
            }
        })?;
        deserialize_template(&content)
    }

    pub fn delete(&self, user: &str, finger: &str) -> Result<(), StoreError> {
        let path = self.template_path(user, finger)?;
        fs::remove_file(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                StoreError::NotFound {
                    user: user.to_string(),
                    finger: finger.to_string(),
                }
            } else {
                StoreError::Io(format!("remove '{}': {e}", path.display()))
            }
        })
    }

    /// Lists `(user, finger, sample_count)` entries found in the store.
    pub fn list(
        &self,
        filter_user: Option<&str>,
    ) -> Result<Vec<(String, String, usize)>, StoreError> {
        if let Some(u) = filter_user {
            Self::validate_ident(u)?;
        }
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut results = Vec::new();
        let users = fs::read_dir(&self.root)
            .map_err(|e| StoreError::Io(format!("read_dir '{}': {e}", self.root.display())))?;
        for u_entry in users {
            let u_entry = u_entry.map_err(|e| StoreError::Io(e.to_string()))?;
            let u_name = u_entry.file_name().to_string_lossy().to_string();
            if let Some(target) = filter_user {
                if u_name != target {
                    continue;
                }
            }
            if !u_entry.path().is_dir() || Self::validate_ident(&u_name).is_err() {
                continue;
            }
            let files = fs::read_dir(u_entry.path()).map_err(|e| StoreError::Io(e.to_string()))?;
            for f_entry in files {
                let f_entry = f_entry.map_err(|e| StoreError::Io(e.to_string()))?;
                let path = f_entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("tpl") {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        if let Ok(tpl) = self.load(&u_name, stem) {
                            results.push((tpl.user, tpl.finger, tpl.samples.len()));
                        }
                    }
                }
            }
        }
        results.sort();
        Ok(results)
    }
}

pub fn serialize_template(tpl: &EnrollmentTemplate) -> String {
    let mut out = String::new();
    out.push_str(MAGIC_HEADER);
    out.push('\n');
    out.push_str(&format!("user={}\n", tpl.user));
    out.push_str(&format!("finger={}\n", tpl.finger));
    out.push_str(&format!("samples={}\n", tpl.samples.len()));
    for sample in &tpl.samples {
        out.push_str(&format!(
            "S {} {} {}\n",
            sample.width,
            sample.height,
            sample.keypoints.len()
        ));
        for kp in &sample.keypoints {
            out.push_str(&format!(
                "K {:.6} {:.6} {:.6} {:.6}",
                kp.x, kp.y, kp.orientation, kp.strength
            ));
            for &d in &kp.descriptor {
                out.push_str(&format!(" {d:.6}"));
            }
            out.push('\n');
        }
    }
    out
}

pub fn deserialize_template(text: &str) -> Result<EnrollmentTemplate, StoreError> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| StoreError::CorruptTemplate("empty template file".to_string()))?;
    if header != MAGIC_HEADER {
        return Err(StoreError::CorruptTemplate(format!(
            "unexpected header '{header}'"
        )));
    }

    let parse_kv = |line: Option<&str>, key: &str| -> Result<String, StoreError> {
        let l = line.ok_or_else(|| StoreError::CorruptTemplate(format!("missing {key}")))?;
        let prefix = format!("{key}=");
        l.strip_prefix(&prefix)
            .map(ToString::to_string)
            .ok_or_else(|| StoreError::CorruptTemplate(format!("expected '{prefix}', got '{l}'")))
    };

    let user = parse_kv(lines.next(), "user")?;
    let finger = parse_kv(lines.next(), "finger")?;
    let sample_count: usize = parse_kv(lines.next(), "samples")?
        .parse()
        .map_err(|e| StoreError::CorruptTemplate(format!("invalid samples count: {e}")))?;

    let mut samples = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        let s_line = lines
            .next()
            .ok_or_else(|| StoreError::CorruptTemplate("truncated sample header".to_string()))?;
        let mut parts = s_line.split_whitespace();
        if parts.next() != Some("S") {
            return Err(StoreError::CorruptTemplate(format!(
                "expected 'S', got '{s_line}'"
            )));
        }
        let width: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| StoreError::CorruptTemplate("invalid sample width".to_string()))?;
        let height: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| StoreError::CorruptTemplate("invalid sample height".to_string()))?;
        let kp_count: usize = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| StoreError::CorruptTemplate("invalid keypoint count".to_string()))?;

        let mut keypoints = Vec::with_capacity(kp_count);
        for _ in 0..kp_count {
            let k_line = lines
                .next()
                .ok_or_else(|| StoreError::CorruptTemplate("truncated keypoint".to_string()))?;
            let mut k_parts = k_line.split_whitespace();
            if k_parts.next() != Some("K") {
                return Err(StoreError::CorruptTemplate(format!(
                    "expected 'K', got '{k_line}'"
                )));
            }
            let x: f32 = k_parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| StoreError::CorruptTemplate("invalid kp x".to_string()))?;
            let y: f32 = k_parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| StoreError::CorruptTemplate("invalid kp y".to_string()))?;
            let orientation: f32 = k_parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| StoreError::CorruptTemplate("invalid kp ori".to_string()))?;
            let strength: f32 = k_parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| StoreError::CorruptTemplate("invalid kp strength".to_string()))?;
            let mut descriptor = [0.0f32; DESCRIPTOR_LEN];
            for slot in &mut descriptor {
                *slot = k_parts
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| StoreError::CorruptTemplate("invalid descriptor".to_string()))?;
            }
            keypoints.push(Keypoint {
                x,
                y,
                orientation,
                strength,
                descriptor,
            });
        }

        samples.push(FingerprintSample {
            width,
            height,
            keypoints,
        });
    }

    Ok(EnrollmentTemplate {
        user,
        finger,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn template_store_save_load_list_delete_roundtrip_and_guards() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("elan7001-store-{nanos}"));
        let store = TemplateStore::new(&dir);

        let mut tpl = EnrollmentTemplate::new("flaxenox", "right-index");
        tpl.push_sample(FingerprintSample {
            width: 80,
            height: 80,
            keypoints: vec![Keypoint {
                x: 24.5,
                y: 36.25,
                orientation: 0.5,
                strength: 450.0,
                descriptor: [0.176777; DESCRIPTOR_LEN],
            }],
        });

        let saved_path = store.save(&tpl).unwrap();
        let mode = fs::metadata(&saved_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let loaded = store.load("flaxenox", "right-index").unwrap();
        assert_eq!(loaded.user, "flaxenox");
        assert_eq!(loaded.samples.len(), 1);
        assert_eq!(loaded.samples[0].keypoints.len(), 1);
        assert!((loaded.samples[0].keypoints[0].x - 24.5).abs() < 1e-4);

        let list = store.list(None).unwrap();
        assert_eq!(
            list,
            vec![("flaxenox".to_string(), "right-index".to_string(), 1)]
        );

        // Reject path traversal identifiers.
        assert!(matches!(
            store.load("../etc", "passwd"),
            Err(StoreError::InvalidIdentifier(_))
        ));

        store.delete("flaxenox", "right-index").unwrap();
        assert!(matches!(
            store.load("flaxenox", "right-index"),
            Err(StoreError::NotFound { .. })
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
