use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CgroupParseError {
    #[error("missing required field: {0}")]
    MissingField(&'static str),
    #[error("invalid enum value for {0}: {1}")]
    InvalidEnum(&'static str, String),
    #[error("unknown section: {0}")]
    UnknownSection(String),
    #[error("unknown key in {0}: {1}")]
    UnknownKey(&'static str, String),
    #[error("no section defined for key: {0}")]
    NoSectionForKey(String),
    #[error("line is not a Key=Value assignment: {0}")]
    NotAnAssignment(String),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ServiceParseError {
    #[error("missing required field: {0}")]
    MissingField(&'static str),
    #[error("invalid enum value for {0}: {1}")]
    InvalidEnum(&'static str, String),
    #[error("invalid duration: {0}")]
    InvalidDuration(String),
    #[error("no section for key {0}")]
    NoSectionForKey(String),
    #[error("unknown section {0}")]
    UnknownSection(String),
    #[error("unknown key in {0}: {1}")]
    UnknownKey(&'static str, String),
    #[error("line is not a Key=Value assignment: {0}")]
    NotAnAssignment(String),
    #[error("invalid Environment= value: {0}")]
    InvalidEnvironment(String),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TimerParseError {
    #[error("unknown section {0}")]
    UnknownSection(String),
    #[error("no section for key {0}")]
    NoSectionForKey(String),
    #[error("unknown key in [Timer]: {0}")]
    UnknownKey(String),
    // Важно: специальная ошибка DuplicateOnCalendar удалена — используем универсальную форму ниже
    #[error("duplicate key: {0}")]
    DuplicateKey(&'static str),
    #[error("invalid OnCalendar: {0}")]
    InvalidOnCalendar(String),
    #[error("invalid time value: {0}")]
    InvalidTime(String),
    #[error("invalid RandomizedDelaySec: {0}")]
    InvalidRandomizedDelay(String),
    #[error("invalid OnStartupSec: {0}")]
    InvalidOnStartupSec(String),
    #[error("OnStartupSec cannot be zero")]
    ZeroOnStartupSec,
    #[error("invalid OnUnitInactiveSec: {0}")]
    InvalidOnUnitInactiveSec(String),
    #[error("incompatible timer triggers: {0}")]
    IncompatibleTimerTriggers(&'static str),
    #[error("OnUnitInactiveSec requires OnStartupSec to be set")]
    OnUnitInactiveSecRequiresOnStartupSec,
    #[error("timer must have at least one of OnCalendar or OnStartupSec")]
    MissingTimerTrigger,
    #[error("line is not a Key=Value assignment: {0}")]
    NotAnAssignment(String),
}
