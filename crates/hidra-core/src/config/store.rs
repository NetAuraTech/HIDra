//! The [`ConfigStore`] — load/save the Config store on disk.
//!
//! Layout under a root directory (default `~/.config/hidra`, see
//! [`super::default_root`]):
//!
//! ```text
//! <root>/config.json           # GlobalConfig (schema_version, default_profile,
//!                              #   bindings, extension, udev_rule)
//! <root>/profiles/<id>.json    # one file per Profile
//! ```
//!
//! Every file write is **atomic**: serialize to a temp file in the same
//! directory, `fsync`, then `rename` over the target — a crash mid-write can
//! never leave a truncated JSON file (spec §5). Reads validate the
//! `schema_version` and return [`StoreError::SchemaVersion`] (never a
//! misparse) when it does not match.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::{GlobalConfig, Profile, SCHEMA_VERSION};

/// Errors the Config store can surface.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON in {0}: {1}")]
    Json(String, #[source] serde_json::Error),
    #[error("unsupported schema_version {0} in {1} (this build speaks {SCHEMA_VERSION})")]
    SchemaVersion(u32, String),
    #[error("Profile {0} not found")]
    NotFound(String),
    #[error("the Default Profile ({0}) always exists and cannot be deleted")]
    DefaultProtected(String),
    #[error("invalid Profile name {0:?}")]
    InvalidName(String),
}

/// The on-disk Config store.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    root: PathBuf,
}

impl ConfigStore {
    /// Open the store rooted at `root`.
    #[must_use]
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Open the store at the default location (`~/.config/hidra`).
    #[must_use]
    pub fn at_default_root() -> Self {
        Self::open(super::default_root())
    }

    /// The root directory this store reads/writes.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn profiles_dir(&self) -> PathBuf {
        self.root.join("profiles")
    }

    fn global_path(&self) -> PathBuf {
        self.root.join("config.json")
    }

    fn profile_path(&self, id: &str) -> PathBuf {
        self.profiles_dir().join(format!("{id}.json"))
    }

    /// Create the directory layout. Idempotent.
    pub fn ensure_layout(&self) -> Result<(), StoreError> {
        fs::create_dir_all(self.profiles_dir())?;
        Ok(())
    }

    /// Load the global config, or a fresh default (and persist it) when the
    /// file does not exist yet — i.e. first launch.
    pub fn load_global(&self) -> Result<GlobalConfig, StoreError> {
        let path = self.global_path();
        let body = match fs::read_to_string(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let fresh = GlobalConfig::default();
                self.save_global(&fresh)?;
                return Ok(fresh);
            }
            Err(e) => return Err(e.into()),
        };
        let global: GlobalConfig =
            serde_json::from_str(&body).map_err(|e| StoreError::Json("config.json".into(), e))?;
        if global.schema_version != SCHEMA_VERSION {
            return Err(StoreError::SchemaVersion(
                global.schema_version,
                "config.json".into(),
            ));
        }
        Ok(global)
    }

    /// Atomically persist the global config.
    pub fn save_global(&self, global: &GlobalConfig) -> Result<(), StoreError> {
        self.ensure_layout()?;
        write_atomic(
            &self.global_path(),
            &serde_json::to_string_pretty(global)
                .map_err(|e| StoreError::Json("config.json".into(), e))?,
        )
    }

    /// List every Profile id in the store (sorted, so the order is stable).
    pub fn profile_ids(&self) -> Result<Vec<String>, StoreError> {
        let dir = self.profiles_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids: Vec<String> = fs::read_dir(&dir)?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .trim_end_matches(".json")
                    .to_string()
            })
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Load one Profile by id.
    pub fn load_profile(&self, id: &str) -> Result<Profile, StoreError> {
        let path = self.profile_path(id);
        let body = fs::read_to_string(&path).map_err(|_| StoreError::NotFound(id.to_string()))?;
        let profile: Profile = serde_json::from_str(&body)
            .map_err(|e| StoreError::Json(path.display().to_string(), e))?;
        Ok(profile)
    }

    /// Atomically persist a Profile (creates the file if new).
    pub fn save_profile(&self, profile: &Profile) -> Result<(), StoreError> {
        self.ensure_layout()?;
        write_atomic(
            &self.profile_path(&profile.id),
            &serde_json::to_string_pretty(profile)
                .map_err(|e| StoreError::Json(format!("profiles/{}.json", profile.id), e))?,
        )
    }

    /// Load every Profile (id → Profile).
    pub fn load_profiles(&self) -> Result<HashMap<String, Profile>, StoreError> {
        let mut map = HashMap::new();
        for id in self.profile_ids()? {
            map.insert(id.clone(), self.load_profile(&id)?);
        }
        Ok(map)
    }

    /// Delete one Profile from the store (its `profiles/<id>.json` file).
    ///
    /// The Default Profile **cannot be deleted** (spec: it always exists);
    /// attempting it is refused with [`StoreError::DefaultProtected`]. A
    /// missing id yields [`StoreError::NotFound`].
    pub fn delete_profile(&self, id: &str) -> Result<(), StoreError> {
        if id == super::DEFAULT_PROFILE_ID {
            return Err(StoreError::DefaultProtected(id.to_string()));
        }
        let path = self.profile_path(id);
        fs::remove_file(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => StoreError::NotFound(id.to_string()),
            _ => StoreError::Io(e),
        })
    }
}

