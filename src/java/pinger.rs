use crate::MinecraftPinger;
use crate::common::dns::{ServerAddr, resolve_servers};
use crate::common::protocol::read_last_string;
use crate::error::PingError;
use crate::java::config::JavaPingConfig;
use crate::java::handshake::{build_handshake_host, read_host};
use crate::java::model::JavaPing;
use crate::java::protocol::{build_status_request, read_packet};
use log::debug;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::timeout;

impl MinecraftPinger {
    /// Pings a Java server. Its SRV record is used if it has one.
    pub async fn ping_java_server(
        &self,
        ip: &str,
        port: u16,
        config: &JavaPingConfig,
    ) -> Result<JavaPing, PingError> {
        timeout(
            config.common().timeout(),
            self.ping_java_without_timeout(ip, port, config),
        )
        .await?
    }

    async fn ping_java_without_timeout(
        &self,
        ip: &str,
        port: u16,
        config: &JavaPingConfig,
    ) -> Result<JavaPing, PingError> {
        debug!("Pinging server {}:{}", ip, port);

        let typed_host = read_host(ip, config)?;
        let ip_filter = config.common().ip_filter();
        let servers = resolve_servers(self, &typed_host.hostname, port, "tcp", ip_filter).await?;

        let (mut stream, server) = connect_first(&servers).await?;
        let _ = stream.set_nodelay(true);
        debug!("Stream connected to {}", server.addr);

        let handshake_host =
            build_handshake_host(&typed_host, port, server.srv_name.as_deref(), config)?;
        let request = build_status_request(
            &handshake_host,
            server.addr.port(),
            config.protocol_version(),
        )?;

        let start_time = Instant::now();
        let status = request_status(&mut stream, &request).await?;
        let latency = start_time.elapsed().as_millis() as u32;

        let mut ping = parse_status(&status, config)?;
        ping.latency = latency;
        ping.connected_addr = Some(server.addr);
        Ok(ping)
    }
}

/// Also returns the server reached, as the handshake needs its SRV name.
async fn connect_first(servers: &[ServerAddr]) -> Result<(TcpStream, &ServerAddr), PingError> {
    for server in servers {
        match TcpStream::connect(server.addr).await {
            Ok(stream) => return Ok((stream, server)),
            Err(e) => debug!("Connection to {} failed: {}", server.addr, e),
        }
    }
    Err(PingError::ConnectionRefused)
}

async fn request_status(stream: &mut TcpStream, request: &[u8]) -> Result<String, PingError> {
    stream
        .write_all(request)
        .await
        .map_err(|_| PingError::SendPacket)?;
    debug!("Request sent");

    let mut response = read_packet(stream).await?;
    debug!("Received packet with id {}", response.id);
    read_last_string(&mut response.data)
}

fn parse_status(status: &str, config: &JavaPingConfig) -> Result<JavaPing, PingError> {
    let mut ping: JavaPing = serde_json::from_str(status)?;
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
    use crate::common::protocol::{read_var_int, write_string};
    use crate::java::protocol::write_packet;
    use bytes::{Buf, BufMut, BytesMut};
    use std::time::Duration;
    use tokio::net::TcpListener;

    const STATUS: &str = r#"{"version":{"name":"1.20.1","protocol":775},"players":{"online":5,"max":20,"sample":[{"name":"Player1","id":"uuid1"}]},"description":"Test","favicon":"data:image/png;base64,abc123"}"#;

    /// Pings a local server that answers with `STATUS`. Also returns the host
    /// received in the handshake.
    async fn ping_fake_server(address: &str, config: JavaPingConfig) -> (JavaPing, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut handshake = read_packet(&mut socket).await.unwrap().data;
            let protocol_version = read_var_int(&mut handshake).unwrap();
            let host_length = read_var_int(&mut handshake).unwrap() as usize;
            let host = String::from_utf8(handshake.split_to(host_length).to_vec()).unwrap();
            assert_eq!(protocol_version, 778);
            assert_eq!(handshake.get_u16(), port);

            let mut status = BytesMut::new();
            status.put_u8(0x00);
            write_string(&mut status, STATUS);
            let mut response = BytesMut::new();
            write_packet(&mut response, &status);
            socket.write_all(&response).await.unwrap();
            (socket, host)
        });

        let pinger = MinecraftPinger::new().unwrap();
        let ping = pinger
            .ping_java_server(address, port, &config)
            .await
            .unwrap();
        assert_eq!(ping.connected_addr.unwrap().port(), port);
        let (_socket, host) = server.await.unwrap();
        (ping, host)
    }

    #[tokio::test]
    async fn ping_returns_the_status() {
        let (ping, _) = ping_fake_server("127.0.0.1", JavaPingConfig::default()).await;
        assert_eq!(ping.version.name, "1.20.1");
        assert_eq!(
            ping.favicon.as_deref(),
            Some("data:image/png;base64,abc123")
        );
        assert_eq!(ping.players.unwrap().sample.unwrap()[0].name, "Player1");
    }

    #[tokio::test]
    async fn ping_skips_fields() {
        let config = JavaPingConfig::builder()
            .skip_favicon()
            .skip_sample()
            .build();
        let (ping, _) = ping_fake_server("127.0.0.1", config).await;
        assert!(ping.favicon.is_none());
        assert!(ping.players.unwrap().sample.is_none());
    }

    #[tokio::test]
    async fn ping_sends_the_handshake_host() {
        let config = JavaPingConfig::builder;
        for (address, config, expected_host) in [
            ("127.0.0.1", config(), "127.0.0.1"),
            ("127.0.0.1?_id=alpha", config(), "127.0.0.1?_id=alpha"),
            ("alpha@127.0.0.1", config(), "127.0.0.1?_id=alpha"),
            (
                "127.0.0.1",
                config()
                    .set_connection_id("alpha")
                    .set_connection_property("region", "eu west"),
                "127.0.0.1?_id=alpha&region=eu+west",
            ),
            (
                "127.0.0.1?mode=hardcore",
                config().set_hostname(Some("other.local?_id=x".to_string())),
                "other.local?mode=hardcore&_id=x",
            ),
            (
                "127.0.0.1",
                config()
                    .disable_handshake_params()
                    .set_connection_id("alpha"),
                "127.0.0.1",
            ),
        ] {
            let (_, host) = ping_fake_server(address, config.build()).await;
            assert_eq!(host, expected_host);
        }
    }

    #[tokio::test]
    async fn ping_times_out_on_silent_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = JavaPingConfig::builder()
            .set_timeout(Duration::from_millis(100))
            .build();

        let pinger = MinecraftPinger::new().unwrap();
        let result = pinger.ping_java_server("127.0.0.1", port, &config).await;
        assert!(matches!(result, Err(PingError::Timeout(_))));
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
        let unreachable = named("127.0.0.1:0".parse().unwrap(), "unreachable.example.com");

        let both_up = [mc1.clone(), mc2.clone()];
        assert_eq!(connect_first(&both_up).await.unwrap().1, &mc1);

        let first_unreachable = [unreachable.clone(), mc2.clone()];
        assert_eq!(connect_first(&first_unreachable).await.unwrap().1, &mc2);

        assert!(matches!(
            connect_first(&[unreachable]).await,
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
}
