//! Remembers the mpv options that were last sent, so a load does not send the
//! same configuration again. It is all or nothing: options can depend on each
//! other (a `profile=` line in the user's options changes many), so when
//! anything differs the whole batch is sent again, in order.

#[derive(Debug, Clone, PartialEq)]
pub enum PropValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl From<&str> for PropValue {
    fn from(v: &str) -> Self {
        PropValue::Str(v.to_string())
    }
}
impl From<String> for PropValue {
    fn from(v: String) -> Self {
        PropValue::Str(v)
    }
}
impl From<i64> for PropValue {
    fn from(v: i64) -> Self {
        PropValue::Int(v)
    }
}
impl From<f64> for PropValue {
    fn from(v: f64) -> Self {
        PropValue::Float(v)
    }
}
impl From<bool> for PropValue {
    fn from(v: bool) -> Self {
        PropValue::Bool(v)
    }
}

/// Options in the order they are to be set; a later entry wins.
/// mpv's answer to a name it doesn't know. Option names change between mpv
/// releases, and setting one that no longer exists silently does nothing, so
/// that is worth a warning; other failures can be passing (e.g. no file yet).
pub fn is_unknown_name(error: &libmpv2::Error) -> bool {
    matches!(error, libmpv2::Error::Raw(code)
        if *code == libmpv2_sys::mpv_error_MPV_ERROR_PROPERTY_NOT_FOUND
            || *code == libmpv2_sys::mpv_error_MPV_ERROR_OPTION_NOT_FOUND)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Batch(pub Vec<(String, PropValue)>);

impl Batch {
    pub fn set(&mut self, name: &str, value: impl Into<PropValue>) {
        self.0.push((name.to_string(), value.into()));
    }
}

#[derive(Debug, Default)]
pub struct SentConfig {
    sent: Option<Batch>,
}

impl SentConfig {
    /// Records `batch` as sent. Returns false when mpv already has it.
    pub fn update(&mut self, batch: &Batch) -> bool {
        if self.sent.as_ref() == Some(batch) {
            return false;
        }
        self.sent = Some(batch.clone());
        true
    }

    /// An option was set outside the batch; if that changed one of the batch's
    /// options, the batch has to be sent again.
    pub fn changed_elsewhere(&mut self, name: &str, value: &PropValue) {
        let overridden = self
            .sent
            .as_ref()
            .and_then(|b| b.0.iter().rev().find(|(n, _)| n == name))
            .is_some_and(|(_, sent)| sent != value);
        if overridden {
            self.invalidate();
        }
    }

    /// Anything may have changed (the user ran an mpv command).
    pub fn invalidate(&mut self) {
        self.sent = None;
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
