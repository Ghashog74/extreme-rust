//! Polling loop shared by the TUI and the Prometheus exporter: one task per
//! device keeps a session open, collects metrics, reconnects on failure.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hive_core::alerts::{Alert, ClientHistory, Snapshot, evaluate};
use hive_core::inventory::DeviceEntry;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::app::{App, Opened};

/// Points kept per device for the GUI charts (one per collection).
pub const SERIES_LEN: usize = 360;

/// One point of a device's time series.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Sample {
    /// Unix time, seconds.
    pub t: i64,
    pub clients_24: usize,
    pub clients_5: usize,
    pub util_24: Option<u8>,
    pub util_5: Option<u8>,
}

#[derive(Default)]
pub struct MonitorState {
    /// In inventory order; `None` until the first collection.
    pub snapshots: Vec<Option<Snapshot>>,
    pub alerts: Vec<Alert>,
    history: ClientHistory,
    pub updated: Option<chrono::DateTime<chrono::Local>>,
    /// Device name -> recent samples, oldest first.
    pub series: BTreeMap<String, VecDeque<Sample>>,
}

fn sample(m: &hive_core::driver::Metrics) -> Sample {
    use hive_core::Band;
    let count = |b| m.clients.iter().filter(|c| c.band == Some(b)).count();
    let util = |b| m.radios.iter().find(|r| r.band == b).and_then(|r| r.utilization_pct);
    Sample {
        t: chrono::Local::now().timestamp(),
        clients_24: count(Band::Ghz2_4),
        clients_5: count(Band::Ghz5),
        util_24: util(Band::Ghz2_4),
        util_5: util(Band::Ghz5),
    }
}

impl MonitorState {
    pub fn ready(&self) -> Vec<Snapshot> {
        self.snapshots.iter().flatten().cloned().collect()
    }
}

pub type Shared = Arc<RwLock<MonitorState>>;

