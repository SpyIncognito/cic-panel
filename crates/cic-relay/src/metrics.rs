//! Counts only, never card contents or who is connected: what `/metrics` serves.

use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub struct Metrics {
    pub connections_open: AtomicU64,
    pub connections_total: AtomicU64,
    pub handshakes_ok: AtomicU64,
    pub handshakes_refused: AtomicU64,
    pub cards_relayed: AtomicU64,
    pub cards_refused: AtomicU64,
    pub cards_dropped: AtomicU64,
    pub joins_ok: AtomicU64,
    pub joins_refused: AtomicU64,
    pub logins_ok: AtomicU64,
    pub logins_refused: AtomicU64,
    pub streams_open: AtomicU64,
    pub streams_total: AtomicU64,
    pub streams_refused: AtomicU64,
    pub stream_cards: AtomicU64,
    pub stream_cards_dropped: AtomicU64,
    pub stream_snapshots: AtomicU64,
}

pub(crate) fn add(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

impl Metrics {
    /// The Prometheus text format.
    pub fn render(&self) -> String {
        let rows: [(&str, &str, &str, &AtomicU64); 17] = [
            (
                "cic_connections_open",
                "gauge",
                "Fleet connections open now",
                &self.connections_open,
            ),
            (
                "cic_connections_total",
                "counter",
                "Fleet connections accepted",
                &self.connections_total,
            ),
            (
                "cic_handshakes_ok_total",
                "counter",
                "Handshakes completed",
                &self.handshakes_ok,
            ),
            (
                "cic_handshakes_refused_total",
                "counter",
                "Handshakes refused",
                &self.handshakes_refused,
            ),
            (
                "cic_cards_relayed_total",
                "counter",
                "Cards relayed",
                &self.cards_relayed,
            ),
            (
                "cic_cards_refused_total",
                "counter",
                "Cards refused as malformed or not the sender's own",
                &self.cards_refused,
            ),
            (
                "cic_cards_dropped_total",
                "counter",
                "Cards dropped by a rate cap or a full outbox",
                &self.cards_dropped,
            ),
            (
                "cic_joins_ok_total",
                "counter",
                "Event joins accepted",
                &self.joins_ok,
            ),
            (
                "cic_joins_refused_total",
                "counter",
                "Event joins refused",
                &self.joins_refused,
            ),
            (
                "cic_logins_ok_total",
                "counter",
                "Admin logins accepted",
                &self.logins_ok,
            ),
            (
                "cic_logins_refused_total",
                "counter",
                "Admin logins refused, wrong or rate limited",
                &self.logins_refused,
            ),
            (
                "cic_streams_open",
                "gauge",
                "Live page streams open now",
                &self.streams_open,
            ),
            (
                "cic_streams_total",
                "counter",
                "Live page streams opened",
                &self.streams_total,
            ),
            (
                "cic_streams_refused_total",
                "counter",
                "Live page streams refused: no such event, not a member, or a cap",
                &self.streams_refused,
            ),
            (
                "cic_stream_cards_total",
                "counter",
                "Cards sent on Live page streams, snapshots included",
                &self.stream_cards,
            ),
            (
                "cic_stream_cards_dropped_total",
                "counter",
                "Stream cards replaced by a later one before they were sent",
                &self.stream_cards_dropped,
            ),
            (
                "cic_stream_snapshots_total",
                "counter",
                "Snapshots sent on Live page streams",
                &self.stream_snapshots,
            ),
        ];
        let mut out = String::new();
        for (name, kind, help, value) in rows {
            let _ = writeln!(out, "# HELP {name} {help}");
            let _ = writeln!(out, "# TYPE {name} {kind}");
            let _ = writeln!(out, "{name} {}", value.load(Ordering::Relaxed));
        }
        out
    }
}
