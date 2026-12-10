use crate::config::{DEFAULT_PROTOCOL_VERSION, PingConfig, PingConfigBuilder};
use std::time::Duration;

/// Java-edition ping settings: common [`PingConfig`] plus handshake options.
///
/// The `skip_*` flags avoid parsing (and allocating) the heaviest
/// payload fields — useful for fleet scans that only need
/// online/max counts and the MOTD.
///
/// 26.4 handshake params (`id@host`, `host?key=value`) are parsed and
/// re-encoded vanilla-style; see [`set_connection_id`](JavaPingConfigBuilder::set_connection_id).
#[derive(Clone)]
pub struct JavaPingConfig {
    common: PingConfig,
    protocol_version: i32,
    hostname: Option<String>,
    skip_favicon: bool,
    skip_sample: bool,
    connection_params: Vec<(String, String)>,
    send_srv_origin: bool,
    handshake_params: bool,
}

impl JavaPingConfig {
    pub fn builder() -> JavaPingConfigBuilder {
        JavaPingConfigBuilder::new()
    }

    /// Builds from shared [`PingConfig`] settings (timeout, IP filter).
    pub fn from(config: &PingConfig) -> JavaPingConfigBuilder {
        JavaPingConfigBuilder::from(config)
    }

    /// Protocol ID sent in the handshake (default: current supported version).
    pub fn protocol_version(&self) -> i32 {
        self.protocol_version
    }

    pub fn common(&self) -> &PingConfig {
        &self.common
    }

    /// Hostname override sent in the handshake instead of the resolved name.
    pub fn hostname(&self) -> &Option<String> {
        &self.hostname
    }

    /// When `true`, the `favicon` field is skipped while parsing
    /// (saves a ~20–130 KB base64 allocation per server).
    pub fn skip_favicon(&self) -> bool {
        self.skip_favicon
    }

    /// When `true`, the `players.sample` list is skipped while parsing.
    pub fn skip_sample(&self) -> bool {
        self.skip_sample
    }

    /// Extra 26.4 connection properties sent in the handshake host
    /// (`set_connection_id` / `set_connection_property`), in insertion order.
    pub fn connection_params(&self) -> &[(String, String)] {
        &self.connection_params
    }

    /// When `true`, an SRV hit appends `_o=<typed host>:<port>`
    /// to the handshake host (vanilla 26.4 behavior). Defaults to `false`:
    /// some frontends reject suffixed hosts, so plain pings stay
    /// byte-identical to the pre-26.4 path unless opted in.
    pub fn send_srv_origin(&self) -> bool {
        self.send_srv_origin
    }

    /// When `false`, the 26.4 host parsing is bypassed entirely: `ip` and
    /// `hostname` go through the pre-26.4 path verbatim (no `?`/`@`
    /// parsing, no re-encoding, no `_o`). Restores byte-identical 1.0.x
    /// behavior. Defaults to `true`.
    pub fn handshake_params_enabled(&self) -> bool {
        self.handshake_params
    }
}

impl Default for JavaPingConfig {
    fn default() -> Self {
        Self::builder().build()
    }
}

pub struct JavaPingConfigBuilder {
    common: PingConfigBuilder,
    protocol_version: i32,
    hostname: Option<String>,
    skip_favicon: bool,
    skip_sample: bool,
    connection_params: Vec<(String, String)>,
    send_srv_origin: bool,
    handshake_params: bool,
}

impl Default for JavaPingConfigBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl JavaPingConfigBuilder {
    pub fn new() -> Self {
        JavaPingConfigBuilder {
            common: PingConfigBuilder::new(),
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            hostname: None,
            skip_favicon: false,
            skip_sample: false,
            connection_params: Vec::new(),
            send_srv_origin: false,
            handshake_params: true,
        }
    }

    pub fn from(config: &PingConfig) -> Self {
        JavaPingConfigBuilder {
            common: PingConfigBuilder {
                timeout: config.timeout(),
                ip_filter: config.ip_filter().cloned(),
            },
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            hostname: None,
            skip_favicon: false,
            skip_sample: false,
            connection_params: Vec::new(),
            send_srv_origin: false,
            handshake_params: true,
        }
    }