/// Atomically write `data` to `path`: temp file in the same directory →
/// `fsync` → `rename`. The rename is atomic on the same filesystem, so the
/// target is never observed in a half-written state.
fn write_atomic(path: &Path, data: &str) -> Result<(), StoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        Binding, G502XConfig, GlobalConfig, Macro, MacroAction, MacroActionKind, Mapping,
        MappingAction, MappingInput, ProXConfig, SCHEMA_VERSION,
    };

    fn tmp_root(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("hidra-core-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn empty_store_seeds_default_global_and_no_profiles() {
        let root = tmp_root("seed");
        let store = ConfigStore::open(&root);
        let global = store.load_global().unwrap();
        assert_eq!(global.schema_version, SCHEMA_VERSION);
        assert_eq!(global.default_profile, "default");
        assert!(store.profile_ids().unwrap().is_empty());
        // The global file now exists on disk.
        assert!(root.join("config.json").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn save_load_profile_round_trips() {
        let root = tmp_root("profile");
        let store = ConfigStore::open(&root);

        let mut profile = crate::config::default_profile();
        profile.g502_x = G502XConfig {
            dpi: 2400,
            report_rate: 1,
            hires_wheel: true,
            mappings: vec![Mapping {
                input: MappingInput::Button(275), // mouse button 3
                action: MappingAction::Key { code: 30 },
            }],
            firmware_map: vec![Mapping {
                input: MappingInput::Button(272),
                action: MappingAction::Macro { id: "spam".into() },
            }],
            spy_host_mode: true,
            ..Default::default()
        };
        profile.prox = ProXConfig {
            eq: vec![1, -2, 0, 0, 0, 0, 0, 0, 0, 3],
            sidetone: 40,
        };
        profile.macros.insert(
            "spam".into(),
            Macro {
                actions: vec![
                    MacroAction {
                        kind: MacroActionKind::Press,
                        code: 1,
                        delay_ms: 0,
                    },
                    MacroAction {
                        kind: MacroActionKind::Release,
                        code: 1,
                        delay_ms: 80,
                    },
                ],
            },
        );

        store.save_profile(&profile).unwrap();
        let loaded = store.load_profile("default").unwrap();
        assert_eq!(loaded, profile);

        // One file per Profile, named <id>.json.
        assert!(root.join("profiles").join("default.json").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mapping_action_variants_round_trip() {
        // Every MappingAction arm, including the unit `None`, must survive a
        // JSON round trip — an untagged enum would drop the `None` tag.
        let actions = [
            MappingAction::Key { code: 30 },
            MappingAction::Click { button: 272 },
            MappingAction::Macro { id: "m".into() },
            MappingAction::None,
        ];
        let mappings: Vec<Mapping> = actions
            .into_iter()
            .enumerate()
            .map(|(i, action)| Mapping {
                input: MappingInput::Key(i as u16),
                action,
            })
            .collect();
        let s = serde_json::to_string(&mappings).unwrap();
        let back: Vec<Mapping> = serde_json::from_str(&s).unwrap();
        assert_eq!(back, mappings);
    }

    #[test]
    fn wrong_schema_version_is_rejected_not_misparsed() {
        let root = tmp_root("schema");
        let store = ConfigStore::open(&root);
        store.ensure_layout().unwrap();
        fs::write(
            store.global_path(),
            serde_json::json!({ "schema_version": 999, "default_profile": "default" }).to_string(),
        )
        .unwrap();
        let err = store.load_global().unwrap_err();
        assert!(matches!(err, StoreError::SchemaVersion(999, _)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn global_bindings_round_trip() {
        let root = tmp_root("bindings");
        let store = ConfigStore::open(&root);
        let mut global = GlobalConfig::default();
        global.bindings.push(Binding {
            profile_id: "default".into(),
            app_ids: vec!["firefox".into(), "code".into()],
        });
        store.save_global(&global).unwrap();
        let back = store.load_global().unwrap();
        assert_eq!(back, global);
        assert_eq!(back.bindings[0].app_ids, vec!["firefox", "code"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_are_atomic_target_never_half_written() {
        // After save, no stray .tmp file may remain and the target must be
        // valid JSON (the rename is what guarantees this).
        let root = tmp_root("atomic");
        let store = ConfigStore::open(&root);
        let p = crate::config::default_profile();
        store.save_profile(&p).unwrap();
        let dir = root.join("profiles");
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!leftovers.iter().any(|n| n.ends_with(".tmp")));
        let _ = fs::remove_dir_all(&root);
    }
}
