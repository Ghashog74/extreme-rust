//! `hivectl monitor`: live view of devices, radios, clients, neighbours, alerts.

use std::time::Duration;

use hive_core::Band;
use hive_core::driver::Metrics;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState};
use ratatui::{DefaultTerminal, Frame};

use hivectl::monitor::{MonitorState, Shared};

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "-".into())
}

fn uptime(s: Option<u64>) -> String {
    match s {
        None => "-".into(),
        Some(s) => format!("{}d {:02}h{:02}", s / 86_400, s % 86_400 / 3600, s % 3600 / 60),
    }
}

fn radio_on(m: &Metrics, band: Band) -> String {
    m.radios.iter().find(|r| r.band == band).map(|r| opt(r.channel)).unwrap_or_else(|| "-".into())
}

/// Blocking UI loop; returns when the user presses `q` or Esc.
pub fn run(shared: Shared, mut terminal: DefaultTerminal) -> std::io::Result<()> {
    let mut sel = TableState::default().with_selected(0);
    loop {
        {
            let st = shared.read().expect("monitor lock");
            terminal.draw(|f| draw(f, &st, &mut sel))?;
        }
        if event::poll(Duration::from_millis(500))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
        {
            match k.code {
                KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                KeyCode::Down | KeyCode::Char('j') => sel.select_next(),
                KeyCode::Up | KeyCode::Char('k') => sel.select_previous(),
                _ => {}
            }
        }
    }
}

fn draw(f: &mut Frame, st: &MonitorState, sel: &mut TableState) {
    let n = st.snapshots.len();
    if let Some(i) = sel.selected()
        && i >= n
    {
        sel.select(Some(n.saturating_sub(1)));
    }
    let [head, devices, clients, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(n as u16 + 3),
        Constraint::Min(6),
        Constraint::Length(9),
    ])
    .areas(f.area());

    let updated = st.updated.map(|t| t.format("%H:%M:%S").to_string()).unwrap_or_else(|| "collecting…".into());
    f.render_widget(Paragraph::new(format!(" hivectl monitor · updated {updated} · ↑/↓ select · q quit")), head);

    let bold = Style::default().add_modifier(Modifier::BOLD);
    let rows = st.snapshots.iter().map(|s| match s {
        None => Row::new(vec![Cell::from("…"), Cell::from("waiting")]),
        Some(s) => match &s.metrics {
            Err(e) => Row::new(vec![
                Cell::from(s.device.clone()),
                Cell::from("DOWN").style(Style::default().fg(Color::Red)),
                Cell::from(e.clone()),
            ]),
            Ok(m) => Row::new(vec![
                Cell::from(s.device.clone()),
                Cell::from("up").style(Style::default().fg(Color::Green)),
                Cell::from(uptime(m.uptime_secs)),
                match m.cloud_enabled {
                    Some(true) => Cell::from("ON").style(Style::default().fg(Color::Red)),
                    Some(false) => Cell::from("off"),
                    None => Cell::from("-"),
                },
                Cell::from(radio_on(m, Band::Ghz2_4)),
                Cell::from(radio_on(m, Band::Ghz5)),
                Cell::from(m.clients.len().to_string()),
            ]),
        },
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(6),
            Constraint::Length(12),
            Constraint::Length(6),
            Constraint::Length(9),
            Constraint::Length(9),
            Constraint::Length(8),
        ],
    )
    .header(Row::new(["Device", "State", "Uptime", "Cloud", "2.4 GHz", "5 GHz", "Clients"]).style(bold))
    .row_highlight_style(Style::default().bg(Color::DarkGray))
    .block(Block::bordered().title(" Access points "));
    f.render_stateful_widget(table, devices, sel);

    let current = sel.selected().and_then(|i| st.snapshots.get(i)).and_then(|s| s.as_ref());
    let metrics = current.and_then(|s| s.metrics.as_ref().ok());
    let title = format!(" Clients · {} ", current.map(|s| s.device.as_str()).unwrap_or("-"));
    let mut cl: Vec<&hive_core::Client> = metrics.map(|m| m.clients.iter().collect()).unwrap_or_default();
    cl.sort_by_key(|c| (c.band, std::cmp::Reverse(c.rssi_dbm)));
    let rows = cl.into_iter().map(|c| {
        let weak = c.rssi_dbm.is_some_and(|r| r < -75);
        Row::new(vec![
            c.mac.to_string(),
            opt(c.ip),
            opt(c.band),
            opt(c.channel),
            opt(c.width.map(|w| w.mhz())),
            opt(c.rssi_dbm),
            opt(c.snr_db),
            opt(c.tx_rate_mbps),
            opt(c.rx_rate_mbps),
            c.ssid.clone().unwrap_or_default(),
        ])
        .style(if weak { Style::default().fg(Color::Yellow) } else { Style::default() })
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(18),
            Constraint::Length(16),
            Constraint::Length(7),
            Constraint::Length(4),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(5),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Min(10),
        ],
    )
    .header(Row::new(["MAC", "IP", "Band", "Ch", "Width", "dBm", "SNR", "Tx Mb", "Rx Mb", "SSID"]).style(bold))
    .block(Block::bordered().title(title));
    f.render_widget(table, clients);

    let [radios_area, alerts_area] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(bottom);
    let mut lines: Vec<Line> = Vec::new();
    if let Some(m) = metrics {
        for r in &m.radios {
            lines.push(Line::from(format!(
                "{} {}: ch {}  tx {} dBm  noise {} dBm  util {}%",
                r.id,
                r.band,
                opt(r.channel),
                opt(r.tx_power_dbm),
                opt(r.noise_floor_dbm),
                opt(r.utilization_pct)
            )));
        }
        for nb in &m.neighbors {
            lines.push(Line::from(format!("neighbour {:?} {} {}", nb.kind, nb.mac, opt(nb.ip))));
        }
    }
    f.render_widget(Paragraph::new(lines).block(Block::bordered().title(" Radios & neighbours ")), radios_area);

    let alerts: Vec<Line> = if st.alerts.is_empty() {
        vec![Line::from("no alert").style(Style::default().fg(Color::Green))]
    } else {
        st.alerts.iter().map(|a| Line::from(a.to_string()).style(Style::default().fg(Color::Red))).collect()
    };
    f.render_widget(Paragraph::new(alerts).block(Block::bordered().title(" Alerts ")), alerts_area);
}
