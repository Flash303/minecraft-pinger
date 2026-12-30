use crate::MinecraftPinger;
use crate::common::dns::{ServerAddr, resolve_filtered_addrs};
use crate::common::protocol::read_string;
use crate::error::PingError;
use crate::java::config::JavaPingConfig;
use crate::java::handshake::{MAX_HANDSHAKE_HOST_LEN, finalize_handshake_host, parse_host_input};
use crate::java::model::JavaPing;
use crate::java::protocol::{read_packet, write_ping_handshake, write_ping_request};
use bytes::BytesMut;
use log::debug;
use std::borrow::Cow;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::{Instant as TokioInstant, timeout_at};

impl MinecraftPinger {
    /// Pings a Java-edition server (status handshake + request).
    ///
    /// Resolves `_minecraft._tcp.<host>` SRV first, falls back to A/AAAA,
    /// applies the configured IP filter, then reports `latency` (ms) and
    /// the address actually connected to. The whole call is bounded by
    /// a single deadline derived from the configured timeout.
    pub async fn ping_java_server(
        &self,
        ip: &str,
        port: u16,
        config: &JavaPingConfig,
    ) -> Result<JavaPing, PingError> {
        let deadline = TokioInstant::now() + config.common().timeout();
        self.ping_java_server_internal(ip, port, config, deadline)
            .await
    }

    async fn ping_java_server_internal(
        &self,
        ip: &str,
        port: u16,
        config: &JavaPingConfig,
        deadline: TokioInstant,
    ) -> Result<JavaPing, PingError> {
        debug!("Pinging server {}:{}", ip, port);

        let params_enabled = config.handshake_params_enabled();
        let parsed_ip = if params_enabled {
            Some(parse_host_input(ip)?)
        } else {
            None
        };

        let dns_host = parsed_ip.as_ref().map_or(ip, |input| input.base.as_str());

        let servers = timeout_at(
            deadline,
            resolve_filtered_addrs(self, dns_host, port, "tcp", config.common().ip_filter()),
        )
        .await??;

        let (mut stream, server) = timeout_at(deadline, connect_first(&servers)).await??;
        let _ = stream.set_nodelay(true);
        debug!("Stream connected to {}", server.addr);

        let start_time = Instant::now();

        // Merge order on the wire: address, forced host, builder, auto
        // `_o` last; SRV target becomes the base. Disabled mode sends the
        // pre-26.4 verbatim host.
        // Hoisted so the merged `Cow` can borrow it.
        let forced = if params_enabled {
            config
                .hostname()
                .as_deref()
                .map(parse_host_input)
                .transpose()?
        } else {
            None
        };

        let handshake_host: Cow<'_, str> = if params_enabled {
            finalize_handshake_host(
                parsed_ip.as_ref().expect("parsed when enabled"),
                server.srv_name.as_deref(),
                forced.as_ref(),
                config.connection_params(),
                config.send_srv_origin(),
                port,
            )?
        } else {
            Cow::Borrowed(
                config
                    .hostname()
                    .as_deref()
                    .or(server.srv_name.as_deref())
                    .unwrap_or(ip),
            )
        };

        if handshake_host.len() > MAX_HANDSHAKE_HOST_LEN {
            return Err(PingError::HandshakeHostTooLong {
                len: handshake_host.len(),
            });
        }

        let mut buffer = BytesMut::with_capacity(256);
        write_ping_handshake(
            &mut buffer,
            &handshake_host,
            &server.addr.port(),
            &config.protocol_version(),
        )?;
        write_ping_request(&mut buffer);

        timeout_at(deadline, stream.write_all(&buffer.freeze()))
            .await?
            .map_err(|_| PingError::SendPacket)?;
        debug!("Stream all packets !");

        let mut packet = timeout_at(deadline, read_packet(&mut stream)).await??;
        debug!("Received Packet ID: {}", packet.id());

        let json = read_string(&mut packet.data)?;
        let latency = start_time.elapsed().as_millis() as u32;

        let mut ping = parse_status(&json, config)?;
        ping.latency = latency;
        ping.connected_addr = Some(server.addr);
        Ok(ping)
    }
}

