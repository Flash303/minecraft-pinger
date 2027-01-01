use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use hickory_resolver::net::NetError;
use hickory_resolver::proto::ProtoError;
use hickory_resolver::proto::rr::rdata::SRV;
use hickory_resolver::proto::rr::{Name, RData};
use log::debug;
use tokio::task::JoinSet;

use crate::MinecraftPinger;
use crate::common::ip_filter::IpFilter;
use crate::error::PingError;

// name is `None` without SRV, or when the target is a bare IP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerAddr {
    pub addr: SocketAddr,
    pub srv_name: Option<String>,
}

impl ServerAddr {
    fn without_srv(ip: IpAddr, port: u16) -> Self {
        Self {
            addr: SocketAddr::new(ip, port),
            srv_name: None,
        }
    }
}

pub(crate) async fn resolve_servers(
    pinger: &MinecraftPinger,
    host: &str,
    default_port: u16,
    transport: &str,
    ip_filter: Option<&Arc<IpFilter>>,
) -> Result<Vec<ServerAddr>, PingError> {
    let servers = find_servers(pinger, host, default_port, transport).await?;
    match ip_filter {
        Some(is_allowed) => keep_allowed(servers, is_allowed),
        None => Ok(servers),
    }
}

fn keep_allowed(
    servers: Vec<ServerAddr>,
    is_allowed: &Arc<IpFilter>,
) -> Result<Vec<ServerAddr>, PingError> {
    let (allowed, rejected): (Vec<_>, Vec<_>) = servers
        .into_iter()
        .partition(|server| is_allowed(server.addr.ip()));

    if !rejected.is_empty() {
        debug!("IP filter rejected addresses: {:?}", rejected);
    }
    if allowed.is_empty() {
        let rejected_ips = rejected.iter().map(|server| server.addr.ip()).collect();
        return Err(PingError::BlockedEndpoint(rejected_ips));
    }
    Ok(allowed)
}

async fn find_servers(
    pinger: &MinecraftPinger,
    host: &str,
    default_port: u16,
    transport: &str,
) -> Result<Vec<ServerAddr>, PingError> {
    if let Ok(ip) = host.parse() {
        return Ok(vec![ServerAddr::without_srv(ip, default_port)]);
    }

    let srv_servers = resolve_srv(pinger, host, transport).await;
    if !srv_servers.is_empty() {
        return Ok(srv_servers);
    }

    resolve_ips(pinger, host, default_port).await
}

async fn resolve_ips(
    pinger: &MinecraftPinger,
    host: &str,
    port: u16,
) -> Result<Vec<ServerAddr>, PingError> {
    let ips = pinger
        .dns_resolver
        .lookup_ip(parse_dns_name(host)?)
        .await
        .map_err(PingError::DnsParse)?;

    let servers: Vec<ServerAddr> = ips
        .iter()
        .map(|ip| ServerAddr::without_srv(ip, port))
        .collect();
    if servers.is_empty() {
        return Err(PingError::DnsIpNotFound);
    }
    Ok(servers)
}

/// Empty when the host has no usable SRV record.
async fn resolve_srv(pinger: &MinecraftPinger, host: &str, transport: &str) -> Vec<ServerAddr> {
    let Ok(srv_host) = parse_dns_name(&format!("_minecraft._{transport}.{host}")) else {
        return Vec::new();
    };
    let Ok(srv_lookup) = pinger.dns_resolver.srv_lookup(srv_host).await else {
        return Vec::new();
    };

    let mut target_lookups = JoinSet::new();
    for (index, record) in srv_lookup.answers().iter().enumerate() {
        if let RData::SRV(srv) = &record.data {
            let pinger = pinger.clone();
            let srv = srv.clone();
            target_lookups.spawn(async move { (index, resolve_srv_target(&pinger, srv).await) });
        }
    }

    let mut servers_by_index = target_lookups.join_all().await;
    servers_by_index.sort_by_key(|(index, _)| *index);
    servers_by_index
        .into_iter()
        .flat_map(|(_, servers)| servers)
        .collect()
}

async fn resolve_srv_target(pinger: &MinecraftPinger, srv: SRV) -> Vec<ServerAddr> {
    let srv_name = srv_name(&srv.target);
    let Ok(ips) = pinger.dns_resolver.lookup_ip(srv.target).await else {
        return Vec::new();
    };
    ips.iter()
        .map(|ip| ServerAddr {
            addr: SocketAddr::new(ip, srv.port),
            srv_name: srv_name.clone(),
        })
        .collect()
}

