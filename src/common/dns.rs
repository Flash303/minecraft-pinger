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

fn is_ldh(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.'
}

fn parse_host(host: &str) -> Result<Name, PingError> {
    if host.contains(['\\', '*']) {
        return Err(PingError::DnsParse(NetError::Proto(ProtoError::from(
            format!("hostname contains an illegal character: {host}"),
        ))));
    }

    if host.is_ascii() && host.bytes().all(is_ldh) {
        return Name::from_ascii(host).map_err(|e| PingError::DnsParse(e.into()));
    }

    Name::from_utf8(host).map_err(|e| PingError::DnsParse(e.into()))
}

pub(crate) async fn resolve_filtered_addrs(
    pinger: &MinecraftPinger,
    host: &str,
    default_port: u16,
    protocol: &str,
    ip_filter: Option<&Arc<IpFilter>>,
) -> Result<Vec<ServerAddr>, PingError> {
    let servers = resolve_all_addrs(pinger, host, default_port, protocol).await?;

    let Some(filter) = ip_filter.map(Arc::as_ref) else {
        return Ok(servers);
    };

    let (allowed, rejected): (Vec<ServerAddr>, Vec<ServerAddr>) = servers
        .into_iter()
        .partition(|server| filter(server.addr.ip()));

    if !rejected.is_empty() {
        debug!("IP filter rejected addresses: {:?}", rejected);
    }

    if allowed.is_empty() {
        return Err(PingError::BlockedEndpoint(
            rejected.iter().map(|server| server.addr.ip()).collect(),
        ));
    }

    Ok(allowed)
}

async fn resolve_all_addrs(
    pinger: &MinecraftPinger,
    host: &str,
    default_port: u16,
    protocol: &str,
) -> Result<Vec<ServerAddr>, PingError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![ServerAddr::without_srv(ip, default_port)]);
    }

    let servers = resolve_srv(pinger, host, protocol).await;
    if !servers.is_empty() {
        return Ok(servers);
    }

    // Fallback - Resolve from A or AAAA ... Not SRV
    let host_name = parse_host(host)?;
    let ip_lookup = pinger
        .dns_resolver
        .lookup_ip(host_name)
        .await
        .map_err(PingError::DnsParse)?;

    let servers: Vec<ServerAddr> = ip_lookup
        .iter()
        .map(|ip| ServerAddr::without_srv(ip, default_port))
        .collect();
    if servers.is_empty() {
        return Err(PingError::DnsIpNotFound);
    }
    Ok(servers)
}

/// Empty when the host has no usable SRV record.
async fn resolve_srv(pinger: &MinecraftPinger, host: &str, protocol: &str) -> Vec<ServerAddr> {
    let Ok(srv_host) = parse_host(&format!("_minecraft._{protocol}.{host}")) else {
        return Vec::new();
    };
    let Ok(lookup) = pinger.dns_resolver.srv_lookup(srv_host).await else {
        return Vec::new();
    };

    let mut lookups = JoinSet::new();
    for (index, record) in lookup.answers().iter().enumerate() {
        if let RData::SRV(srv) = &record.data {
            let pinger = pinger.clone();
            let srv = srv.clone();
            lookups.spawn(async move { (index, resolve_srv_target(&pinger, srv).await) });
        }
    }

    // The lookups finish in any order, the servers must keep the SRV order.
    let mut found = lookups.join_all().await;
    found.sort_by_key(|(index, _)| *index);
    found.into_iter().flat_map(|(_, servers)| servers).collect()
}

async fn resolve_srv_target(pinger: &MinecraftPinger, srv: SRV) -> Vec<ServerAddr> {
    let srv_name = srv_name(&srv.target);
    let Ok(ip_lookup) = pinger.dns_resolver.lookup_ip(srv.target).await else {
        return Vec::new();
    };
    ip_lookup
        .iter()
        .map(|ip| ServerAddr {
            addr: SocketAddr::new(ip, srv.port),
            srv_name: srv_name.clone(),
        })
        .collect()
}

fn srv_name(target: &Name) -> Option<String> {
    let name = target.to_string().trim_end_matches('.').to_owned();
    name.parse::<IpAddr>().is_err().then_some(name)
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
    fn test_parse_host_accepts_underscore_in_label() {
        let name = parse_host("my_server.example.lan").unwrap();
        assert_eq!(name.to_string(), "my_server.example.lan");
    }

    #[test]
    fn test_parse_host_accepts_srv_prefix() {
        let name = parse_host("_minecraft._tcp.example.com").unwrap();
        assert_eq!(name.to_string(), "_minecraft._tcp.example.com");
    }

    #[test]
    fn test_parse_host_accepts_idn() {
        let name = parse_host("münchen.example.com").unwrap();
        assert_eq!(name.to_ascii(), "xn--mnchen-3ya.example.com");
    }

    #[test]
    fn test_parse_host_accepts_trailing_dot() {
        let name = parse_host("example.com.").unwrap();
        assert!(name.is_fqdn());
    }

    #[test]
    fn test_parse_host_rejects_backslash_escape() {
        assert!(parse_host("attacker.com\\.trusted.com").is_err());
        assert!(parse_host("a\\_b.com").is_err());
    }

    #[test]
    fn test_parse_host_rejects_wildcard() {
        assert!(parse_host("*.example.com").is_err());
        assert!(parse_host("*ac.example.com").is_err());
    }

    #[test]
    fn test_parse_host_rejects_control_and_separators() {
        assert!(parse_host("a b.com").is_err());
        assert!(parse_host("a;b.com").is_err());
        assert!(parse_host("a\nb.com").is_err());
        assert!(parse_host("a\tb.com").is_err());
        assert!(parse_host("a\0b.com").is_err());
        assert!(parse_host("user@host.com").is_err());
        assert!(parse_host("a\\/b.com").is_err());
    }

    #[test]
    fn test_parse_host_rejects_oversized_label() {
        let long = format!("{}.com", "a".repeat(64));
        assert!(parse_host(&long).is_err());
    }

    #[test]
    fn test_parse_host_rejects_empty_label() {
        assert!(parse_host(".example.com").is_err());
        assert!(parse_host("a..b.com").is_err());
    }

    #[test]
    fn test_parse_host_error_is_dns_parse() {
        assert!(matches!(parse_host("a b.com"), Err(PingError::DnsParse(_))));
    }

    #[test]
    fn test_srv_name() {
        let name = |target: &str| srv_name(&parse_host(target).unwrap());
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
                            parse_host(target).unwrap(),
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

        let resolve = resolve_filtered_addrs(&pinger, "play.test", 25565, "tcp", filter);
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
        let servers = resolve_all_addrs(&pinger, "127.0.0.1", 25565, "tcp")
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
    async fn test_resolve_filtered_addrs_blocks_private_ip() {
        let pinger = MinecraftPinger::new().unwrap();
        let filter: Arc<IpFilter> = Arc::new(is_public_ip);
        let result =
            resolve_filtered_addrs(&pinger, "127.0.0.1", 25565, "tcp", Some(&filter)).await;
        assert!(matches!(result, Err(PingError::BlockedEndpoint(_))));
    }
}
