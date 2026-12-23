// SPDX-License-Identifier: GPL-3.0-or-later
//! `elabctl bench`: time from sending a command until the PC has carried it out (plan.md §4).

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use elab_proto::messages::{ClientAction, NO_USER_ON_SCREEN};
use serde_json::json;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::rest::SharedHub;
use crate::transport::ClientTx;

/// Longer than a PC waits for its own screen helper, so that its error still arrives.
const ANSWER_WAIT: Duration = Duration::from_secs(8);

type Outcome = Result<(), String>;

struct Probe {
    host_id: String,
    /// The answer to a screenshot command only confirms the request; the picture ends the probe.
    picture: bool,
    answered: bool,
    done: oneshot::Sender<Outcome>,
}

/// Commands being timed right now, by `request_id`.
#[derive(Default)]
pub struct Probes(HashMap<String, Probe>);

impl Probes {
    pub(crate) fn answer(&mut self, host_id: &str, request_id: &str, ok: bool, message: &str) {
        let Some(probe) = self.0.get_mut(request_id).filter(|p| p.host_id == host_id) else { return };
        if ok && probe.picture {
            probe.answered = true;
            return;
        }
        if let Some(probe) = self.0.remove(request_id) {
            let shown = ok && !message.starts_with(NO_USER_ON_SCREEN);
            let _ = probe.done.send(if shown { Ok(()) } else { Err(message.to_owned()) });
        }
    }

    /// A picture of this PC arrived.
    pub(crate) fn picture(&mut self, host_id: &str) {
        let ready = |p: &Probe| p.host_id == host_id && p.answered;
        while let Some(id) = self.0.iter().find(|(_, p)| ready(p)).map(|(id, _)| id.clone()) {
            if let Some(probe) = self.0.remove(&id) {
                let _ = probe.done.send(Ok(()));
            }
        }
    }

    /// Its connection is gone: the waiting side sees the closed channel.
    pub(crate) fn drop_pc(&mut self, host_id: &str) {
        self.0.retain(|_, p| p.host_id != host_id);
    }
}

/// Nearest-rank percentile of sorted values.
fn percentile(sorted: &[u64], percent: usize) -> Option<u64> {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

/// Times `op` (`lock`, else a picture) on all targets at once.
pub async fn run(st: &SharedHub, actor: &str, op: &str, targets: &[String]) -> serde_json::Value {
    let picture = op != "lock";
    let mut skipped = Vec::new();
    // Plain tasks: they finish (and unlock) even if the caller goes away meanwhile.
    let mut running = Vec::new();
    {
        let mut hub = st.hub.lock().await;
        let sessions = st.sessions.lock().await;
        hub.audit.record(actor, "bench", targets.to_vec(), op);
        st.persist(&hub);
        for id in targets {
            match sessions.senders.get(id) {
                None => skipped.push((id.clone(), "çevrimdışı")),
                // The probe ends with an unlock, which must not free a PC the teacher locked
                // (OWASP A01: MCP may measure without approval but not unlock).
                Some(_) if !picture && hub.hosts.get(id).is_some_and(|h| h.locked) => {
                    skipped.push((id.clone(), "zaten kilitli, ölçülmedi"));
                }
                Some(tx) => {
                    let task = tokio::spawn(probe(st.clone(), id.clone(), tx.clone(), picture));
                    running.push((id.clone(), task));
                }
            }
        }
    }

    let mut times = Vec::new();
    let mut results = Vec::new();
    for (id, task) in running {
        match task.await.unwrap_or_else(|e| Err(e.to_string())) {
            Ok(ms) => {
                times.push(ms);
                results.push(json!({ "host": id, "ms": ms }));
            }
            Err(e) => results.push(json!({ "host": id, "ms": null, "error": e })),
        }
    }
    results.extend(skipped.into_iter().map(|(id, why)| json!({ "host": id, "ms": null, "error": why })));
    times.sort_unstable();
    let (p50, p95) = (percentile(&times, 50), percentile(&times, 95));

    let mut hub = st.hub.lock().await;
    let summary = match (p50, p95) {
        (Some(p50), Some(p95)) => format!("{op}: p50 {p50} ms, p95 {p95} ms ({}/{} PC)", times.len(), targets.len()),
        _ => format!("{op}: hiçbir PC ölçülemedi"),
    };
    hub.audit.record(actor, "bench.result", targets.to_vec(), summary);
    st.persist(&hub);
    json!({
        "ok": !times.is_empty(),
        "op": op,
        "targets": targets,
        "measured": times.len(),
        "p50_ms": p50,
        "p95_ms": p95,
        "results": results,
    })
}

async fn probe(st: SharedHub, host_id: String, tx: ClientTx, picture: bool) -> Result<u64, String> {
    let action =
        if picture { ClientAction::Screenshot } else { ClientAction::Lock { text: Some("Ölçüm testi".into()) } };
    let request_id = Uuid::new_v4().to_string();
    let (done, answer) = oneshot::channel();
    let entry = Probe { host_id: host_id.clone(), picture, answered: false, done };
    st.sessions.lock().await.probes.0.insert(request_id.clone(), entry);

    let started = Instant::now();
    let outcome = match tx.send_action_with_id(request_id.clone(), action).await {
        Err(e) => Err(e),
        Ok(_) => match tokio::time::timeout(ANSWER_WAIT, answer).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err("bağlantı koptu".into()),
            Err(_) => Err("süresinde yanıt gelmedi".into()),
        },
    };
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    st.sessions.lock().await.probes.0.remove(&request_id);

    // Also after a timeout: the lock may still appear. The teacher may have locked it meanwhile.
    if !picture && !st.hub.lock().await.hosts.get(&host_id).is_some_and(|h| h.locked) {
        let _ = tx.send_action(ClientAction::Unlock).await;
    }
    outcome.map(|()| ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        assert_eq!(percentile(&[], 50), None);
        assert_eq!(percentile(&[7], 95), Some(7));
        let ms: Vec<u64> = (1..=20).collect();
        assert_eq!((percentile(&ms, 50), percentile(&ms, 95)), (Some(10), Some(19)));
    }

    #[test]
    fn only_the_measured_pc_ends_its_probe_and_a_picture_counts_after_the_answer() {
        let mut probes = Probes::default();
        let mut add = |id: &str, picture| {
            let (done, rx) = oneshot::channel();
            probes.0.insert(id.into(), Probe { host_id: "PC-01".into(), picture, answered: false, done });
            rx
        };
        let (mut lock, mut shot, mut nobody) = (add("l", false), add("s", true), add("n", false));

        probes.answer("PC-02", "l", true, "kilitlendi");
        assert!(lock.try_recv().is_err(), "another PC cannot answer for it");
        probes.answer("PC-01", "l", true, "kilitlendi");
        assert_eq!(lock.try_recv(), Ok(Ok(())));

        probes.picture("PC-01");
        assert!(shot.try_recv().is_err(), "this one was on its way before");
        probes.answer("PC-01", "s", true, "istendi");
        probes.picture("PC-01");
        assert_eq!(shot.try_recv(), Ok(Ok(())));

        probes.answer("PC-01", "n", true, &format!("{NO_USER_ON_SCREEN}; sonra kilitlenecek"));
        assert!(matches!(nobody.try_recv(), Ok(Err(_))), "no lock was on screen");
    }
}
