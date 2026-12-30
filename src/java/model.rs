pub use super::component::{Description, Player, PlayerField, Property, TextComponent};
use super::deserialize::{null_to_default, valid_or_none};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// Parsed Java status response plus measured `latency` (ms).
///
/// Servers may omit any field: missing ones take their default value.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct JavaPing {
    pub version: Version,
    pub players: Option<Players>,
    pub description: Description,
    #[serde(deserialize_with = "valid_or_none")]
    pub favicon: Option<String>,
    #[serde(rename = "modinfo")]
    pub mod_info: Option<ModInfo>,
    pub contact: Option<String>,

    pub latency: u32,
    #[serde(skip)]
    pub connected_addr: Option<SocketAddr>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Version {
    pub name: String,
    pub protocol: Option<i32>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Players {
    pub online: i32,
    pub max: i32,
    #[serde(deserialize_with = "valid_or_none")]
    pub sample: Option<Vec<PlayerInfo>>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PlayerInfo {
    pub name: String,
    pub id: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ModInfo {
    #[serde(rename = "type")]
    pub name: String,
    #[serde(rename = "modList", deserialize_with = "null_to_default")]
    pub mod_list: Vec<Mod>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Mod {
    #[serde(rename = "modid")]
    pub mod_id: String,
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_java_ping_deserialize_plain_description() {
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": {"online": 5, "max": 20, "sample": null},
            "description": "A Minecraft Server",
            "favicon": null,
            "modinfo": null
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        assert_eq!(ping.version.name, "1.20.1");
        assert_eq!(ping.version.protocol, Some(775));
        let players = ping.players.as_ref().expect("players should be present");
        assert_eq!(players.online, 5);
        assert_eq!(players.max, 20);

        match ping.description {
            Description::Plain(s) => assert_eq!(s, "A Minecraft Server"),
            Description::Component(_) => panic!("Expected plain description"),
        }
    }

    #[test]
    fn test_java_ping_deserialize_component_description() {
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": {"online": 5, "max": 20, "sample": null},
            "description": {"text": "A Minecraft Server", "color": "green"},
            "favicon": null,
            "modinfo": null
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();

        match ping.description {
            Description::Component(TextComponent::Object { text, color, .. }) => {
                assert_eq!(text, "A Minecraft Server");
                assert_eq!(color, Some("green".to_string()));
            }
            _ => panic!("Expected component description"),
        }
    }

    #[test]
    fn test_java_ping_with_favicon() {
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": {"online": 5, "max": 20, "sample": null},
            "description": "Test",
            "favicon": "data:image/png;base64,abc123",
            "modinfo": null
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        assert_eq!(
            ping.favicon,
            Some("data:image/png;base64,abc123".to_string())
        );
    }

    #[test]
    fn test_java_ping_with_modinfo() {
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": {"online": 5, "max": 20, "sample": null},
            "description": "Test",
            "favicon": null,
            "modinfo": {"type": "FML", "modList": [{"modid": "testmod", "version": "1.0"}]}
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        assert!(ping.mod_info.is_some());
        let mod_info = ping.mod_info.unwrap();
        assert_eq!(mod_info.name, "FML");
        assert_eq!(mod_info.mod_list.len(), 1);
        assert_eq!(mod_info.mod_list[0].mod_id, "testmod");
        assert_eq!(mod_info.mod_list[0].version, "1.0");
    }

    #[test]
    fn test_java_ping_with_player_sample() {
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": {
                "online": 5,
                "max": 20,
                "sample": [
                    {"name": "Player1", "id": "uuid1"},
                    {"name": "Player2", "id": "uuid2"}
                ]
            },
            "description": "Test",
            "favicon": null,
            "modinfo": null
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        let players = ping.players.as_ref().expect("players should be present");
        assert_eq!(players.sample.as_ref().unwrap().len(), 2);
        assert_eq!(players.sample.as_ref().unwrap()[0].name, "Player1");
    }

    #[test]
    fn test_version_deserialize() {
        let json = json!({"name": "1.20.1", "protocol": 775});
        let version: Version = serde_json::from_value(json).unwrap();
        assert_eq!(version.name, "1.20.1");
        assert_eq!(version.protocol, Some(775));
    }

    #[test]
    fn test_version_deserialize_without_protocol() {
        let json = json!({"name": "1.20.1"});
        let version: Version = serde_json::from_value(json).unwrap();
        assert_eq!(version.name, "1.20.1");
        assert_eq!(version.protocol, None);
    }

    #[test]
    fn test_players_deserialize() {
        let json = json!({"online": 10, "max": 20, "sample": []});
        let players: Players = serde_json::from_value(json).unwrap();
        assert_eq!(players.online, 10);
        assert_eq!(players.max, 20);
        assert!(players.sample.is_some());
    }

    #[test]
    fn test_java_ping_without_players_field() {
        // Regression test: some servers (e.g. Eldium) omit `players` entirely.
        // Used to fail with `missing field 'players'`.
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "description": "A Minecraft Server"
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        assert!(ping.players.is_none());
        assert_eq!(ping.version.name, "1.20.1");
    }

    #[test]
    fn test_java_ping_with_null_players_field() {
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": null,
            "description": "A Minecraft Server"
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        assert!(ping.players.is_none());
    }

    #[test]
    fn test_java_ping_with_players_missing_sample() {
        // `sample` is optional inside `players`.
        let json = json!({
            "version": {"name": "1.20.1", "protocol": 775},
            "players": {"online": 5, "max": 20},
            "description": "Test"
        });

        let ping: JavaPing = serde_json::from_value(json).unwrap();
        let players = ping.players.as_ref().expect("players should be present");
        assert_eq!(players.online, 5);
        assert_eq!(players.max, 20);
        assert!(players.sample.is_none());
    }

    #[test]
    fn test_java_ping_without_players_from_str() {
        // Same as the Eldium failure, but through `from_str` like the pinger does.
        let raw = r#"{"version":{"name":"Eldium","protocol":766},"description":"play.eldium.fr"}"#;
        let ping: JavaPing = serde_json::from_str(raw).unwrap();
        assert!(ping.players.is_none());
        assert_eq!(ping.version.name, "Eldium");
    }

    #[test]
    fn test_maintenance_payload_empty_version_null_modlist() {
        // Real payload from mc.guill.games (maintenance mode):
        // `{"description":{...},"version":{},"modinfo":{"type":"","modList":null}}`
        // Used to fail with `missing field 'name'` at column 97.
        let raw = r#"{"description":{"extra":[{"color":"red","text":"Serveur en maintenance"}],"text":""},"version":{},"modinfo":{"type":"","modList":null}}"#;
        let ping: JavaPing = serde_json::from_str(raw).unwrap();
        assert_eq!(ping.version.name, "");
        assert_eq!(ping.version.protocol, None);
        assert_eq!(ping.description.to_plain_text(), "Serveur en maintenance");
        let mod_info = ping.mod_info.as_ref().expect("modinfo should be present");
        assert!(mod_info.mod_list.is_empty());
    }

    #[test]
    fn test_version_missing_name_defaults() {
        let version: Version = serde_json::from_value(json!({})).unwrap();
        assert_eq!(version.name, "");
        assert_eq!(version.protocol, None);
    }

    #[test]
    fn test_players_online_max_default() {
        let players: Players = serde_json::from_value(json!({})).unwrap();
        assert_eq!(players.online, 0);
        assert_eq!(players.max, 0);
    }

    #[test]
    fn test_java_ping_with_contact_26_4() {
        // Realistic 26.4 payload: `contact` comes from `status-contact-details`.
        let raw = r#"{"version":{"name":"26.4","protocol":778},"players":{"online":3,"max":20},"description":"A Minecraft Server","contact":"admin@example.com"}"#;
        let ping: JavaPing = serde_json::from_str(raw).unwrap();
        assert_eq!(ping.contact.as_deref(), Some("admin@example.com"));
        assert_eq!(ping.version.protocol, Some(778));
    }

    #[test]
    fn test_java_ping_without_contact_defaults_to_none() {
        let raw =
            r#"{"version":{"name":"26.4","protocol":778},"description":"A Minecraft Server"}"#;
        let ping: JavaPing = serde_json::from_str(raw).unwrap();
        assert!(ping.contact.is_none());
    }
}
