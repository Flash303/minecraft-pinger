//! Reads a [`JavaPing`] without allocating the fields skipped by the config.

use super::config::JavaPingConfig;
use super::deserialize::valid_or_none;
use super::model::{Description, JavaPing, ModInfo, PlayerInfo, Players, Version};
use crate::error::PingError;
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};

#[derive(Deserialize, Default)]
#[serde(default)]
struct Status<Favicon, Sample: Default> {
    version: Version,
    players: Option<StatusPlayers<Sample>>,
    description: Description,
    favicon: Favicon,
    #[serde(rename = "modinfo")]
    mod_info: Option<ModInfo>,
    contact: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StatusPlayers<Sample: Default> {
    online: i32,
    max: i32,
    sample: Sample,
}

trait SkippableField<T>: DeserializeOwned + Default {
    fn into_option(self) -> Option<T>;
}

type Skipped = IgnoredAny;

impl<T> SkippableField<T> for Skipped {
    fn into_option(self) -> Option<T> {
        None
    }
}

#[derive(Deserialize, Default)]
#[serde(transparent)]
struct Kept<T: DeserializeOwned>(#[serde(deserialize_with = "valid_or_none")] Option<T>);

impl<T: DeserializeOwned + Default> SkippableField<T> for Kept<T> {
    fn into_option(self) -> Option<T> {
        self.0
    }
}

pub(crate) fn parse_status(json: &str, config: &JavaPingConfig) -> Result<JavaPing, PingError> {
    match (config.skip_favicon(), config.skip_sample()) {
        (false, false) => parse::<Kept<_>, Kept<_>>(json),
        (false, true) => parse::<Kept<_>, Skipped>(json),
        (true, false) => parse::<Skipped, Kept<_>>(json),
        (true, true) => parse::<Skipped, Skipped>(json),
    }
}

fn parse<Favicon, Sample>(json: &str) -> Result<JavaPing, PingError>
where
    Favicon: SkippableField<String>,
    Sample: SkippableField<Vec<PlayerInfo>>,
{
    let status: Status<Favicon, Sample> = serde_json::from_str(json)?;
    Ok(JavaPing {
        version: status.version,
        players: status.players.map(|players| Players {
            online: players.online,
            max: players.max,
            sample: players.sample.into_option(),
        }),
        description: status.description,
        favicon: status.favicon.into_option(),
        mod_info: status.mod_info,
        contact: status.contact,
        latency: 0,
        connected_addr: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn parse_with(skip_favicon: bool, skip_sample: bool, status: &Value) -> Value {
        let mut config = JavaPingConfig::builder();
        if skip_favicon {
            config = config.skip_favicon();
        }
        if skip_sample {
            config = config.skip_sample();
        }
        let ping = parse_status(&status.to_string(), &config.build()).unwrap();
        serde_json::to_value(ping).unwrap()
    }

    #[test]
    fn test_parse_status_drops_only_skipped_fields() {
        let status = json!({
            "version": {"name": "26.4", "protocol": 778},
            "players": {"online": 3, "max": 20, "sample": [{"name": "Player1", "id": "uuid1"}]},
            "description": {"text": "Test", "bold": true},
            "favicon": "icon",
            "modinfo": {"type": "FML", "modList": [{"modid": "jei", "version": "1"}]},
            "contact": "discord.gg/example",
        });
        let full = serde_json::to_value(JavaPing::deserialize(&status).unwrap()).unwrap();
        assert_eq!(full["favicon"], "icon");

        for (skip_favicon, skip_sample) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut expected = full.clone();
            if skip_favicon {
                expected["favicon"] = Value::Null;
            }
            if skip_sample {
                expected["players"]["sample"] = Value::Null;
            }
            assert_eq!(parse_with(skip_favicon, skip_sample, &status), expected);
        }
    }

    #[test]
    fn test_parse_status_without_optional_fields() {
        let expected = serde_json::to_value(JavaPing::default()).unwrap();
        for status in [json!({}), json!({"players": null, "favicon": null})] {
            assert_eq!(parse_with(false, false, &status), expected);
            assert_eq!(parse_with(true, true, &status), expected);
        }
    }
}