    pub fn set_protocol_version(mut self, protocol_version: i32) -> Self {
        self.protocol_version = protocol_version;
        self
    }

    pub fn set_hostname(mut self, hostname: Option<String>) -> Self {
        self.hostname = hostname;
        self
    }

    pub fn set_timeout(mut self, timeout: Duration) -> Self {
        self.common = self.common.set_timeout(timeout);
        self
    }

    pub fn deny_non_public_ips(mut self) -> Self {
        self.common = self.common.deny_non_public_ips();
        self
    }

    /// Skips the `favicon` field while parsing.
    pub fn skip_favicon(mut self) -> Self {
        self.skip_favicon = true;
        self
    }

    /// Skips the `players.sample` list while parsing.
    pub fn skip_sample(mut self) -> Self {
        self.skip_sample = true;
        self
    }

    /// Sets the 26.4 connection id (`_id` param), matched server-side
    /// against `allowed-connection-ids`. Replaces any previously set id.
    /// Prefer this over hand-writing `?_id=...`: encoding is handled.
    pub fn set_connection_id(mut self, id: impl Into<String>) -> Self {
        self.connection_params.retain(|(k, _)| k != "_id");
        self.connection_params.push(("_id".to_string(), id.into()));
        self
    }

    /// Adds a free 26.4 connection property (`host?key=value`).
    /// Keys starting with `_` are vanilla-reserved and rejected at ping
    /// time (use [`set_connection_id`](Self::set_connection_id) for `_id`,
    /// `set_hostname` for a manual `_o`).
    pub fn set_connection_property(
        mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.connection_params.push((key.into(), value.into()));
        self
    }

    /// Adds several connection properties at once (order preserved).
    pub fn set_connection_properties(
        mut self,
        props: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.connection_params.extend(props);
        self
    }

    /// Clears all builder-provided connection properties.
    pub fn clear_connection_properties(mut self) -> Self {
        self.connection_params.clear();
        self
    }

    /// Appends `_o=<typed host>:<port>` on SRV hits (vanilla 26.4 parity).
    /// Note: exact-match frontends may reject the suffixed host.
    pub fn enable_srv_origin(mut self) -> Self {
        self.send_srv_origin = true;
        self
    }

    /// Stops appending `_o` on SRV hits (the default).
    /// The remaining params are still sent.
    pub fn disable_srv_origin(mut self) -> Self {
        self.send_srv_origin = false;
        self
    }

    /// Bypasses the 26.4 host pipeline entirely: `ip` and `hostname` are
    /// used verbatim as pre-26.4 (no `?`/`@` parsing, no re-encoding, no
    /// `_o`). Escape hatch for byte-identical legacy behavior.
    pub fn disable_handshake_params(mut self) -> Self {
        self.handshake_params = false;
        self
    }