fn srv_name(target: &Name) -> Option<String> {
    let name = target.to_string().trim_end_matches('.').to_owned();
    let is_ip = name.parse::<IpAddr>().is_ok();
    (!is_ip).then_some(name)
}

fn parse_dns_name(host: &str) -> Result<Name, PingError> {
    if host.contains(['\\', '*']) {
        let message = format!("hostname contains an illegal character: {host}");
        return Err(PingError::DnsParse(NetError::Proto(ProtoError::from(
            message,
        ))));
    }

    // `from_utf8` handles accents but rejects `_`.
    let name = if host.bytes().all(is_ascii_hostname_byte) {
        Name::from_ascii(host)
    } else {
        Name::from_utf8(host)
    };
    name.map_err(|e| PingError::DnsParse(e.into()))
}

fn is_ascii_hostname_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::ip_filter::is_public_ip;
    use hickory_resolver::Resolver;
    use hickory_resolver::config::{ConnectionConfig, NameServerConfig, ResolverConfig};
    use hickory_resolver::net::runtime::TokioRuntimeProvider;
    use hickory_resolver::proto::op::Message;
    use hickory_resolver::proto::rr::{Record, RecordType};
    use std::net::Ipv4Addr;
    use std::time::Duration;
    use tokio::net::UdpSocket;
    use tokio::time::{sleep, timeout};

    #[test]
    fn test_parse_dns_name_accepts_underscore_in_label() {
        let name = parse_dns_name("my_server.example.lan").unwrap();
        assert_eq!(name.to_string(), "my_server.example.lan");
    }

    #[test]
    fn test_parse_dns_name_accepts_srv_prefix() {
        let name = parse_dns_name("_minecraft._tcp.example.com").unwrap();
        assert_eq!(name.to_string(), "_minecraft._tcp.example.com");
    }

    #[test]
    fn test_parse_dns_name_accepts_idn() {
        let name = parse_dns_name("münchen.example.com").unwrap();
        assert_eq!(name.to_ascii(), "xn--mnchen-3ya.example.com");
    }

    #[test]
    fn test_parse_dns_name_accepts_trailing_dot() {
        let name = parse_dns_name("example.com.").unwrap();
        assert!(name.is_fqdn());
    }

    #[test]
    fn test_parse_dns_name_rejects_backslash_escape() {
        assert!(parse_dns_name("attacker.com\\.trusted.com").is_err());
        assert!(parse_dns_name("a\\_b.com").is_err());
    }

    #[test]
    fn test_parse_dns_name_rejects_wildcard() {
        assert!(parse_dns_name("*.example.com").is_err());
        assert!(parse_dns_name("*ac.example.com").is_err());
    }

    #[test]
    fn test_parse_dns_name_rejects_control_and_separators() {
        assert!(parse_dns_name("a b.com").is_err());
        assert!(parse_dns_name("a;b.com").is_err());
        assert!(parse_dns_name("a\nb.com").is_err());
        assert!(parse_dns_name("a\tb.com").is_err());
        assert!(parse_dns_name("a\0b.com").is_err());
        assert!(parse_dns_name("user@host.com").is_err());
        assert!(parse_dns_name("a\\/b.com").is_err());
    }

    #[test]
    fn test_parse_dns_name_rejects_oversized_label() {
        let long = format!("{}.com", "a".repeat(64));
        assert!(parse_dns_name(&long).is_err());
    }

    #[test]
    fn test_parse_dns_name_rejects_empty_label() {
        assert!(parse_dns_name(".example.com").is_err());
        assert!(parse_dns_name("a..b.com").is_err());
    }

    #[test]
    fn test_parse_dns_name_error_is_dns_parse() {
        assert!(matches!(
            parse_dns_name("a b.com"),
            Err(PingError::DnsParse(_))
        ));
    }

    #[test]
    fn test_srv_name() {
        let name = |target: &str| srv_name(&parse_dns_name(target).unwrap());
        assert_eq!(name("mc1.play.test."), Some("mc1.play.test".to_string()));
        assert_eq!(name("8.8.8.8."), None);
    }

    /// `play.test` has three SRV targets: mc1, mc2 (private IP) and mc3.
    /// Their IPs are only given once all three are requested, last one first.
    async fn fake_dns(socket: UdpSocket) {
        const TARGETS: [(&str, u16, [u8; 4]); 3] = [
            ("mc1.play.test.", 25565, [8, 8, 8, 8]),
            ("mc2.play.test.", 25566, [10, 0, 0, 2]),
            ("mc3.play.test.", 25567, [9, 9, 9, 9]),
        ];

        let mut ip_replies = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let (len, client) = socket.recv_from(&mut buf).await.unwrap();
            let mut reply = Message::from_vec(&buf[..len]).unwrap().into_response();
            let name = reply.queries[0].name().clone();
            let answer = |data| Record::from_rdata(name.clone(), 60, data);

            match reply.queries[0].query_type() {
                RecordType::SRV => {
                    reply.add_answers(TARGETS.map(|(target, port, _)| {
                        answer(RData::SRV(SRV::new(
                            0,
                            0,
                            port,
                            parse_dns_name(target).unwrap(),
                        )))
                    }));
                }
                RecordType::A => {
                    let (_, _, ip) = TARGETS
                        .into_iter()
                        .find(|(target, _, _)| *target == name.to_lowercase().to_string())
                        .unwrap();
                    reply.add_answer(answer(RData::A(Ipv4Addr::from(ip).into())));
                    ip_replies.push((reply, client));
                    if ip_replies.len() == TARGETS.len() {
                        for (reply, client) in ip_replies.drain(..).rev() {
                            let bytes = reply.to_vec().unwrap();
                            socket.send_to(&bytes, client).await.unwrap();
                            sleep(Duration::from_millis(20)).await;
                        }
                    }
                    continue;
                }
                _ => {}
            }
            let bytes = reply.to_vec().unwrap();
            socket.send_to(&bytes, client).await.unwrap();
        }
    }

    async fn resolve_with_fake_dns(filter: Option<&Arc<IpFilter>>) -> Vec<ServerAddr> {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut connection = ConnectionConfig::udp();
        connection.port = socket.local_addr().unwrap().port();
        tokio::spawn(fake_dns(socket));

        let name_server = NameServerConfig::new(Ipv4Addr::LOCALHOST.into(), true, vec![connection]);
        let resolver = Resolver::builder_with_config(
            ResolverConfig::from_name_servers(vec![name_server]),
            TokioRuntimeProvider::default(),
        )
        .build()
        .unwrap();
        let pinger = MinecraftPinger {
            dns_resolver: Arc::new(resolver),
        };

        let resolve = resolve_servers(&pinger, "play.test", 25565, "tcp", filter);
        timeout(Duration::from_secs(3), resolve)
            .await
            .expect("SRV targets should resolve concurrently")
            .unwrap()
    }

    fn server(addr: &str, srv_name: &str) -> ServerAddr {
        ServerAddr {
            addr: addr.parse().unwrap(),
            srv_name: Some(srv_name.to_string()),
        }
    }

    #[tokio::test]
    async fn test_srv_targets_keep_their_name_and_order() {
        assert_eq!(
            resolve_with_fake_dns(None).await,
            vec![
                server("8.8.8.8:25565", "mc1.play.test"),
                server("10.0.0.2:25566", "mc2.play.test"),
                server("9.9.9.9:25567", "mc3.play.test"),
            ]
        );
    }

    #[tokio::test]
    async fn test_ip_filter_drops_only_rejected_servers() {
        let filter: Arc<IpFilter> = Arc::new(is_public_ip);
        assert_eq!(
            resolve_with_fake_dns(Some(&filter)).await,
            vec![
                server("8.8.8.8:25565", "mc1.play.test"),
                server("9.9.9.9:25567", "mc3.play.test"),
            ]
        );
    }

    #[tokio::test]
    async fn test_resolve_ip_literal_skips_dns() {
        let pinger = MinecraftPinger::new().unwrap();
        let servers = find_servers(&pinger, "127.0.0.1", 25565, "tcp")
            .await
            .unwrap();
        assert_eq!(
            servers,
            vec![ServerAddr::without_srv(
                IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
                25565
            )]
        );
    }

    #[tokio::test]
    async fn test_resolve_servers_blocks_private_ip() {
        let pinger = MinecraftPinger::new().unwrap();
        let filter: Arc<IpFilter> = Arc::new(is_public_ip);
        let result = resolve_servers(&pinger, "127.0.0.1", 25565, "tcp", Some(&filter)).await;
        assert!(matches!(result, Err(PingError::BlockedEndpoint(_))));
    }
}
