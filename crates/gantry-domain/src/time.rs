use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

use crate::error::{DomainError, DomainResult};

/// Canonical UTC timestamp serialized as RFC 3339 with millisecond precision and trailing `Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcTimestamp(DateTime<Utc>);

impl UtcTimestamp {
    pub fn now() -> Self {
        Self(Utc::now())
    }

    pub fn from_datetime(dt: DateTime<Utc>) -> Self {
        Self(dt)
    }

    pub fn as_datetime(&self) -> DateTime<Utc> {
        self.0
    }

    pub fn to_rfc3339_utc(&self) -> String {
        self.0.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    pub fn parse_rfc3339(raw: &str) -> DomainResult<Self> {
        let parsed =
            DateTime::parse_from_rfc3339(raw).map_err(|err| DomainError::InvalidTimestamp {
                value: raw.to_string(),
                reason: err.to_string(),
            })?;
        Ok(Self(parsed.with_timezone(&Utc)))
    }
}

impl fmt::Display for UtcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_rfc3339_utc())
    }
}

impl FromStr for UtcTimestamp {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_rfc3339(s)
    }
}

impl Serialize for UtcTimestamp {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_rfc3339_utc())
    }
}

impl<'de> Deserialize<'de> for UtcTimestamp {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse_rfc3339(&raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::UtcTimestamp;

    #[test]
    fn utc_timestamp_roundtrips_rfc3339() {
        let ts = UtcTimestamp::parse_rfc3339("2026-11-25T02:30:00.123Z").expect("valid RFC3339");
        assert_eq!(ts.to_rfc3339_utc(), "2026-11-25T02:30:00.123Z");

        let json = serde_json::to_string(&ts).expect("serialize");
        assert_eq!(json, "\"2026-11-25T02:30:00.123Z\"");

        let back: UtcTimestamp = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, ts);
    }

    #[test]
    fn utc_timestamp_normalizes_offset_to_utc() {
        let ts = UtcTimestamp::parse_rfc3339("2026-11-25T11:30:00+09:00").expect("valid offset");
        assert_eq!(ts.to_rfc3339_utc(), "2026-11-25T02:30:00.000Z");
    }

    #[test]
    fn utc_timestamp_rejects_invalid_input() {
        assert!(UtcTimestamp::parse_rfc3339("not-a-timestamp").is_err());
    }
}
