//! The crate's single source of time.
//!
//! This is the only module that reads the wall clock. Every time-dependent
//! path uses a [`Clock`] built once at start-up from `RALLY_NOW`, so a fixed
//! `RALLY_NOW` makes the whole process deterministic and only a restart can
//! change it.

use time::OffsetDateTime;
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;

use crate::config::ConfigError;

/// Where "now" comes from.
#[derive(Clone, Copy, Debug)]
pub enum Clock {
    /// The system clock, read in UTC.
    System,
    /// A fixed instant (from `RALLY_NOW`), already normalized to UTC.
    Fixed(OffsetDateTime),
}

impl Clock {
    /// Builds the clock from the optional `RALLY_NOW` setting.
    ///
    /// `None` selects [`Clock::System`]. A value must be an RFC 3339
    /// timestamp; it is converted to UTC. A value that cannot be parsed, or
    /// that cannot be written back as a UTC RFC 3339 timestamp, is an
    /// invalid `RALLY_NOW` setting.
    pub fn from_rally_now(value: Option<&str>) -> Result<Clock, ConfigError> {
        let Some(value) = value else {
            return Ok(Clock::System);
        };
        let invalid = || ConfigError::Invalid("RALLY_NOW");
        let parsed = OffsetDateTime::parse(value, &Rfc3339).map_err(|_| invalid())?;
        let utc = parsed.checked_to_offset(UtcOffset::UTC).ok_or_else(invalid)?;
        // Prove now so `now_rfc3339` can never fail for a fixed clock.
        utc.format(&Rfc3339).map_err(|_| invalid())?;
        Ok(Clock::Fixed(utc))
    }

    /// The current instant in UTC. A fixed clock returns the same instant on
    /// every call.
    pub fn now_utc(&self) -> OffsetDateTime {
        match self {
            Clock::System => OffsetDateTime::now_utc(),
            Clock::Fixed(instant) => *instant,
        }
    }

    /// The current instant as an RFC 3339 string in UTC, ending in `Z`,
    /// for example `2026-03-09T00:30:00Z`.
    pub fn now_rfc3339(&self) -> String {
        self.now_utc()
            .format(&Rfc3339)
            .expect("a UTC instant within RFC 3339's year range always formats")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_value_is_normalized_to_utc() {
        let clock = Clock::from_rally_now(Some("2026-03-08T19:30:00-05:00")).unwrap();
        assert!(matches!(clock, Clock::Fixed(_)));
        assert_eq!(clock.now_rfc3339(), "2026-03-09T00:30:00Z");
        assert_eq!(clock.now_utc().offset(), UtcOffset::UTC);
    }

    #[test]
    fn fixed_clock_is_stable() {
        let clock = Clock::from_rally_now(Some("2026-03-09T12:00:00Z")).unwrap();
        assert_eq!(clock.now_utc(), clock.now_utc());
        assert_eq!(clock.now_rfc3339(), "2026-03-09T12:00:00Z");
    }

    #[test]
    fn invalid_value_is_an_error() {
        for value in ["not-a-time", "", "2026-03-08", "2026-03-08 19:30:00Z"] {
            let err = Clock::from_rally_now(Some(value)).unwrap_err();
            assert_eq!(err, ConfigError::Invalid("RALLY_NOW"), "value {value:?}");
        }
    }

    #[test]
    fn unrepresentable_utc_value_is_an_error() {
        // Converting to UTC moves this instant before year 0000.
        let err = Clock::from_rally_now(Some("0000-01-01T00:00:00+01:00")).unwrap_err();
        assert_eq!(err, ConfigError::Invalid("RALLY_NOW"));
    }

    #[test]
    fn none_is_system() {
        let clock = Clock::from_rally_now(None).unwrap();
        assert!(matches!(clock, Clock::System));
        assert!(clock.now_rfc3339().ends_with('Z'));
    }
}
