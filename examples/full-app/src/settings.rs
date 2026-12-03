use std::env;
use std::num::NonZeroU32;
use std::str::FromStr;
use std::time::Duration;

use thermite::TrustedHostMiddleware;

// ANCHOR: settings
#[derive(Debug, Clone)]
pub struct Settings {
    pub address: String,
    pub allowed_hosts: TrustedHostMiddleware,
    pub keep_alive_timeout: Option<Duration>,
    pub database_url: String,
    pub database_max_connections: u32,
    pub token_lifetime: Duration,
    pub serve_docs: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("{name} is {value:?}, expected {expected}")]
pub struct SettingsError {
    name: &'static str,
    value: String,
    expected: String,
}

impl Settings {
    pub fn from_env() -> Result<Self, SettingsError> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let minutes: u64 =
            parse(&lookup, "TOKEN_LIFETIME_MINUTES", "a number of minutes")?.unwrap_or(60 * 24 * 8);
        let keep_alive_seconds: u64 =
            parse(&lookup, "KEEP_ALIVE_TIMEOUT_SECONDS", "a number of seconds")?.unwrap_or(30);
        Ok(Self {
            address: lookup("ADDRESS").unwrap_or_else(|| "127.0.0.1:8000".to_owned()),
            allowed_hosts: allowed_hosts(lookup("ALLOWED_HOSTS"))?,
            // 0 is for a gateway whose idle connections to the app outlast any timeout; 30 outlasts the Caddyfile's 25
            keep_alive_timeout: (keep_alive_seconds > 0)
                .then(|| Duration::from_secs(keep_alive_seconds)),
            database_url: lookup("DATABASE_URL").unwrap_or_else(|| "sqlite:app.db".to_owned()),
            database_max_connections: parse(
                &lookup,
                "DATABASE_MAX_CONNECTIONS",
                "a number above 0",
            )?
            .map_or(5, NonZeroU32::get),
            token_lifetime: Duration::from_secs(minutes.saturating_mul(60)),
            // off unless asked for, as the API's shape is nobody else's business in production
            serve_docs: parse(&lookup, "SERVE_DOCS", "true or false")?.unwrap_or(false),
        })
    }
}

fn allowed_hosts(value: Option<String>) -> Result<TrustedHostMiddleware, SettingsError> {
    let value = value.unwrap_or_else(|| "localhost,127.0.0.1".to_owned());
    TrustedHostMiddleware::new(value.split(',')).map_err(|error| SettingsError {
        name: "ALLOWED_HOSTS",
        value,
        expected: format!(
            "hosts separated by commas, such as example.com,*.example.com, but {error}"
        ),
    })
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
                expected: expected.to_owned(),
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
        assert_eq!(settings.keep_alive_timeout, Some(Duration::from_secs(30)));
        assert_eq!(settings.database_url, "sqlite:app.db");
        assert_eq!(settings.database_max_connections, 5);
        assert_eq!(settings.token_lifetime, Duration::from_hours(8 * 24));
        assert!(!settings.serve_docs);
        Ok(())
    }

    #[test]
    fn reads_each_setting_from_its_variable() -> Result<(), SettingsError> {
        let settings = settings(&[
            ("ADDRESS", "0.0.0.0:80"),
            ("KEEP_ALIVE_TIMEOUT_SECONDS", "5"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("DATABASE_MAX_CONNECTIONS", "1"),
            ("TOKEN_LIFETIME_MINUTES", "30"),
            ("SERVE_DOCS", "true"),
        ])?;

        assert_eq!(settings.address, "0.0.0.0:80");
        assert_eq!(settings.keep_alive_timeout, Some(Duration::from_secs(5)));
        assert_eq!(settings.database_url, "sqlite::memory:");
        assert_eq!(settings.database_max_connections, 1);
        assert_eq!(settings.token_lifetime, Duration::from_mins(30));
        assert!(settings.serve_docs);
        Ok(())
    }

    #[test]
    fn reads_serve_docs_as_exactly_true_or_false() -> Result<(), SettingsError> {
        assert!(!settings(&[("SERVE_DOCS", "false")])?.serve_docs);
        for value in ["", "1", "yes", "True", "TRUE", " true", "true "] {
            let error = settings(&[("SERVE_DOCS", value)]).map(|_| ());

            assert_eq!(
                error.map_err(|error| error.to_string()),
                Err(format!("SERVE_DOCS is {value:?}, expected true or false")),
            );
        }
        Ok(())
    }

    #[test]
    fn turns_the_keep_alive_timeout_off_at_0() -> Result<(), SettingsError> {
        let settings = settings(&[("KEEP_ALIVE_TIMEOUT_SECONDS", "0")])?;

        assert_eq!(settings.keep_alive_timeout, None);
        Ok(())
    }

    #[test]
    fn refuses_a_host_list_the_middleware_cannot_use() {
        for (value, reason) in [
            ("", "an allowed host is empty"),
            ("example.com,", "an allowed host is empty"),
            (
                "example.com, api.example.com",
                "the allowed host ` api.example.com` is not a host without a port",
            ),
            (
                "a.example.com,b.example.com:8000",
                "the allowed host `b.example.com:8000` is not a host without a port",
            ),
        ] {
            let error = settings(&[("ALLOWED_HOSTS", value)]).map(|_| ());

            let message = error
                .map_err(|error| error.to_string())
                .err()
                .unwrap_or_default();
            assert!(
                message.starts_with(&format!(
                    "ALLOWED_HOSTS is {value:?}, expected hosts separated by commas, such as example.com,*.example.com, but {reason}"
                )),
                "{message}"
            );
        }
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
