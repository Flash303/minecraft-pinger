//! How the status JSON becomes the types of [`model`](super::model) and
//! [`component`](super::component): everything `derive` alone cannot express.
//!
//! Real servers send all sorts of payloads, so these helpers accept the known
//! odd shapes instead of failing the whole ping.

use super::component::{Description, PlayerField, TextComponent};
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;

impl<'de> Deserialize<'de> for Description {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match TextComponent::deserialize(deserializer)? {
            TextComponent::String(text) => Description::Plain(text),
            component => Description::Component(component),
        })
    }
}

// Hand-written on purpose: components are nested, and `#[serde(untagged)]`
// would copy the remaining tree again at every level. A hostile 1 MB MOTD then
// takes over 500 ms to parse instead of about 15 ms.
impl<'de> Deserialize<'de> for TextComponent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(TextComponentVisitor)
    }
}

struct TextComponentVisitor;

impl<'de> Visitor<'de> for TextComponentVisitor {
    type Value = TextComponent;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a string, map or sequence")
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<Self::Value, E> {
        Ok(TextComponent::String(text.to_owned()))
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        let object = ComponentObject::deserialize(MapAccessDeserializer::new(map))?;
        Ok(object.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        let items = Vec::deserialize(SeqAccessDeserializer::new(seq))?;
        Ok(TextComponent::Array(items))
    }
}

/// JSON shape of [`TextComponent::Object`].
#[derive(Deserialize, Default)]
#[serde(default)]
struct ComponentObject {
    text: String,
    #[serde(deserialize_with = "lenient_bool")]
    hat: Option<bool>,
    player: Option<PlayerField>,
    #[serde(alias = "shadowColor")]
    shadow_color: Option<i32>,
    atlas: Option<String>,
    sprite: Option<String>,
    #[serde(deserialize_with = "lenient_bool")]
    bold: Option<bool>,
    #[serde(deserialize_with = "lenient_bool")]
    strikethrough: Option<bool>,
    #[serde(deserialize_with = "lenient_bool")]
    obfuscated: Option<bool>,
    #[serde(deserialize_with = "lenient_bool")]
    italic: Option<bool>,
    #[serde(deserialize_with = "lenient_bool")]
    underlined: Option<bool>,
    font: Option<String>,
    color: Option<String>,
    extra: Option<Vec<TextComponent>>,
}

impl From<ComponentObject> for TextComponent {
    fn from(raw: ComponentObject) -> Self {
        TextComponent::Object {
            text: raw.text,
            hat: raw.hat,
            player: raw.player,
            shadow_color: raw.shadow_color,
            atlas: raw.atlas,
            sprite: raw.sprite,
            bold: raw.bold,
            strikethrough: raw.strikethrough,
            obfuscated: raw.obfuscated,
            italic: raw.italic,
            underlined: raw.underlined,
            font: raw.font,
            color: raw.color,
            extra: raw.extra,
        }
    }
}

/// Chat flags: some servers send `"true"`/`"false"` or 0/1 instead of booleans.
fn lenient_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flag {
        Bool(bool),
        Number(u8),
        Text(String),
    }

    let Some(flag) = Option::<Flag>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let value = match flag {
        Flag::Bool(value) => Some(value),
        Flag::Number(0) => Some(false),
        Flag::Number(1) => Some(true),
        Flag::Number(_) => None,
        Flag::Text(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
    };
    value
        .map(Some)
        .ok_or_else(|| D::Error::custom("expected a boolean, \"true\"/\"false\" or 0/1"))
}

/// Optional extras (favicon, player sample): a value of the wrong type becomes
/// `None` instead of failing the whole ping. The content itself is not checked.
pub(super) fn valid_or_none<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Lenient<T> {
        Valid(T),
        Invalid(IgnoredAny),
    }

    Ok(match Lenient::deserialize(deserializer)? {
        Lenient::Valid(value) => Some(value),
        Lenient::Invalid(_) => None,
    })
}

