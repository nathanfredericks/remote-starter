/// Reasons a change made in the app is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// Device is not registered.
    UnknownDevice,
    /// No fill-up with that id for this device.
    UnknownRefuel,
    /// The change could not be written to disk, so it was not made.
    Storage,
    /// The values are out of range or empty.
    Invalid(String),
}

impl From<std::io::Error> for EditError {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}