/// Running collection tasks; dropping it stops them.
pub struct Monitor {
    pub shared: Shared,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

pub fn spawn(app: Arc<App>, devices: Vec<DeviceEntry>, every: Duration) -> Monitor {
    let shared: Shared =
        Arc::new(RwLock::new(MonitorState { snapshots: vec![None; devices.len()], ..Default::default() }));
    let mut tasks = Vec::new();
    for (i, dev) in devices.into_iter().enumerate() {
        let (app, shared) = (app.clone(), shared.clone());
        tasks.push(tokio::spawn(async move {
            let mut opened: Option<Opened> = None;
            loop {
                let metrics = collect(&app, &dev, &mut opened).await.map_err(|e| format!("{e:#}"));
                if let Err(e) = &metrics {
                    warn!(device = %dev.name, error = %e, "collection failed");
                    opened = None;
                }
                let snap = Snapshot { device: dev.name.clone(), metrics };
                {
                    let mut st = shared.write().expect("monitor lock");
                    if let Ok(m) = &snap.metrics {
                        let series = st.series.entry(dev.name.clone()).or_default();
                        series.push_back(sample(m));
                        if series.len() > SERIES_LEN {
                            series.pop_front();
                        }
                    }
                    st.history.observe(std::slice::from_ref(&snap));
                    st.snapshots[i] = Some(snap);
                    let ready = st.ready();
                    st.alerts = evaluate(&ready, &st.history);
                    st.updated = Some(chrono::Local::now());
                }
                tokio::time::sleep(every).await;
            }
        }));
    }
    Monitor { shared, tasks }
}

async fn collect(app: &App, dev: &DeviceEntry, opened: &mut Option<Opened>) -> anyhow::Result<hive_core::driver::Metrics> {
    if opened.is_none() {
        *opened = Some(app.open(dev).await?);
    }
    let o = opened.as_mut().expect("just opened");
    Ok(o.driver.collect_metrics(&mut o.session, &o.info).await?)
}

// ---------------------------------------------------------------------------
// Prometheus
// ---------------------------------------------------------------------------

fn esc(v: &str) -> String {
    v.replace('\\', r"\\").replace('"', "\\\"").replace('\n', r"\n")
}

/// Prometheus text exposition format.
pub fn render_metrics(st: &MonitorState) -> String {
    let mut o = String::new();
    let help = |o: &mut String, name: &str, text: &str| {
        let _ = writeln!(o, "# HELP {name} {text}\n# TYPE {name} gauge");
    };
    let snaps = st.ready();

    help(&mut o, "hive_up", "1 when the last collection succeeded");
    for s in &snaps {
        let _ = writeln!(o, "hive_up{{device=\"{}\"}} {}", esc(&s.device), u8::from(s.metrics.is_ok()));
    }
    let ok: Vec<(&str, &hive_core::driver::Metrics)> =
        snaps.iter().filter_map(|s| s.metrics.as_ref().ok().map(|m| (s.device.as_str(), m))).collect();

    help(&mut o, "hive_uptime_seconds", "device uptime");
    help(&mut o, "hive_cloud_enabled", "1 when the vendor cloud agent is enabled");
    for (d, m) in &ok {
        if let Some(u) = m.uptime_secs {
            let _ = writeln!(o, "hive_uptime_seconds{{device=\"{}\"}} {u}", esc(d));
        }
        if let Some(c) = m.cloud_enabled {
            let _ = writeln!(o, "hive_cloud_enabled{{device=\"{}\"}} {}", esc(d), u8::from(c));
        }
    }

    let radio_metrics: [(&str, &str); 5] = [
        ("hive_radio_channel", "primary channel"),
        ("hive_radio_channel_width_mhz", "channel width"),
        ("hive_radio_tx_power_dbm", "transmit power"),
        ("hive_radio_noise_floor_dbm", "noise floor"),
        ("hive_radio_utilization_percent", "channel utilisation"),
    ];
    for (name, text) in radio_metrics {
        help(&mut o, name, text);
        for (d, m) in &ok {
            for r in &m.radios {
                let v: Option<f64> = match name {
                    "hive_radio_channel" => r.channel.map(|c| c.number.into()),
                    "hive_radio_channel_width_mhz" => r.channel.map(|c| c.width.mhz().into()),
                    "hive_radio_tx_power_dbm" => r.tx_power_dbm.map(f64::from),
                    "hive_radio_noise_floor_dbm" => r.noise_floor_dbm.map(f64::from),
                    _ => r.utilization_pct.map(f64::from),
                };
                if let Some(v) = v {
                    let _ = writeln!(o, "{name}{{device=\"{}\",radio=\"{}\",band=\"{}\"}} {v}", esc(d), esc(&r.id), r.band);
                }
            }
        }
    }

    help(&mut o, "hive_clients", "associated clients per band and SSID");
    for (d, m) in &ok {
        let mut counts: std::collections::BTreeMap<(String, String), usize> = Default::default();
        for c in &m.clients {
            let band = c.band.map(|b| b.to_string()).unwrap_or_default();
            *counts.entry((band, c.ssid.clone().unwrap_or_default())).or_default() += 1;
        }
        for ((band, ssid), n) in counts {
            let _ = writeln!(o, "hive_clients{{device=\"{}\",band=\"{band}\",ssid=\"{}\"}} {n}", esc(d), esc(&ssid));
        }
    }
    let client_metrics: [(&str, &str); 4] = [
        ("hive_client_rssi_dbm", "client signal"),
        ("hive_client_snr_db", "client SNR"),
        ("hive_client_tx_rate_mbps", "AP to client rate"),
        ("hive_client_rx_rate_mbps", "client to AP rate"),
    ];
    for (name, text) in client_metrics {
        help(&mut o, name, text);
        for (d, m) in &ok {
            for c in &m.clients {
                let v = match name {
                    "hive_client_rssi_dbm" => c.rssi_dbm.map(f64::from),
                    "hive_client_snr_db" => c.snr_db.map(f64::from),
                    "hive_client_tx_rate_mbps" => c.tx_rate_mbps,
                    _ => c.rx_rate_mbps,
                };
                if let Some(v) = v {
                    let band = c.band.map(|b| b.to_string()).unwrap_or_default();
                    let _ = writeln!(
                        o,
                        "{name}{{device=\"{}\",mac=\"{}\",band=\"{band}\",ssid=\"{}\"}} {v}",
                        esc(d),
                        c.mac,
                        esc(c.ssid.as_deref().unwrap_or(""))
                    );
                }
            }
        }
    }

    help(&mut o, "hive_neighbors", "neighbours seen by the device");
    for (d, m) in &ok {
        let members = m.neighbors.len();
        let _ = writeln!(o, "hive_neighbors{{device=\"{}\"}} {members}", esc(d));
    }

    help(&mut o, "hive_alert", "active alert (always 1)");
    for a in &st.alerts {
        let _ = writeln!(o, "hive_alert{{device=\"{}\",kind=\"{}\",detail=\"{}\"}} 1", esc(&a.device), a.kind_name(), esc(&a.to_string()));
    }
    o
}

/// Minimal HTTP server: `GET /metrics` only.
pub async fn serve(listen: &str, shared: Shared) -> anyhow::Result<()> {
    let listener = TcpListener::bind(listen).await?;
    info!(%listen, "Prometheus exporter listening on /metrics");
    loop {
        let (mut sock, _) = listener.accept().await?;
        let shared = shared.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let n = match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf)).await {
                Ok(Ok(n)) => n,
                _ => return,
            };
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, ctype, body) = if req.starts_with("GET /metrics") {
                let body = render_metrics(&shared.read().expect("monitor lock"));
                ("200 OK", "text/plain; version=0.0.4", body)
            } else {
                ("404 Not Found", "text/plain", "try /metrics\n".to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
    }
}
