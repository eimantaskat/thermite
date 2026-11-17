use std::env;
use std::num::NonZeroU32;
use std::str::FromStr;
use std::time::Duration;

// ANCHOR: settings
#[derive(Debug, Clone)]
pub struct Settings {
    pub address: String,
    pub header_read_timeout: Option<Duration>,
    pub database_url: String,
    pub database_max_connections: u32,
    pub token_lifetime: Duration,
}

#[derive(Debug, thiserror::Error)]
#[error("{name} is {value:?}, expected {expected}")]
pub struct SettingsError {
    name: &'static str,
    value: String,
    expected: &'static str,
}

impl Settings {
    pub fn from_env() -> Result<Self, SettingsError> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let minutes: u64 =
            parse(&lookup, "TOKEN_LIFETIME_MINUTES", "a number of minutes")?.unwrap_or(60 * 24 * 8);
        let header_read_seconds: u64 = parse(
            &lookup,
            "HEADER_READ_TIMEOUT_SECONDS",
            "a number of seconds",
        )?
        .unwrap_or(30);
        Ok(Self {
            address: lookup("ADDRESS").unwrap_or_else(|| "127.0.0.1:8000".to_owned()),
            // 0 is for a gateway whose idle connections to the app outlast any timeout
            header_read_timeout: (header_read_seconds > 0)
                .then(|| Duration::from_secs(header_read_seconds)),
            database_url: lookup("DATABASE_URL").unwrap_or_else(|| "sqlite:app.db".to_owned()),
            database_max_connections: parse(
                &lookup,
                "DATABASE_MAX_CONNECTIONS",
                "a number above 0",
            )?
            .map_or(5, NonZeroU32::get),
            token_lifetime: Duration::from_secs(minutes.saturating_mul(60)),
        })
    }
}

fn parse<T: FromStr>(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    expected: &'static str,
) -> Result<Option<T>, SettingsError> {
    lookup(name)
        .map(|value| {
            value.parse().map_err(|_| SettingsError {
                name,
                value,
                expected,
            })
        })
        .transpose()
}
// ANCHOR_END: settings

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn settings(variables: &[(&str, &str)]) -> Result<Settings, SettingsError> {
        let variables: HashMap<_, _> = variables.iter().copied().collect();
        Settings::from_lookup(|name| variables.get(name).map(|value| (*value).to_owned()))
    }

    #[test]
    fn has_defaults_for_every_setting() -> Result<(), SettingsError> {
        let settings = settings(&[])?;

        assert_eq!(settings.address, "127.0.0.1:8000");
        assert_eq!(settings.header_read_timeout, Some(Duration::from_secs(30)));
        assert_eq!(settings.database_url, "sqlite:app.db");
        assert_eq!(settings.database_max_connections, 5);
        assert_eq!(settings.token_lifetime, Duration::from_hours(8 * 24));
        Ok(())
    }

    #[test]
    fn reads_each_setting_from_its_variable() -> Result<(), SettingsError> {
        let settings = settings(&[
            ("ADDRESS", "0.0.0.0:80"),
            ("HEADER_READ_TIMEOUT_SECONDS", "5"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("DATABASE_MAX_CONNECTIONS", "1"),
            ("TOKEN_LIFETIME_MINUTES", "30"),
        ])?;

        assert_eq!(settings.address, "0.0.0.0:80");
        assert_eq!(settings.header_read_timeout, Some(Duration::from_secs(5)));
        assert_eq!(settings.database_url, "sqlite::memory:");
        assert_eq!(settings.database_max_connections, 1);
        assert_eq!(settings.token_lifetime, Duration::from_mins(30));
        Ok(())
    }

    #[test]
    fn turns_the_header_read_timeout_off_at_0() -> Result<(), SettingsError> {
        let settings = settings(&[("HEADER_READ_TIMEOUT_SECONDS", "0")])?;

        assert_eq!(settings.header_read_timeout, None);
        Ok(())
    }

    #[test]
    fn names_the_variable_that_does_not_parse() {
        let error = settings(&[("DATABASE_MAX_CONNECTIONS", "0")]).map(|_| ());

        assert_eq!(
            error.map_err(|error| error.to_string()),
            Err(r#"DATABASE_MAX_CONNECTIONS is "0", expected a number above 0"#.to_owned())
        );
    }
}
