//! Subnet discovery: TCP/22 sweep, MAC vendor prefixes from the ARP table,
//! optional factory-credential check.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use hive_core::MacAddr;
use hive_core::driver::FactoryDefaults;
use hive_core::secret::Secret;
use hive_transport::{ConnectOptions, SshSession};
use ipnet::Ipv4Net;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::app::App;

#[derive(Debug, Clone)]
pub struct Found {
    pub ip: Ipv4Addr,
    pub mac: Option<MacAddr>,
    /// Driver whose MAC prefixes match.
    pub vendor_driver: Option<&'static str>,
    pub in_inventory: Option<String>,
    /// `Some(driver)` when factory credentials worked.
    pub factory: Option<&'static str>,
}

/// Hosts with TCP/22 open.
pub async fn sweep(net: Ipv4Net, concurrency: usize, timeout: Duration) -> Vec<Ipv4Addr> {
    let sem = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut set = JoinSet::new();
    for ip in net.hosts() {
        let sem = sem.clone();
        set.spawn(async move {
            let _p = sem.acquire().await;
            let addr = SocketAddr::new(IpAddr::V4(ip), 22);
            matches!(tokio::time::timeout(timeout, tokio::net::TcpStream::connect(addr)).await, Ok(Ok(_))).then_some(ip)
        });
    }
    let mut open: Vec<Ipv4Addr> = set.join_all().await.into_iter().flatten().collect();
    open.sort();
    open
}

/// IP → MAC from the OS neighbour table (`arp -a` on Windows/macOS, `ip neigh` on Linux).
pub fn arp_table() -> BTreeMap<Ipv4Addr, MacAddr> {
    let tries: &[(&str, &[&str])] = &[("ip", &["neigh"]), ("arp", &["-a"]), ("arp", &["-an"])];
    for (cmd, args) in tries {
        if let Ok(out) = std::process::Command::new(cmd).args(*args).output()
            && out.status.success()
        {
            let t = parse_arp(&String::from_utf8_lossy(&out.stdout));
            if !t.is_empty() {
                return t;
            }
        }
    }
    BTreeMap::new()
}

/// Any line holding an IPv4 address and a MAC address.
pub fn parse_arp(text: &str) -> BTreeMap<Ipv4Addr, MacAddr> {
    let mut m = BTreeMap::new();
    for line in text.lines() {
        let tokens: Vec<&str> =
            line.split(|c: char| c.is_whitespace() || c == '(' || c == ')').filter(|t| !t.is_empty()).collect();
        let ip = tokens.iter().find_map(|t| t.parse::<Ipv4Addr>().ok());
        let mac = tokens.iter().filter(|t| t.len() >= 14).find_map(|t| t.parse::<MacAddr>().ok());
        if let (Some(ip), Some(mac)) = (ip, mac)
            && mac.0 != [0xff; 6]
        {
            m.insert(ip, mac);
        }
    }
    m
}

fn prefix_match(mac: &MacAddr, prefixes: &[&str]) -> bool {
    let s = mac.to_string();
    prefixes.iter().any(|p| s.starts_with(&p.to_lowercase()))
}

pub async fn factory_login(ip: Ipv4Addr, f: &FactoryDefaults) -> bool {
    let mut o = ConnectOptions::new(f.username, Secret::new(f.password));
    o.connect_timeout = Duration::from_secs(5);
    match SshSession::connect(IpAddr::V4(ip), o).await {
        Ok(mut s) => {
            use hive_core::Session;
            let _ = s.close().await;
            true
        }
        Err(_) => false,
    }
}

pub async fn discover(app: &App, net: Ipv4Net, try_factory: bool) -> Result<Vec<Found>> {
    let open = sweep(net, 128, Duration::from_millis(700)).await;
    let arp = arp_table();
    let drivers: Vec<(&'static str, FactoryDefaults)> =
        app.registry.drivers().iter().filter_map(|d| d.factory_defaults().map(|f| (d.id(), f))).collect();

    let mut found = Vec::new();
    for ip in open {
        let mac = arp.get(&ip).copied();
        let vendor_driver = mac.and_then(|m| drivers.iter().find(|(_, f)| prefix_match(&m, f.mac_prefixes)).map(|(id, _)| *id));
        let in_inventory = app.inventory.devices.iter().find(|d| d.address == IpAddr::V4(ip)).map(|d| d.name.clone());
        let mut factory = None;
        if try_factory && in_inventory.is_none() {
            for (id, f) in &drivers {
                if (vendor_driver.is_none() || vendor_driver == Some(*id)) && factory_login(ip, f).await {
                    factory = Some(*id);
                    break;
                }
            }
        }
        found.push(Found { ip, mac, vendor_driver, in_inventory, factory });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arp_windows_and_linux() {
        let win = "Interface : 192.168.1.23 --- 0x7\n  Adresse Internet      Adresse physique      Type\n  192.168.1.251         4c-23-1a-00-01-00     dynamique\n  192.168.1.255         ff-ff-ff-ff-ff-ff     statique\n";
        let t = parse_arp(win);
        assert_eq!(t.len(), 1);
        assert_eq!(t[&"192.168.1.251".parse().unwrap()].to_string(), "4c:23:1a:00:01:00");
        let linux = "192.168.1.252 dev eth0 lladdr 4c:23:1a:00:02:80 REACHABLE\n";
        assert_eq!(parse_arp(linux).len(), 1);
    }
}
