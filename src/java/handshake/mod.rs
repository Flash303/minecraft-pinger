//! Host sent in the handshake.
//!
//! Since 26.4 the host can carry params: `host?key=value&flag`, with
//! `id@host` as a shorthand for `host?_id=id`. They come from the address,
//! from `set_hostname` and from the config, and are merged here.

mod encoding;
mod host;

use crate::error::PingError;
use crate::java::config::JavaPingConfig;
pub(crate) use host::HandshakeHost;

/// Connection id, matched by the server against `allowed-connection-ids`.
pub(super) const ID_KEY: &str = "_id";
/// `<typed host>:<typed port>`, tells the server which address led to the SRV.
const ORIGIN_KEY: &str = "_o";

/// Reads an address given by the user, params included unless the config
/// disables them.
pub(crate) fn read_host(raw: &str, config: &JavaPingConfig) -> Result<HandshakeHost, PingError> {
    if config.handshake_params_enabled() {
        HandshakeHost::parse(raw)
    } else {
        Ok(HandshakeHost::verbatim(raw))
    }
}

/// Builds the host to send: `set_hostname` first, then the SRV name, then
/// the typed host.
pub(crate) fn build_handshake_host(
    typed: &HandshakeHost,
    typed_port: u16,
    srv_name: Option<&str>,
    config: &JavaPingConfig,
) -> Result<String, PingError> {
    let forced = config
        .hostname()
        .as_deref()
        .map(|hostname| read_host(hostname, config))
        .transpose()?;

    let base = match (&forced, srv_name) {
        (Some(forced), _) => &forced.base,
        (None, Some(srv_name)) => srv_name,
        (None, None) => &typed.base,
    };
    let mut host = HandshakeHost::verbatim(base);

    if config.handshake_params_enabled() {
        check_reserved_keys(config.connection_params())?;

        let forced_params = forced.as_ref().map_or(&[][..], |forced| &forced.params);
        host.params = merge_params([&typed.params, forced_params, config.connection_params()]);

        let has_origin = host.params.iter().any(|(key, _)| key == ORIGIN_KEY);
        if config.send_srv_origin() && srv_name.is_some() && !has_origin {
            let origin = format!("{}:{typed_port}", typed.base);
            host.params.push((ORIGIN_KEY.to_owned(), origin));
        }
    }

    Ok(host.to_string())
}

/// Joins the params in order. Only the last `_id` is kept, so the sources
/// go from the lowest to the highest priority.
fn merge_params(sources: [&[(String, String)]; 3]) -> Vec<(String, String)> {
    let params = sources.concat();
    let last_id = params.iter().rposition(|(key, _)| key == ID_KEY);

    params
        .into_iter()
        .enumerate()
        .filter(|(i, (key, _))| key != ID_KEY || Some(*i) == last_id)
        .map(|(_, param)| param)
        .collect()
}

/// The config builder cannot fail, so its `_` keys are checked at ping time.
fn check_reserved_keys(params: &[(String, String)]) -> Result<(), PingError> {
    match params
        .iter()
        .find(|(key, _)| key.starts_with('_') && key != ID_KEY)
    {
        Some((key, _)) => Err(PingError::InvalidConnectionProperty(key.clone())),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java::config::JavaPingConfigBuilder;

    const SRV: Option<&str> = Some("srv.example.net");

    fn builder() -> JavaPingConfigBuilder {
        JavaPingConfig::builder()
    }

    fn build(typed: &str, srv_name: Option<&str>, config: JavaPingConfigBuilder) -> String {
        let config = config.build();
        let typed = read_host(typed, &config).unwrap();
        build_handshake_host(&typed, 25565, srv_name, &config).unwrap()
    }

    #[test]
    fn test_base_priority() {
        let forced = || builder().set_hostname(Some("forced.local".to_string()));

        assert_eq!(build("mc.example.com", None, builder()), "mc.example.com");
        assert_eq!(build("mc.example.com", SRV, builder()), "srv.example.net");
        assert_eq!(build("mc.example.com", SRV, forced()), "forced.local");
    }

    #[test]
    fn test_params_follow_source_order() {
        let config = builder()
            .set_hostname(Some("forced.local?_id=x".to_string()))
            .set_connection_property("region", "eu");
        assert_eq!(
            build("h?mode=hardcore", None, config),
            "forced.local?mode=hardcore&_id=x&region=eu"
        );
    }

    #[test]
    fn test_last_id_wins() {
        let forced = || builder().set_hostname(Some("h2?_id=forced".to_string()));

        assert_eq!(build("a@h?_id=b", None, builder()), "h?_id=b");
        assert_eq!(build("h?_id=a&_id=b", None, builder()), "h?_id=b");
        assert_eq!(build("a@h", None, forced()), "h2?_id=forced");
        assert_eq!(
            build("a@h", None, forced().set_connection_id("config")),
            "h2?_id=config"
        );
    }

    #[test]
    fn test_same_id_is_sent_once() {
        let config = builder().set_connection_id("alpha");
        assert_eq!(build("alpha@h", None, config), "h?_id=alpha");
        assert_eq!(build("a@h?_id=a", None, builder()), "h?_id=a");
    }

    #[test]
    fn test_origin_is_opt_in() {
        let typed = "mc.example.com?_id=alpha";
        assert_eq!(build(typed, SRV, builder()), "srv.example.net?_id=alpha");
        assert_eq!(
            build(typed, SRV, builder().enable_srv_origin()),
            "srv.example.net?_id=alpha&_o=mc.example.com%3A25565"
        );
    }

    #[test]
    fn test_origin_needs_srv() {
        let config = builder().enable_srv_origin();
        assert_eq!(build("mc.example.com", None, config), "mc.example.com");
    }

    #[test]
    fn test_manual_origin_is_kept() {
        let config = builder().enable_srv_origin();
        assert_eq!(
            build("mc.example.com?_o=keep", SRV, config),
            "srv.example.net?_o=keep"
        );
    }

    #[test]
    fn test_reserved_config_key_is_rejected() {
        let config = builder().set_connection_property("_admin", "x").build();
        let typed = read_host("mc.example.com", &config).unwrap();
        assert!(matches!(
            build_handshake_host(&typed, 25565, None, &config),
            Err(PingError::InvalidConnectionProperty(key)) if key == "_admin"
        ));
    }

    #[test]
    fn test_disabled_params_send_everything_verbatim() {
        let disabled = || {
            builder()
                .disable_handshake_params()
                .enable_srv_origin()
                .set_connection_property("_admin", "x")
        };
        assert_eq!(build("a@h?b c", None, disabled()), "a@h?b c");
        assert_eq!(build("a@h?b c", SRV, disabled()), "srv.example.net");
        assert_eq!(
            build(
                "h",
                SRV,
                disabled().set_hostname(Some("x@forced?y z".to_string()))
            ),
            "x@forced?y z"
        );
    }
}
