use serde::{Deserialize, Serialize};

/// Server MOTD: either a legacy plain string or a JSON chat component.
#[derive(Serialize)]
#[serde(untagged)]
pub enum Description {
    Plain(String),
    Component(TextComponent),
}

impl Default for Description {
    fn default() -> Self {
        Description::Plain(String::new())
    }
}

impl Description {
    /// Renders the MOTD as plain text (formatting codes stripped).
    pub fn to_plain_text(&self) -> String {
        match self {
            Description::Plain(s) => s.clone(),
            Description::Component(c) => c.to_plain_text(),
        }
    }
}

/// A JSON chat component: object, raw string, or nested array.
#[derive(Serialize)]
#[serde(untagged)]
pub enum TextComponent {
    Object {
        text: String,

        #[serde(skip_serializing_if = "Option::is_none")]
        hat: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        player: Option<PlayerField>,
        #[serde(skip_serializing_if = "Option::is_none")]
        shadow_color: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        atlas: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        sprite: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        bold: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        strikethrough: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        obfuscated: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        italic: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        underlined: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        font: Option<String>,

        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        extra: Option<Vec<TextComponent>>,
    },
    String(String),
    Array(Vec<TextComponent>),
}

impl TextComponent {
    /// Renders the component (and nested `extra`) as plain text.
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        self.write_plain_text(&mut out);
        out
    }

    fn write_plain_text(&self, out: &mut String) {
        match self {
            TextComponent::String(s) => out.push_str(s),
            TextComponent::Array(items) => {
                for item in items {
                    item.write_plain_text(out);
                }
            }
            TextComponent::Object { text, extra, .. } => {
                out.push_str(text);
                if let Some(extra) = extra {
                    for item in extra {
                        item.write_plain_text(out);
                    }
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum PlayerField {
    Name(String),
    Full(Player),
}

#[derive(Serialize, Deserialize)]
pub struct Player {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Vec<Property>>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Property {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_description_to_plain_text_plain() {
        let description = Description::Plain("A Minecraft Server".to_string());
        assert_eq!(description.to_plain_text(), "A Minecraft Server");
    }

    #[test]
    fn test_description_to_plain_text_component_with_extra() {
        let json = json!({
            "text": "Hello ",
            "color": "green",
            "extra": [{"text": "World"}, ["!", {"text": "!"}]]
        });
        let component: TextComponent = serde_json::from_value(json).unwrap();
        let description = Description::Component(component);
        assert_eq!(description.to_plain_text(), "Hello World!!");
    }

    #[test]
    fn test_text_component_to_plain_text_string_variant() {
        let component = TextComponent::String("simple".to_string());
        assert_eq!(component.to_plain_text(), "simple");
    }

    #[test]
    fn test_description_serialize_keeps_content_shape() {
        let plain = Description::Plain("hi".to_string());
        assert_eq!(serde_json::to_value(&plain).unwrap(), json!("hi"));

        let component = Description::Component(TextComponent::Object {
            text: "hi".to_string(),
            hat: None,
            player: None,
            shadow_color: None,
            atlas: None,
            sprite: None,
            bold: None,
            strikethrough: None,
            obfuscated: None,
            italic: None,
            underlined: None,
            font: None,
            color: Some("green".to_string()),
            extra: None,
        });
        assert_eq!(
            serde_json::to_value(&component).unwrap(),
            json!({"text": "hi", "color": "green"})
        );
    }
}
