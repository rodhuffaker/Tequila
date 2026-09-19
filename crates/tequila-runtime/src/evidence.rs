use std::fmt;

/// What a behavior's implementation rests on. These are the plan's
/// evidence classes (Phase 11); the rule that goes with them is that
/// inference is never silently promoted into behavioral truth, so every
/// registered behavior states which class it belongs to, and the trace
/// repeats it on every call.
///
/// Until a reference Windows exists to run probes on, nothing can honestly
/// be `WindowsObserved`; behaviors built from documentation, other
/// projects' tests, or reasoning are marked accordingly, and
/// docs/BEHAVIOR_LEDGER.md records what would upgrade each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Evidence {
    /// Stated in Microsoft's documentation.
    Documented,
    /// Observed by running a probe on one real Windows version.
    WindowsObserved,
    /// Observed on several Windows versions or builds, agreeing.
    MultipleWindowsObserved,
    /// Established by an existing test suite (Wine's, ReactOS's).
    ExistingTest,
    /// Reasoned or recalled, not checked against a source.
    Inferred,
    /// Seen while running a real application, not yet isolated.
    ApplicationObserved,
}

impl Evidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Evidence::Documented => "DOCUMENTED",
            Evidence::WindowsObserved => "WINDOWS_OBSERVED",
            Evidence::MultipleWindowsObserved => "MULTIPLE_WINDOWS_OBSERVED",
            Evidence::ExistingTest => "EXISTING_TEST",
            Evidence::Inferred => "INFERRED",
            Evidence::ApplicationObserved => "APPLICATION_OBSERVED",
        }
    }
}

impl fmt::Display for Evidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
