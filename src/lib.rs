//! Asynchronous pinger for Minecraft servers, Java and Bedrock.
//!
#![cfg_attr(feature = "java", doc = "```rust,no_run")]
#![cfg_attr(not(feature = "java"), doc = "```rust,ignore")]
//! use minecraft_pinger::{MinecraftPinger, config::PingConfig};
//! use minecraft_pinger::java::config::JavaPingConfig;
//! use std::time::Duration;
//!
//! #[tokio::main]
//! async fn main() {
//!     let pinger = MinecraftPinger::new().unwrap();
//!     let config = PingConfig::builder()
//!         .set_timeout(Duration::from_secs(3))
//!         .build();
//!     let java_config = JavaPingConfig::from(&config).build();
//!     let status = pinger.ping_java_server("mc.hypixel.net", 25565, &java_config).await.unwrap();
//!     if let Some(players) = &status.players {
//!         println!("{}: {}/{}", status.version.name, players.online, players.max);
//!     }
//! }
//! ```

pub mod common;
pub mod config;
pub mod error;

#[cfg(feature = "bedrock")]
pub mod bedrock;
#[cfg(feature = "java")]
pub mod java;

#[cfg(not(any(feature = "java", feature = "bedrock")))]
compile_error!("At least one of the 'java' or 'bedrock' features must be enabled");

use error::PingError;
use hickory_resolver::Resolver;
use hickory_resolver::config::{CLOUDFLARE, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use std::sync::Arc;

/// Pings Minecraft servers.
///
/// Create it once and reuse it: clones are cheap and share the DNS resolver.
#[derive(Debug, Clone)]
pub struct MinecraftPinger {
    dns_resolver: Arc<Resolver<TokioRuntimeProvider>>,
}

impl MinecraftPinger {
    /// Uses the DNS servers of Cloudflare.
    pub fn new() -> Result<Self, PingError> {
        let resolver = Resolver::builder_with_config(
            ResolverConfig::udp_and_tcp(&CLOUDFLARE),
            TokioRuntimeProvider::default(),
        )
        .build()
        .map_err(|e| PingError::Init(e.to_string()))?;

        Ok(Self {
            dns_resolver: Arc::new(resolver),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_minecraft_pinger_new() {
        let pinger = MinecraftPinger::new();
        assert!(pinger.is_ok());
    }

    #[test]
    fn test_minecraft_pinger_new_multiple() {
        let pinger1 = MinecraftPinger::new();
        let pinger2 = MinecraftPinger::new();
        assert!(pinger1.is_ok());
        assert!(pinger2.is_ok());
    }
}
