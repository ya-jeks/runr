use std::path::Path;
use std::time::Duration as StdDuration;

use anyhow::{Context, Result as AnyResult};

use crate::common::config_utils::parse_compound_duration_custom_err;
use crate::common::ini_utils::{IniLine, classify_ini_line};
use crate::config::parser::TimerParseError as ParseError;

use super::calendar::parse_on_calendar;
use super::{CalendarSpec, Timer, TimerSection};

impl Timer {
    /// Parse `.timer` from a string (pure function)
    pub fn parse_from_str(input: &str) -> Result<Timer, ParseError> {
        let mut current_section: Option<String> = None;
        let mut on_calendar: Option<CalendarSpec> = None;
        let mut on_startup_sec: Option<StdDuration> = None;
        let mut on_unit_inactive_sec: Option<StdDuration> = None;
        let mut randomized_delay: Option<StdDuration> = None;
        let mut unit: Option<String> = None;
        let mut autostart: Option<bool> = None;

        for raw_line in input.lines() {
            let (key, value) = match classify_ini_line(raw_line) {
                IniLine::Skip => continue,
                IniLine::Section(name) => match name {
                    "Timer" => {
                        current_section = Some(name.to_string());
                        continue;
                    }
                    _ => return Err(ParseError::UnknownSection(name.to_string())),
                },
                IniLine::NotAnAssignment(line) => {
                    return Err(ParseError::NotAnAssignment(line.to_string()));
                }
                IniLine::KeyValue(k, v) => (k, v),
            };

            let section = current_section
                .as_deref()
                .ok_or_else(|| ParseError::NoSectionForKey(key.to_string()))?;

            match section {
                "Timer" => match key {
                    "OnCalendar" => {
                        if on_calendar.is_some() {
                            return Err(ParseError::DuplicateKey("OnCalendar"));
                        }
                        let spec = parse_on_calendar(value)
                            .map_err(|_| ParseError::InvalidOnCalendar(value.to_string()))?;
                        on_calendar = Some(spec);
                    }
                    "OnStartupSec" => {
                        if on_startup_sec.is_some() {
                            return Err(ParseError::DuplicateKey("OnStartupSec"));
                        }
                        let dur = parse_compound_duration_custom_err(value, |v| {
                            ParseError::InvalidOnStartupSec(v.to_string())
                        })?
                        .ok_or_else(|| ParseError::InvalidOnStartupSec(value.to_string()))?;
                        if dur.is_zero() {
                            return Err(ParseError::ZeroOnStartupSec);
                        }
                        on_startup_sec = Some(dur);
                    }
                    "OnUnitInactiveSec" => {
                        if on_unit_inactive_sec.is_some() {
                            return Err(ParseError::DuplicateKey("OnUnitInactiveSec"));
                        }
                        let dur = parse_compound_duration_custom_err(value, |v| {
                            ParseError::InvalidOnUnitInactiveSec(v.to_string())
                        })?
                        .ok_or_else(|| ParseError::InvalidOnUnitInactiveSec(value.to_string()))?;
                        on_unit_inactive_sec = Some(dur);
                    }
                    "RandomizedDelaySec" => {
                        randomized_delay = parse_compound_duration_custom_err(value, |v| {
                            ParseError::InvalidRandomizedDelay(v.to_string())
                        })?;
                    }
                    "Unit" => {
                        unit = Some(value.to_string());
                    }
                    "Autostart" => {
                        let val = match value.to_lowercase().as_str() {
                            "on" | "true" | "yes" | "1" => true,
                            "off" | "false" | "no" | "0" => false,
                            _ => {
                                return Err(ParseError::UnknownKey(format!("Autostart={}", value)));
                            }
                        };
                        autostart = Some(val);
                    }
                    _ => return Err(ParseError::UnknownKey(key.to_string())),
                },
                _ => return Err(ParseError::UnknownSection(section.to_string())),
            }
        }

        // Validation: OnCalendar + OnUnitInactiveSec is forbidden
        if on_calendar.is_some() && on_unit_inactive_sec.is_some() {
            return Err(ParseError::IncompatibleTimerTriggers(
                "OnCalendar and OnUnitInactiveSec cannot be used together",
            ));
        }

        // Validation: OnUnitInactiveSec requires OnStartupSec
        if on_unit_inactive_sec.is_some() && on_startup_sec.is_none() {
            return Err(ParseError::OnUnitInactiveSecRequiresOnStartupSec);
        }

        // Validation: at least one of OnCalendar or OnStartupSec must be set
        if on_calendar.is_none() && on_startup_sec.is_none() {
            return Err(ParseError::MissingTimerTrigger);
        }

        Ok(Timer {
            timer: TimerSection {
                on_calendar,
                on_startup_sec,
                on_unit_inactive_sec,
                randomized_delay,
                unit,
                autostart,
            },
        })
    }

    /// Loads .timer from a file
    pub fn load_from_file(path: impl AsRef<Path>) -> AnyResult<Timer> {
        let text = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("failed to read {:?}", path.as_ref()))?;
        Timer::parse_from_str(&text).context("failed to parse timer")
    }
}
