//! Profile management: create / list / set-default / delete, the **active**
//! Profile, and Binding resolution (app switch).
//!
//! The Config store is the **single source of truth** (ADR-0004): Profiles are
//! persisted as `profiles/<id>.json`, and which Profile is active lives in the
//! global `config.json` (`active_profile`) — so the active Profile survives a
//! Core restart, and the startup Activation (ticket #15) re-pushes it.
//!
//! Rules (spec §5 / §6, GLOSSARY):
//! - The **Default Profile** always exists and cannot be deleted.
//! - Exactly one Profile is active at a time.
//! - A **Binding** associates a Profile with WM_CLASS identities; the focused
//!   app matches a Binding (case-insensitive exact on the class part) → that
//!   Profile; no match → the Default Profile.

use crate::config::{ConfigStore, Profile, StoreError};

/// A Profile as the CLI / UI lists it: identity + the default/active flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileInfo {
    /// Stable Profile id (the `profiles/<id>.json` file name).
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Whether this is the Default Profile.
    pub is_default: bool,
    /// Whether this is the currently active Profile.
    pub is_active: bool,
}

/// The Profile operations the CLI (`hidra profiles …` / `hidra profile use`)
/// and the daemon share. Every method reads/writes through the [`ConfigStore`]
/// only — no runtime state beyond the store (the source of truth).
#[derive(Debug, Clone)]
pub struct ProfileManager {
    store: ConfigStore,
}

impl ProfileManager {
    /// Open the manager over the store rooted at `root`.
    #[must_use]
    pub fn open(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            store: ConfigStore::open(root),
        }
    }

    /// The underlying store (the daemon wires Activation against it).
    #[must_use]
    pub fn store(&self) -> &ConfigStore {
        &self.store
    }

    /// Seed the Default Profile when the store is empty (first launch), and
    /// repair a dangling `active_profile` (fall back to the Default).
    /// Idempotent; called by every operation so the store is always coherent.
    pub fn ensure_seeded(&self) -> Result<(), StoreError> {
        let global = self.store.load_global()?;
        let ids = self.store.profile_ids()?;
        if !ids.iter().any(|id| id == &global.default_profile) {
            self.store.save_profile(&crate::config::default_profile())?;
        }
        if !ids.iter().any(|id| id == &global.active_profile) {
            let mut global = global;
            global.active_profile = global.default_profile.clone();
            self.store.save_global(&global)?;
        }
        Ok(())
    }

    /// Create a new Profile named `name`. The id is a slug of the name, made
    /// unique by appending `-2`, `-3`, … when taken. The new Profile starts
    /// from the default per-device values (spec §5).
    pub fn create(&self, name: &str) -> Result<Profile, StoreError> {
        self.ensure_seeded()?;
        let name = name.trim();
        if name.is_empty() {
            return Err(StoreError::InvalidName(name.to_string()));
        }
        let base = slug(name);
        let mut id = base.clone();
        let mut n = 2;
        while self.store.profile_ids()?.contains(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        let profile = Profile::new(id, name, false);
        self.store.save_profile(&profile)?;
        Ok(profile)
    }

    /// List every Profile, flagged default/active (the Default first, then
    /// alphabetical — a stable order for the CLI and the Profiles tab).
    pub fn list(&self) -> Result<Vec<ProfileInfo>, StoreError> {
        self.ensure_seeded()?;
        let global = self.store.load_global()?;
        let mut infos: Vec<ProfileInfo> = self
            .store
            .load_profiles()?
            .into_values()
            .map(|p| ProfileInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                is_default: p.id == global.default_profile,
                is_active: p.id == global.active_profile,
            })
            .collect();
        infos.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(infos)
    }

    /// Make `id` the Default Profile (the one used when no Binding matches).
    /// The previously-default Profile keeps its content; only the flag moves.
    pub fn set_default(&self, id: &str) -> Result<Profile, StoreError> {
        self.ensure_seeded()?;
        let mut global = self.store.load_global()?;
        let profile = self.load_existing(id)?;
        let mut profiles = self.store.load_profiles()?;
        for (pid, p) in profiles.iter_mut() {
            // Re-derive the flag from the ids so exactly one Profile is default.
            let _ = pid;
            p.is_default = *pid == id;
        }
        // Persist every Profile (the flag moved on at least two of them).
        for p in profiles.values() {
            self.store.save_profile(p)?;
        }
        global.default_profile = id.to_string();
        self.store.save_global(&global)?;
        Ok(profile)
    }

    /// Delete a Profile. The Default Profile **cannot be deleted** (it always
    /// exists — [`StoreError::DefaultProtected`]). Deleting the *active*
    /// Profile falls the active id back to the Default.
    pub fn delete(&self, id: &str) -> Result<(), StoreError> {
        self.ensure_seeded()?;
        self.load_existing(id)?; // NotFound for an unknown id
        self.store.delete_profile(id)?; // refuses the Default Profile
        let mut global = self.store.load_global()?;
        if global.active_profile == id {
            global.active_profile = global.default_profile.clone();
            self.store.save_global(&global)?;
        }
        Ok(())
    }

    /// Make `id` the **active** Profile: persist it in the global config (the
    /// source of truth — it survives a Core restart) and return it, ready for
    /// Activation to push.
    pub fn set_active(&self, id: &str) -> Result<Profile, StoreError> {
        self.ensure_seeded()?;
        let profile = self.load_existing(id)?;
        let mut global = self.store.load_global()?;
        global.active_profile = id.to_string();
        self.store.save_global(&global)?;
        Ok(profile)
    }

    /// The active Profile (persisted in the global config).
    pub fn active(&self) -> Result<Profile, StoreError> {
        self.ensure_seeded()?;
        let global = self.store.load_global()?;
        self.load_existing(&global.active_profile)
    }

    /// The id of the active Profile.
    pub fn active_id(&self) -> Result<String, StoreError> {
        self.ensure_seeded()?;
        let global = self.store.load_global()?;
        Ok(global.active_profile)
    }

    /// Resolve the Profile a focused application activates (the app-switch
    /// trigger): the first Binding whose `app_ids` match the focused WM_CLASS
    /// (case-insensitive exact on the class part), else the Default Profile.
    pub fn resolve_for_focus(&self, focused: Option<&str>) -> Result<Profile, StoreError> {
        self.ensure_seeded()?;
        let global = self.store.load_global()?;
        if let Some(wm_class) = focused {
            for binding in &global.bindings {
                if binding
                    .app_ids
                    .iter()
                    .any(|app_id| app_id_matches(app_id, wm_class))
                {
                    return self.load_existing(&binding.profile_id);
                }
            }
        }
        self.load_existing(&global.default_profile)
    }

    /// Load a Profile that must exist, or [`StoreError::NotFound`].
    fn load_existing(&self, id: &str) -> Result<Profile, StoreError> {
        self.store.load_profile(id)
    }
}