/// Reads an explicit `null` as the default value.
pub(super) fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java::model::JavaPing;
    use serde_json::json;

    #[test]
    fn test_text_component_string_variant() {
        let json = json!("simple string");
        let component: TextComponent = serde_json::from_value(json).unwrap();

        match component {
            TextComponent::String(s) => assert_eq!(s, "simple string"),
            _ => panic!("Expected string variant"),
        }
    }

    #[test]
    fn test_text_component_array_variant() {
        let json = json!([{"text": "part1"}, {"text": "part2"}]);
        let component: TextComponent = serde_json::from_value(json).unwrap();

        match component {
            TextComponent::Array(arr) => {
                assert_eq!(arr.len(), 2);
                match &arr[0] {
                    TextComponent::Object { text, .. } => assert_eq!(text, "part1"),
                    _ => panic!("Expected object"),
                }
            }
            _ => panic!("Expected array variant"),
        }
    }

    #[test]
    fn test_description_empty_object() {
        let description: Description = serde_json::from_value(json!({})).unwrap();
        match description {
            Description::Component(TextComponent::Object { text, .. }) => {
                assert_eq!(text, "")
            }
            _ => panic!("Expected component with empty text"),
        }
    }

    #[test]
    fn test_description_ignores_unknown_fields() {
        let description: Description =
            serde_json::from_value(json!({"text": "a", "unknown": 1})).unwrap();
        match description {
            Description::Component(TextComponent::Object { text, .. }) => assert_eq!(text, "a"),
            _ => panic!("Expected component"),
        }
    }

    #[test]
    fn test_description_rejects_duplicate_field() {
        let result: Result<Description, _> = serde_json::from_str(r#"{"text": "a", "text": "b"}"#);
        assert!(result.is_err());
    }

    #[test]
    fn test_description_rejects_scalars() {
        for raw in ["5", "true", "null"] {
            let result: Result<Description, _> = serde_json::from_str(raw);
            assert!(result.is_err(), "expected error for {raw}");
        }
    }

    #[test]
    fn test_description_rejects_null_text() {
        let result: Result<Description, _> = serde_json::from_str(r#"{"text": null}"#);
        assert!(result.is_err());
    }

    #[test]
    fn test_description_accepts_padded_string() {
        let description: Description = serde_json::from_str(r#"  "hi"  "#).unwrap();
        assert!(matches!(description, Description::Plain(s) if s == "hi"));
    }

    #[test]
    fn test_description_nested_mixed_extra() {
        let description: Description = serde_json::from_value(json!({
            "text": "a",
            "extra": ["b", {"text": "c"}, ["d"]]
        }))
        .unwrap();
        assert_eq!(description.to_plain_text(), "abcd");
    }

    #[test]
    fn test_description_shadow_color_alias() {
        let description: Description =
            serde_json::from_value(json!({"text": "a", "shadowColor": 1})).unwrap();
        match description {
            Description::Component(TextComponent::Object { shadow_color, .. }) => {
                assert_eq!(shadow_color, Some(1))
            }
            _ => panic!("Expected component"),
        }
    }

    fn bool_flag(description: &Description, flag: &str) -> Option<bool> {
        match description {
            Description::Component(TextComponent::Object {
                hat,
                bold,
                strikethrough,
                obfuscated,
                italic,
                underlined,
                ..
            }) => match flag {
                "hat" => *hat,
                "bold" => *bold,
                "strikethrough" => *strikethrough,
                "obfuscated" => *obfuscated,
                "italic" => *italic,
                "underlined" => *underlined,
                _ => panic!("unknown flag {flag}"),
            },
            _ => panic!("Expected component"),
        }
    }

    #[test]
    fn test_description_bool_flags_accept_string_forms() {
        // Regression test: some servers send `"bold": "false"` (string)
        // instead of a boolean, which used to fail with
        // `invalid type: string "false", expected a boolean`.
        for flag in [
            "hat",
            "bold",
            "strikethrough",
            "obfuscated",
            "italic",
            "underlined",
        ] {
            for (raw, expected) in [
                ("true", Some(true)),
                ("false", Some(false)),
                ("\"true\"", Some(true)),
                ("\"false\"", Some(false)),
                ("\"TRUE\"", Some(true)),
                ("\"False\"", Some(false)),
                ("\"1\"", Some(true)),
                ("\"0\"", Some(false)),
                ("1", Some(true)),
                ("0", Some(false)),
                ("null", None),
            ] {
                let json = format!(r#"{{"text": "a", "{flag}": {raw}}}"#);
                let description: Description = serde_json::from_str(&json)
                    .unwrap_or_else(|e| panic!("flag {flag} raw {raw} should parse: {e}"));
                assert_eq!(
                    bool_flag(&description, flag),
                    expected,
                    "flag {flag} raw {raw}"
                );
            }
        }
    }

    #[test]
    fn test_description_bool_flags_keep_real_booleans() {
        let description: Description =
            serde_json::from_value(json!({"text": "a", "bold": true, "italic": false})).unwrap();
        assert_eq!(bool_flag(&description, "bold"), Some(true));
        assert_eq!(bool_flag(&description, "italic"), Some(false));
        assert_eq!(bool_flag(&description, "underlined"), None);
    }

    #[test]
    fn test_description_bool_flags_reject_garbage() {
        for raw in ["\"yes\"", "\"\"", "2", "[]", "{}"] {
            let json = format!(r#"{{"text": "a", "bold": {raw}}}"#);
            let result: Result<Description, _> = serde_json::from_str(&json);
            assert!(result.is_err(), "expected error for bold={raw}");
        }
    }

    #[test]
    fn test_java_ping_with_string_bool_in_description() {
        // End-to-end shape: full status payload with a string flag inside
        // the MOTD component must not fail the whole ping.
        let raw = r#"{"version":{"name":"1.20.1","protocol":775},"players":{"online":0,"max":20},"description":{"text":"Hi","bold":"false"}}"#;
        let ping: JavaPing = serde_json::from_str(raw).unwrap();
        assert_eq!(ping.description.to_plain_text(), "Hi");
    }

    #[test]
    fn test_favicon_keeps_any_text() {
        for text in ["data:image/png;base64,abc", "not base64 at all !!", ""] {
            let ping: JavaPing = serde_json::from_value(json!({"favicon": text})).unwrap();
            assert_eq!(ping.favicon.as_deref(), Some(text));
        }
    }

    #[test]
    fn test_wrongly_typed_extras_do_not_fail_the_ping() {
        for value in [json!(null), json!(42), json!({"a": 1}), json!([1, 2])] {
            let ping: JavaPing = serde_json::from_value(json!({
                "players": {"online": 5, "max": 20, "sample": value},
                "favicon": value
            }))
            .unwrap();
            assert!(ping.favicon.is_none(), "favicon={value}");
            let players = ping.players.unwrap();
            assert!(players.sample.is_none(), "sample={value}");
            assert_eq!(players.online, 5);
        }
    }
}
