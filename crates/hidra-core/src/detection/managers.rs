//! Competing-manager detection (T3 / ticket #14).
//!
//! Some hosts already run another HID++ manager (Solaar, Piper) that speaks to
//! the same Logitech Devices. HIDra must **report which one is active** so the
//! UI can show its conflict badge (spec §5: "startup conflict detection (known
//! HID++ managers) → dismissible UI warning").
//!
//! Detection is a small, testable **/proc scan** of the process table for the
//! known manager names. The scan reads only `/proc/<pid>/comm` (no root, no
//! hardware), and the file-walking is isolated behind the [`ProcessList`] seam
//! so the matching logic is unit-tested against an in-memory fake (no `/proc`).
//!
//! # Why a process scan
//!
//! A HID++ manager, once running, holds the Logitech hidraw nodes it manages
//! (see the multi-client note in research r3 §3.3). The presence of its process
//! is the cheap, reliable signal that a competing manager is active. HIDra does
//! *not* try to determine which manager actually owns a given node — it reports
//! the set of known managers that are running, and the UI surfaces a conflict
//! badge for each.

/// The known competing HID++ managers, and the process names to look for.
///
/// Each entry is a (manager name, the set of `/proc/<pid>/comm` values that
/// identify it). A manager is *active* when at least one of its names is
/// present in the process table. Matched on the whole `comm` value (the kernel
/// truncates it to 15 bytes; none of these names is near that limit).
pub const KNOWN_MANAGERS: &[(&str, &[&str])] = &[("Solaar", &["solaar"]), ("Piper", &["piper"])];

/// A discovered competing manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveManager {
    /// The manager's display name ("Solaar", "Piper").
    pub name: &'static str,
    /// The matching `comm` value found (e.g. "solaar").
    pub process: String,
}

/// The process table as the detector sees it: the current `comm` values.
///
/// The production [`std::process::ProcessList`] reads `/proc`; tests use
/// [`fakes::MemoryProcessList`].
pub trait ProcessList: Send {
    /// Every process's `comm` value (its command name) currently running.
    fn comms(&mut self) -> Vec<String>;
}

/// The real `/proc`-based [`ProcessList`].
///
/// Reads `/proc/<pid>/comm` for each numeric directory under `/proc`. This is
/// read-only and needs no root; it is exercised on the host (CI has no `/proc`
/// process table to scan in a meaningful way).
pub struct ProcList;

impl ProcList {
    /// The `/proc` directory to scan.
    pub const PROC: &'static str = "/proc";
}

impl ProcessList for ProcList {
    fn comms(&mut self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(Self::PROC) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                // Only numeric directory names are PIDs.
                entry
                    .file_name()
                    .to_string_lossy()
                    .chars()
                    .all(|c| c.is_ascii_digit())
            })
            .filter_map(|entry| {
                // Read `<proc>/<pid>/comm` (the process's command name).
                std::fs::read_to_string(entry.path().join("comm")).ok()
            })
            .map(|comm| comm.trim().to_string())
            .filter(|comm| !comm.is_empty())
            .collect()
    }
}

/// Which of the known HID++ managers are currently active (running).
///
/// Reads the process table via [`ProcessList`] and returns one
/// [`ActiveManager`] per known manager whose name matches a running process.
/// Deterministically ordered by manager name. Returns `Vec::new()` when none
/// are running.
pub fn active_managers(processes: &mut dyn ProcessList) -> Vec<ActiveManager> {
    let comms = processes.comms();
    KNOWN_MANAGERS
        .iter()
        .filter_map(|(name, patterns)| {
            // The first running `comm` that identifies this manager.
            let process = patterns
                .iter()
                .find_map(|pattern| comms.iter().find(|comm| comm.as_str() == *pattern).cloned())?;
            Some(ActiveManager { name, process })
        })
        .collect()
}

/// In-memory [`ProcessList`] for tests: a fixed set of `comm` values.
pub mod fakes {
    use super::ProcessList;

    /// A [`ProcessList`] whose `comm` set is fixed (or replaced) by a test.
    #[derive(Debug, Default)]
    pub struct MemoryProcessList {
        comms: Vec<String>,
    }

    impl MemoryProcessList {
        /// A process table seeded with the given `comm` values.
        #[must_use]
        pub fn new(comms: impl IntoIterator<Item = impl Into<String>>) -> Self {
            Self {
                comms: comms.into_iter().map(Into::into).collect(),
            }
        }

        /// Replace the `comm` set.
        pub fn set(&mut self, comms: impl IntoIterator<Item = impl Into<String>>) {
            self.comms = comms.into_iter().map(Into::into).collect();
        }
    }

    impl ProcessList for MemoryProcessList {
        fn comms(&mut self) -> Vec<String> {
            self.comms.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::MemoryProcessList;
    use super::*;

    /// Collect the manager names from an `active_managers` result, sorted, for
    /// order-independent assertions.
    fn names(managers: &[ActiveManager]) -> std::collections::BTreeSet<&str> {
        managers
            .iter()
            .map(|m| m.name)
            .collect::<std::collections::BTreeSet<_>>()
    }

    #[test]
    fn reports_solaar_when_running() {
        let mut list = MemoryProcessList::new(["bash", "solaar", "gnome-shell"]);
        let managers = active_managers(&mut list);
        assert_eq!(
            names(&managers),
            std::collections::BTreeSet::from(["Solaar"])
        );
        assert_eq!(managers[0].process, "solaar");
    }

    #[test]
    fn reports_piper_when_running() {
        let mut list = MemoryProcessList::new(["bash", "piper"]);
        let managers = active_managers(&mut list);
        assert_eq!(
            names(&managers),
            std::collections::BTreeSet::from(["Piper"])
        );
        assert_eq!(managers[0].process, "piper");
    }

    #[test]
    fn reports_every_known_manager_that_is_running() {
        let mut list = MemoryProcessList::new(["solaar", "piper", "bash"]);
        let managers = active_managers(&mut list);
        assert_eq!(
            names(&managers),
            std::collections::BTreeSet::from(["Solaar", "Piper"]),
            "every running known manager is reported"
        );
    }

    #[test]
    fn reports_nothing_when_no_manager_is_running() {
        let mut list = MemoryProcessList::new(["bash", "gnome-shell", "hidra-core"]);
        let managers = active_managers(&mut list);
        assert!(managers.is_empty());
    }

    #[test]
    fn does_not_match_a_substring_of_a_manager_name() {
        // A process whose name merely *contains* a manager name (e.g.
        // "mysolaar") must not be mistaken for it — matching is on the whole
        // `comm` value.
        let mut list = MemoryProcessList::new(["mysolaar", "bash"]);
        let managers = active_managers(&mut list);
        assert!(managers.is_empty());
    }

    #[test]
    fn is_deterministic_in_manager_order() {
        // The output is ordered by the declaration order of the known managers
        // (Solaar, then Piper), independent of the process order in the table.
        let mut a = MemoryProcessList::new(["piper", "solaar"]);
        let mut b = MemoryProcessList::new(["solaar", "piper"]);
        let ma = active_managers(&mut a);
        let mb = active_managers(&mut b);
        assert_eq!(ma, mb);
        assert_eq!(
            ma.iter().map(|m| m.name).collect::<Vec<_>>(),
            vec!["Solaar", "Piper"]
        );
    }
}