/// A Binding's app id matches the focused WM_CLASS when equal case-insensitively
/// — on the full id or on the **class part** (before the first `.`, spec §4.4:
/// "case-insensitive exact on the class part").
fn app_id_matches(app_id: &str, wm_class: &str) -> bool {
    app_id.eq_ignore_ascii_case(wm_class)
        || class_part(app_id).eq_ignore_ascii_case(class_part(wm_class))
}

/// The class part of a WM_CLASS identity (`firefox.Firefox` → `firefox`).
fn class_part(s: &str) -> &str {
    s.split('.').next().unwrap_or(s)
}

/// A Profile name → id slug: lowercase alphanumerics and `-` (runs collapsed,
/// trimmed). An empty result falls back to `profile` (the caller makes it unique).
fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true; // trims leading dashes
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("profile");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_PROFILE_ID;

    fn tmp_root(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("hidra-manage-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn first_launch_seeds_the_default_profile() {
        let root = tmp_root("seed");
        let m = ProfileManager::open(&root);
        let infos = m.list().unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].id, DEFAULT_PROFILE_ID);
        assert!(infos[0].is_default && infos[0].is_active);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn create_makes_unique_ids_and_keeps_default_values() {
        let root = tmp_root("create");
        let m = ProfileManager::open(&root);
        let a = m.create("Racing!").unwrap();
        assert_eq!(a.id, "racing");
        assert_eq!(a.name, "Racing!"); // the name is stored as-is (trimmed)
        assert!(!a.is_default);
        let b = m.create("Racing").unwrap();
        assert_eq!(b.id, "racing-2", "a taken id gets a numeric suffix");
        assert_eq!(m.list().unwrap().len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_profile_cannot_be_deleted() {
        let root = tmp_root("protect");
        let m = ProfileManager::open(&root);
        let err = m.delete(DEFAULT_PROFILE_ID).unwrap_err();
        assert!(matches!(err, StoreError::DefaultProtected(_)));
        // The Default Profile still exists afterwards.
        assert!(m.list().unwrap().iter().any(|p| p.id == DEFAULT_PROFILE_ID));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_removes_a_profile_and_falls_active_back_to_default() {
        let root = tmp_root("delete");
        let m = ProfileManager::open(&root);
        m.create("Work").unwrap();
        m.set_active("work").unwrap();
        assert_eq!(m.active_id().unwrap(), "work");
        m.delete("work").unwrap();
        assert_eq!(m.active_id().unwrap(), DEFAULT_PROFILE_ID);
        assert!(!m.store().profile_ids().unwrap().is_empty());
        assert_eq!(m.list().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_default_moves_the_flag_and_keeps_exactly_one() {
        let root = tmp_root("setdefault");
        let m = ProfileManager::open(&root);
        m.create("Work").unwrap();
        m.set_default("work").unwrap();
        let infos = m.list().unwrap();
        let defaults: Vec<_> = infos.iter().filter(|p| p.is_default).collect();
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0].id, "work");
        // The active Profile is untouched by set_default.
        assert_eq!(m.active_id().unwrap(), DEFAULT_PROFILE_ID);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn active_profile_is_persisted_and_survives_a_reopen() {
        // The Config store is the single source of truth: the active Profile
        // survives a "Core restart" (a fresh manager over the same root).
        let root = tmp_root("persist");
        let m = ProfileManager::open(&root);
        m.create("Gaming").unwrap();
        m.set_active("gaming").unwrap();
        drop(m);

        let restarted = ProfileManager::open(&root);
        assert_eq!(restarted.active_id().unwrap(), "gaming");
        assert_eq!(restarted.active().unwrap().id, "gaming");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_ids_are_not_found() {
        let root = tmp_root("unknown");
        let m = ProfileManager::open(&root);
        assert!(matches!(
            m.set_active("nope").unwrap_err(),
            StoreError::NotFound(_)
        ));
        assert!(matches!(
            m.delete("nope").unwrap_err(),
            StoreError::NotFound(_)
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dangling_active_profile_falls_back_to_default_on_seed() {
        // A config.json pointing at a Profile file that is gone (crash between
        // writes, manual edit) is repaired to the Default on the next open.
        let root = tmp_root("dangling");
        let m = ProfileManager::open(&root);
        m.create("Temp").unwrap();
        m.set_active("temp").unwrap();
        m.store().delete_profile("temp").unwrap(); // delete behind the manager's back
        let reopened = ProfileManager::open(&root);
        assert_eq!(reopened.active_id().unwrap(), DEFAULT_PROFILE_ID);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bindings_resolve_the_focused_app_to_a_profile() {
        let root = tmp_root("binding");
        let m = ProfileManager::open(&root);
        m.create("Gaming").unwrap();
        {
            let mut global = m.store().load_global().unwrap();
            global.bindings.push(crate::config::Binding {
                profile_id: "gaming".into(),
                app_ids: vec!["steam".into(), "Citra".into()],
            });
            m.store().save_global(&global).unwrap();
        }
        // Exact match, case-insensitive, on the class part.
        assert_eq!(m.resolve_for_focus(Some("steam")).unwrap().id, "gaming");
        assert_eq!(m.resolve_for_focus(Some("STEAM")).unwrap().id, "gaming");
        assert_eq!(
            m.resolve_for_focus(Some("citra.emulator")).unwrap().id,
            "gaming",
            "the class part matches"
        );
        // No match → the Default Profile.
        assert_eq!(
            m.resolve_for_focus(Some("firefox")).unwrap().id,
            DEFAULT_PROFILE_ID
        );
        // No focus at all → the Default Profile.
        assert_eq!(m.resolve_for_focus(None).unwrap().id, DEFAULT_PROFILE_ID);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slug_normalizes_names() {
        assert_eq!(slug("Racing!"), "racing");
        assert_eq!(slug("  Work & Play  "), "work-play");
        assert_eq!(slug("!!!"), "profile");
        assert_eq!(slug("Gaming--Rig"), "gaming-rig");
    }
}
