// SPDX-License-Identifier: GPL-3.0-or-later
//! Looking around on one student PC's disk (file window of the teacher UI). Called only from
//! `server-ui`; there is deliberately no REST or MCP route (OWASP A01).

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use elab_proto::messages::{FxListHeader, FxListingHeader, FxOp, FxOpHeader, MAX_LISTING_ENTRIES};
use elab_proto::validate::{ProfileShortcut, split_profile_shortcut, validate_file_name};
use elab_proto::{Frame, FrameKind, sanitize_display_text};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::rest::SharedHub;
use crate::transport::{ClientTx, LiveSessions};

const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// Deleting a big folder takes a while.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(60);
/// Looking around is audited once per PC in this period; every change is audited.
const AUDIT_EVERY: Duration = Duration::from_secs(600);

/// The connection of a PC whose client can show its files.
pub(crate) fn browsable<'a>(s: &'a LiveSessions, host_id: &str) -> Result<&'a ClientTx, String> {
    let tx = s.senders.get(host_id).ok_or("bilgisayar çevrimdışı")?;
    if !tx.file_browser {
        return Err("bu bilgisayarın istemci sürümü eski; önce güncelleyin".into());
    }
    Ok(tx)
}

async fn ask(st: &SharedHub, host_id: &str, request_id: String, frame: Frame, wait: Duration) -> Result<FxListingHeader, String> {
    let (tx, answer) = {
        let mut s = st.sessions.lock().await;
        let tx = browsable(&s, host_id)?.clone();
        let (waiter, answer) = oneshot::channel();
        s.fx_waiters.insert(request_id.clone(), (host_id.to_owned(), waiter));
        (tx, answer)
    };
    let result = match tx.send_control(frame).await {
        Err(e) => Err(e),
        Ok(()) => match tokio::time::timeout(wait, answer).await {
            Ok(Ok(listing)) if listing.ok => Ok(listing),
            Ok(Ok(listing)) => Err(sanitize_display_text(&listing.error, 200)),
            Ok(Err(_)) => Err("bağlantı koptu".into()),
            Err(_) => Err("bilgisayar yanıt vermedi".into()),
        },
    };
    st.sessions.lock().await.fx_waiters.remove(&request_id);
    result
}

/// Content of `path`, folders first; an empty path lists the shortcuts and drives.
pub async fn list_folder(st: &SharedHub, host_id: &str, path: &str) -> Result<FxListingHeader, String> {
    {
        let mut hub = st.hub.lock().await;
        let mut s = st.sessions.lock().await;
        browsable(&s, host_id)?;
        if s.browse_audited.get(host_id).is_none_or(|t| t.elapsed() > AUDIT_EVERY) {
            s.browse_audited.insert(host_id.to_owned(), Instant::now());
            hub.audit.record("app", "files.browse", vec![host_id.to_owned()], path);
            st.persist(&hub);
        }
    }
    let request = FxListHeader { request_id: Uuid::new_v4().to_string(), path: path.to_owned() };
    let header_json = serde_json::to_string(&request).map_err(|e| e.to_string())?;
    let frame = Frame { kind: FrameKind::FxList, header_json, payload: Vec::new() };
    let mut listing = ask(st, host_id, request.request_id, frame, LIST_TIMEOUT).await?;
    clean_listing(&mut listing, path.is_empty());
    Ok(listing)
}

/// The names come from the student PC and are sent back in later requests, so only plain ones stay.
fn clean_listing(listing: &mut FxListingHeader, root: bool) {
    listing.truncated |= listing.entries.len() > MAX_LISTING_ENTRIES;
    listing.entries.truncate(MAX_LISTING_ENTRIES);
    listing.entries.retain(|e| {
        if root {
            let drive = matches!(e.name.as_bytes(), [d, b':', b'\\'] if d.is_ascii_alphabetic());
            e.is_dir && (drive || matches!(split_profile_shortcut(&e.name), Some((ProfileShortcut::Desktop | ProfileShortcut::Documents | ProfileShortcut::Downloads, ""))))
        } else {
            validate_file_name(&e.name).is_ok()
        }
    });
    if !root {
        listing.entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    }
}

/// New folder, rename or delete. Refusals of system folders and links happen on the client, where
/// the real path is known.
pub async fn change(st: &SharedHub, host_id: &str, op: FxOp) -> Result<(), String> {
    let (action, detail) = match &op {
        FxOp::NewFolder { parent, name } => ("files.new_folder", format!("{parent} + {name}")),
        FxOp::Rename { path, new_name } => ("files.rename", format!("{path} -> {new_name}")),
        FxOp::Delete { path } => ("files.delete", path.clone()),
    };
    let request = FxOpHeader { request_id: Uuid::new_v4().to_string(), op };
    let header_json = serde_json::to_string(&request).map_err(|e| e.to_string())?;
    let frame = Frame { kind: FrameKind::FxOp, header_json, payload: Vec::new() };
    let result = ask(st, host_id, request.request_id, frame, CHANGE_TIMEOUT).await.map(|_| ());
    let outcome = result.as_ref().err().map_or("tamam", String::as_str);
    let mut hub = st.hub.lock().await;
    let detail = sanitize_display_text(&format!("{detail}: {outcome}"), 400);
    hub.audit.record("app", action, vec![host_id.to_owned()], detail);
    st.persist(&hub);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use elab_proto::messages::FxEntry;

    #[test]
    fn listing_from_a_pc_is_cleaned_and_sorted() {
        let entry = |name: &str, is_dir| FxEntry { name: name.into(), is_dir, size: 0, modified: 0 };
        let mut listing = FxListingHeader {
            entries: vec![entry("b.txt", false), entry(r"..\x", true), entry("Ödev", true), entry("..", true)],
            ..Default::default()
        };
        clean_listing(&mut listing, false);
        assert_eq!(listing.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Ödev", "b.txt"]);

        let mut root = FxListingHeader {
            entries: vec![entry("Masaüstü", true), entry(r"D:\", true), entry(r"D:\x", true), entry(r"\\sunucu", true)],
            ..Default::default()
        };
        clean_listing(&mut root, true);
        assert_eq!(root.entries.len(), 2);
    }
}