/// Tries the addresses in order and returns the first that accepts, so the
/// handshake can carry the SRV name of the server actually reached.
async fn connect_first(servers: &[ServerAddr]) -> Result<(TcpStream, &ServerAddr), PingError> {
    for server in servers {
        match TcpStream::connect(server.addr).await {
            Ok(stream) => return Ok((stream, server)),
            Err(e) => debug!("Connection to {} failed: {}", server.addr, e),
        }
    }
    Err(PingError::ConnectionRefused)
}

fn parse_status(json: &str, config: &JavaPingConfig) -> Result<JavaPing, PingError> {
    let mut ping: JavaPing = serde_json::from_str(json)?;
    if config.skip_favicon() {
        ping.favicon = None;
    }
    if config.skip_sample()
        && let Some(players) = &mut ping.players
    {
        players.sample = None;
    }
    Ok(ping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::protocol::{read_var_int, write_string, write_var_int};
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    const STATUS_BODY: &str = "{\"version\":{\"name\":\"1.20.1\",\"protocol\":775},\"players\":{\"online\":5,\"max\":20,\"sample\":[{\"name\":\"Player1\",\"id\":\"uuid1\"}]},\"description\":\"Test\",\"favicon\":\"data:image/png;base64,abc123\"}";

    async fn fake_server(listener: TcpListener, pings: usize) {
        fake_server_with_body(listener, pings, STATUS_BODY).await;
    }

    async fn fake_server_with_body(listener: TcpListener, pings: usize, body: &'static str) {
        for _ in 0..pings {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = socket.read(&mut buf).await.unwrap();

            let mut payload = BytesMut::new();
            write_var_int(&mut payload, 0);
            write_string(&mut payload, body);
            let mut response = BytesMut::new();
            write_var_int(&mut response, payload.len() as i32);
            response.extend_from_slice(&payload);
            socket.write_all(&response.freeze()).await.unwrap();
        }
    }

    /// Decodes the first (handshake) packet bytes into
    /// `(protocol, host, port)` as sent on the wire.
    fn decode_handshake(mut data: &[u8]) -> (i32, String, u16) {
        let _len = read_var_int(&mut data).unwrap();
        assert_eq!(read_var_int(&mut data).unwrap(), 0x00);
        let protocol = read_var_int(&mut data).unwrap();
        let host_len = read_var_int(&mut data).unwrap() as usize;
        let host = String::from_utf8(data[..host_len].to_vec()).unwrap();
        let port = u16::from_be_bytes([data[host_len], data[host_len + 1]]);
        (protocol, host, port)
    }

    /// Reads socket bytes until the first full packet arrived.
    async fn read_handshake_packet(socket: &mut TcpStream) -> Vec<u8> {
        let mut buf = Vec::with_capacity(512);
        let mut tmp = [0u8; 2048];
        for _ in 0..8 {
            let n = socket.read(&mut tmp).await.unwrap();
            assert!(n > 0, "connection closed before handshake arrived");
            buf.extend_from_slice(&tmp[..n]);
            let mut probe: &[u8] = &buf;
            if let Ok(len) = read_var_int(&mut probe)
                && probe.len() >= len as usize
            {
                break;
            }
        }
        buf
    }

    async fn fake_server_capture(
        listener: TcpListener,
        body: &'static str,
        captured: Arc<Mutex<Vec<(i32, String, u16)>>>,
    ) {
        let (mut socket, _) = listener.accept().await.unwrap();
        let raw = read_handshake_packet(&mut socket).await;
        captured.lock().unwrap().push(decode_handshake(&raw));

        let mut payload = BytesMut::new();
        write_var_int(&mut payload, 0);
        write_string(&mut payload, body);
        let mut response = BytesMut::new();
        write_var_int(&mut response, payload.len() as i32);
        response.extend_from_slice(&payload);
        socket.write_all(&response.freeze()).await.unwrap();
    }

    /// Pings a capture fake server, asserting the status still parses and
    /// the handshake port matches. Returns the handshake `(protocol, host, port)`.
    async fn ping_capture(ip: &str, config: &JavaPingConfig) -> (i32, String, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let captured: Arc<Mutex<Vec<(i32, String, u16)>>> = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn(fake_server_capture(
            listener,
            STATUS_BODY,
            Arc::clone(&captured),
        ));

        let pinger = MinecraftPinger::new().unwrap();
        let res = pinger.ping_java_server(ip, port, config).await.unwrap();
        assert_eq!(res.version.name, "1.20.1");

        let handshake = captured.lock().unwrap().pop().unwrap();
        assert_eq!(handshake.2, port);
        handshake
    }

    #[tokio::test]
    async fn connect_first_returns_the_server_reached() {
        let named = |addr, name: &str| ServerAddr {
            addr,
            srv_name: Some(name.to_string()),
        };
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mc1 = named(listener1.local_addr().unwrap(), "mc1.example.com");
        let mc2 = named(listener2.local_addr().unwrap(), "mc2.example.com");
        // Nothing can listen on port 0.
        let down = named("127.0.0.1:0".parse().unwrap(), "down.example.com");

        let both_up = [mc1.clone(), mc2.clone()];
        assert_eq!(connect_first(&both_up).await.unwrap().1, &mc1);

        let first_down = [down.clone(), mc2.clone()];
        assert_eq!(connect_first(&first_down).await.unwrap().1, &mc2);

        assert!(matches!(
            connect_first(&[down]).await,
            Err(PingError::ConnectionRefused)
        ));
    }

    #[test]
    fn parse_status_drops_only_skipped_fields() {
        const WITH_PLAYERS: &str = r#"{"version":{"name":"26.4","protocol":778},"players":{"online":3,"max":20,"sample":[{"name":"Player1","id":"uuid1"}]},"description":"Test","favicon":"icon","contact":"discord.gg/example"}"#;
        const WITHOUT_PLAYERS: &str = r#"{"version":{"name":"26.4","protocol":778},"description":"Test","favicon":"icon","contact":"discord.gg/example"}"#;

        for (skip_favicon, skip_sample) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut builder = JavaPingConfig::builder();
            if skip_favicon {
                builder = builder.skip_favicon();
            }
            if skip_sample {
                builder = builder.skip_sample();
            }
            let config = builder.build();

            for body in [WITH_PLAYERS, WITHOUT_PLAYERS] {
                let ping = parse_status(body, &config).unwrap();
                assert_eq!(ping.favicon.is_none(), skip_favicon);
                assert_eq!(ping.version.name, "26.4");
                assert_eq!(ping.contact.as_deref(), Some("discord.gg/example"));
                assert_eq!(ping.players.is_some(), body == WITH_PLAYERS);
                if let Some(players) = ping.players {
                    assert_eq!(players.online, 3);
                    assert_eq!(players.sample.is_none(), skip_sample);
                }
            }
        }
    }

    #[tokio::test]
    async fn ping_loopback_skip_flags() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(fake_server(listener, 4));

        let pinger = MinecraftPinger::new().unwrap();

        let full = pinger
            .ping_java_server("127.0.0.1", port, &JavaPingConfig::default())
            .await
            .unwrap();
        assert!(full.favicon.is_some());
        assert_eq!(
            full.players
                .as_ref()
                .expect("players should be present")
                .sample
                .as_ref()
                .unwrap()
                .len(),
            1
        );

        let no_favicon = pinger
            .ping_java_server(
                "127.0.0.1",
                port,
                &JavaPingConfig::builder().skip_favicon().build(),
            )
            .await
            .unwrap();
        assert!(no_favicon.favicon.is_none());
        assert!(
            no_favicon
                .players
                .as_ref()
                .expect("players should be present")
                .sample
                .is_some()
        );

        let no_sample = pinger
            .ping_java_server(
                "127.0.0.1",
                port,
                &JavaPingConfig::builder().skip_sample().build(),
            )
            .await
            .unwrap();
        assert!(no_sample.favicon.is_some());
        assert!(
            no_sample
                .players
                .as_ref()
                .expect("players should be present")
                .sample
                .is_none()
        );

        let neither = pinger
            .ping_java_server(
                "127.0.0.1",
                port,
                &JavaPingConfig::builder()
                    .skip_favicon()
                    .skip_sample()
                    .build(),
            )
            .await
            .unwrap();
        assert!(neither.favicon.is_none());
        assert!(
            neither
                .players
                .as_ref()
                .expect("players should be present")
                .sample
                .is_none()
        );
        assert_eq!(neither.version.name, "1.20.1");
    }

    const STATUS_BODY_NO_PLAYERS: &str =
        "{\"version\":{\"name\":\"Eldium\",\"protocol\":766},\"description\":\"play.eldium.fr\"}";

    #[tokio::test]
    async fn ping_loopback_handshake_params() {
        // Plain literal: verbatim host, no params.
        let (_, host, _) = ping_capture("127.0.0.1", &JavaPingConfig::default()).await;
        assert_eq!(host, "127.0.0.1");

        // `?` form travels in the handshake; DNS sees the bare base.
        let (_, host, _) = ping_capture("127.0.0.1?_id=alpha", &JavaPingConfig::default()).await;
        assert_eq!(host, "127.0.0.1?_id=alpha");

        // `@` form is normalized to `?_id=`.
        let (_, host, _) = ping_capture("alpha@127.0.0.1", &JavaPingConfig::default()).await;
        assert_eq!(host, "127.0.0.1?_id=alpha");

        // `?` wins over `@`.
        let (_, host, _) = ping_capture("aaa@127.0.0.1?_id=bbb", &JavaPingConfig::default()).await;
        assert_eq!(host, "127.0.0.1?_id=bbb");

        // Builder helpers are vanilla-encoded (`+` for space).
        let cfg = JavaPingConfig::builder()
            .set_connection_id("b1")
            .set_connection_property("region", "eu west")
            .build();
        let (_, host, _) = ping_capture("127.0.0.1", &cfg).await;
        assert_eq!(host, "127.0.0.1?_id=b1&region=eu+west");

        // Builder `_id` wins; shadowed ids are dropped, never duplicated.
        let cfg = JavaPingConfig::builder().set_connection_id("cfg").build();
        let (_, host, _) = ping_capture("aaa@127.0.0.1?_id=addr", &cfg).await;
        assert_eq!(host, "127.0.0.1?_id=cfg");

        // `set_hostname` base wins; params merge in source order.
        let cfg = JavaPingConfig::builder()
            .set_hostname(Some("override.local?_id=x".to_string()))
            .build();
        let (_, host, _) = ping_capture("127.0.0.1?mode=hardcore", &cfg).await;
        assert_eq!(host, "override.local?mode=hardcore&_id=x");

        // Legacy switch: verbatim host, no parsing.
        let cfg = JavaPingConfig::builder().disable_handshake_params().build();
        let (_, host, _) = ping_capture("127.0.0.1", &cfg).await;
        assert_eq!(host, "127.0.0.1");
    }

    #[tokio::test]
    async fn ping_loopback_without_players() {
        // Regression test for `missing field 'players'` (Eldium-style payload).
        for (skip_favicon, skip_sample) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(fake_server_with_body(listener, 1, STATUS_BODY_NO_PLAYERS));

            let pinger = MinecraftPinger::new().unwrap();
            let mut builder = JavaPingConfig::builder();
            if skip_favicon {
                builder = builder.skip_favicon();
            }
            if skip_sample {
                builder = builder.skip_sample();
            }
            let res = pinger
                .ping_java_server("127.0.0.1", port, &builder.build())
                .await
                .unwrap_or_else(|e| {
                    panic!("skip_favicon={skip_favicon} skip_sample={skip_sample}: {e:?}")
                });
            assert!(
                res.players.is_none(),
                "skip_favicon={skip_favicon} skip_sample={skip_sample}"
            );
            assert_eq!(res.version.name, "Eldium");
        }
    }

    #[tokio::test]
    async fn ping_loopback_with_null_players() {
        const BODY: &str = "{\"version\":{\"name\":\"1.20.1\",\"protocol\":775},\"players\":null,\"description\":\"Test\"}";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(fake_server_with_body(listener, 1, BODY));

        let pinger = MinecraftPinger::new().unwrap();
        let res = pinger
            .ping_java_server("127.0.0.1", port, &JavaPingConfig::default())
            .await
            .unwrap();
        assert!(res.players.is_none());
    }
}
