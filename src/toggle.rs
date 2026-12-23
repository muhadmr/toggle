use std::fmt;

/// Represents the current state of a toggle target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleState {
    On,
    Off,
    Pending,
    Unknown,
}

impl fmt::Display for ToggleState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToggleState::On => write!(f, "Running"),
            ToggleState::Off => write!(f, "Stopped"),
            ToggleState::Pending => write!(f, "Pending…"),
            ToggleState::Unknown => write!(f, "Unknown"),
        }
    }
}

/// Extension point: implement this trait to add a new toggle type.
pub trait ToggleTarget: Send + Sync {
    /// Return the current state of this target.
    fn status(&self) -> Result<ToggleState, String>;
    /// Turn the target on.
    fn enable(&self) -> Result<(), String>;
    /// Turn the target off.
    fn disable(&self) -> Result<(), String>;
}