    pub fn build(self) -> JavaPingConfig {
        JavaPingConfig {
            common: self.common.build(),
            hostname: self.hostname,
            protocol_version: self.protocol_version,
            skip_favicon: self.skip_favicon,
            skip_sample: self.skip_sample,
            connection_params: self.connection_params,
            send_srv_origin: self.send_srv_origin,
            handshake_params: self.handshake_params,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_java_ping_config_builder_default() {
        let config = JavaPingConfigBuilder::new().build();
        assert_eq!(config.protocol_version(), DEFAULT_PROTOCOL_VERSION);
        assert_eq!(config.common().timeout(), Duration::from_secs(1));
        assert!(config.hostname().is_none());
    }

    #[test]
    fn test_java_ping_config_builder_custom_protocol() {
        let config = JavaPingConfigBuilder::new()
            .set_protocol_version(765)
            .build();
        assert_eq!(config.protocol_version(), 765);
    }

    #[test]
    fn test_java_ping_config_builder_custom_hostname() {
        let config = JavaPingConfigBuilder::new()
            .set_hostname(Some("custom.example.com".to_string()))
            .build();
        assert_eq!(config.hostname(), &Some("custom.example.com".to_string()));
    }

    #[test]
    fn test_java_ping_config_builder_custom_timeout() {
        let config = JavaPingConfigBuilder::new()
            .set_timeout(Duration::from_secs(5))
            .build();
        assert_eq!(config.common().timeout(), Duration::from_secs(5));
    }

    #[test]
    fn test_java_ping_config_builder_deny_non_public_ips() {
        let config = JavaPingConfigBuilder::new().deny_non_public_ips().build();
        assert!(config.common().ip_filter().is_some());
    }

    #[test]
    fn test_java_ping_config_builder_skip_flags_default_off() {
        let config = JavaPingConfigBuilder::new().build();
        assert!(!config.skip_favicon());
        assert!(!config.skip_sample());
    }

    #[test]
    fn test_java_ping_config_builder_skip_flags() {
        let config = JavaPingConfigBuilder::new()
            .skip_favicon()
            .skip_sample()
            .build();
        assert!(config.skip_favicon());
        assert!(config.skip_sample());
    }

    #[test]
    fn test_java_ping_config_builder_from_ping_config() {
        let base = PingConfigBuilder::new()
            .set_timeout(Duration::from_secs(10))
            .deny_non_public_ips()
            .build();
        let config = JavaPingConfigBuilder::from(&base).build();
        assert_eq!(config.common().timeout(), Duration::from_secs(10));
        assert!(config.common().ip_filter().is_some());
    }

    #[test]
    fn test_java_ping_config_builder_chaining() {
        let config = JavaPingConfigBuilder::new()
            .set_protocol_version(766)
            .set_hostname(Some("test.com".to_string()))
            .set_timeout(Duration::from_millis(500))
            .deny_non_public_ips()
            .build();
        assert_eq!(config.protocol_version(), 766);
        assert_eq!(config.hostname(), &Some("test.com".to_string()));
        assert_eq!(config.common().timeout(), Duration::from_millis(500));
        assert!(config.common().ip_filter().is_some());
    }

    #[test]
    fn test_java_ping_config_default() {
        let config = JavaPingConfig::default();
        assert_eq!(config.protocol_version(), DEFAULT_PROTOCOL_VERSION);
        assert_eq!(config.common().timeout(), Duration::from_secs(1));
    }

    #[test]
    fn test_java_ping_config_connection_params_default() {
        let config = JavaPingConfigBuilder::new().build();
        assert!(config.connection_params().is_empty());
        assert!(!config.send_srv_origin());
        assert!(config.handshake_params_enabled());
    }

    #[test]
    fn test_java_ping_config_set_connection_id_upserts() {
        let config = JavaPingConfigBuilder::new()
            .set_connection_id("a")
            .set_connection_id("b")
            .build();
        assert_eq!(
            config.connection_params(),
            &[("_id".to_string(), "b".to_string())]
        );
    }

    #[test]
    fn test_java_ping_config_connection_properties_order() {
        let config = JavaPingConfigBuilder::new()
            .set_connection_property("b", "2")
            .set_connection_property("a", "1")
            .set_connection_properties([("c".to_string(), "3".to_string())])
            .build();
        assert_eq!(
            config.connection_params(),
            &[
                ("b".to_string(), "2".to_string()),
                ("a".to_string(), "1".to_string()),
                ("c".to_string(), "3".to_string()),
            ]
        );
    }

    #[test]
    fn test_java_ping_config_clear_and_disable_switches() {
        let config = JavaPingConfigBuilder::new()
            .set_connection_id("a")
            .clear_connection_properties()
            .disable_srv_origin()
            .disable_handshake_params()
            .build();
        assert!(config.connection_params().is_empty());
        assert!(!config.send_srv_origin());
        assert!(!config.handshake_params_enabled());
    }

    #[test]
    fn test_java_ping_config_enable_srv_origin() {
        let config = JavaPingConfigBuilder::new().enable_srv_origin().build();
        assert!(config.send_srv_origin());
    }
}
