// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab server core (`#![forbid(unsafe_code)]`).

#![forbid(unsafe_code)]

pub mod approval;
pub mod audit;
pub mod bench;
pub mod broadcast;
pub mod browse;
pub mod files;
pub mod hub;
pub mod lesson;
pub mod mcp_http;
pub mod remote;
pub mod rest;
pub mod store;
pub mod transport;
pub mod update_job;
pub mod wol;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use elab_proto::messages::{CanaryStatus, FreezeSummary};
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    use crate::hub::{HostRecord, ServerHub, TargetSelector};
    use crate::rest::{SharedHub, build_router};

    fn sample_host(id: &str) -> HostRecord {
        HostRecord {
            id: id.into(),
            alias: String::new(),
            hostname: id.into(),
            account_name: format!("LAB5-{id}"),
            room: "BT Lab 1".into(),
            os_version: "Windows 11 26H2".into(),
            os_edition: "Education".into(),
            is_win10: false,
            online: true,
            locked: false,
            mac: "AA:BB:CC:11:22:33".into(),
            ip: "192.168.1.31".into(),
            netmask: "255.255.255.0".into(),
            fg_app: "Word".into(),
            freeze: FreezeSummary {
                supported: true,
                uwf_enabled: true,
                current_enabled: true,
                next_enabled: true,
                authorized: true,
                canary: CanaryStatus::Ok,
                protected_volumes: vec!["C:".into()],
                overlay_used_mb: 1200,
                overlay_max_mb: 8192,
            },
            folder_used_mb: 120,
            folder_total_mb: 1024,
            usb_blocked: true,
            internet_blocked: false,
            sites_enabled: true,
            sites_applied_version: 1,
            service_ram_mb: 6.0,
            helper_ram_mb: 12.0,
            cpu_percent: 1.5,
            cert_serial: format!("serial-{id}"),
            cert_sha256: String::new(),
            app_version: String::new(),
            last_result: None,
            last_seen_unix: 0,
            muted: None,
            student_name: String::new(),
        }
    }

    #[test]
    fn target_resolution_and_sticky_freeze_alerts() {
        let mut hub = ServerHub::new("BT Lab 1", "adm", "mcp");
        hub.upsert_host(sample_host("PC-01"));
        assert!(hub.resolve_targets(&TargetSelector::default()).is_err());

        let targets = hub.resolve_targets(&TargetSelector { all: true, ..Default::default() }).unwrap();
        assert_eq!(targets, vec!["PC-01"]);

        // Unauthorized UWF disable raises sticky alert
        hub.update_freeze_state(
            "PC-01",
            FreezeSummary {
                supported: true,
                uwf_enabled: true,
                current_enabled: false,
                next_enabled: false,
                authorized: false,
                canary: CanaryStatus::Fail,
                ..Default::default()
            },
        );
        assert!(!hub.alerts.is_empty());

        // Recovery clears sticky alert only when both current+next enabled AND canary ok
        hub.update_freeze_state(
            "PC-01",
            FreezeSummary {
                supported: true,
                uwf_enabled: true,
                current_enabled: true,
                next_enabled: true,
                authorized: true,
                canary: CanaryStatus::Ok,
                ..Default::default()
            },
        );
        assert!(hub.alerts.is_empty());
    }

    #[tokio::test]
    async fn rest_enforces_token_host_rebinding_and_mcp_restrictions() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        hub.upsert_host(sample_host("PC-01"));
        let app = build_router(SharedHub::in_memory(Arc::new(Mutex::new(hub))));

        // Missing token -> 401
        let r = app
            .clone()
            .oneshot(Request::builder().uri("/api/info").header(header::HOST, "127.0.0.1:7080").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // Fake Host header (DNS rebinding) -> 403
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/info")
                    .header(header::HOST, "evil.example.com")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        // MCP token cannot call revoke or screenshot (default off) or files/send
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/hosts/PC-01")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hosts/PC-01/screenshot")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);

        // MCP power request requires approval (202 Accepted)
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/actions")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"reboot","targets":{"ids":["PC-01"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::ACCEPTED);

        // Admin sending files to C:\Windows is rejected (400)
        let r = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/files/send")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"to":"C:\\Windows\\System32","targets":{"all":true}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    async fn read_json(resp: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn attach_fake_session(
        sessions: &mut crate::transport::LiveSessions,
        host_id: &str,
    ) -> (tokio::sync::mpsc::Receiver<elab_proto::Frame>, tokio::sync::mpsc::Receiver<elab_proto::Frame>) {
        let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(16);
        let (bulk_tx, bulk_rx) = tokio::sync::mpsc::channel(16);
        sessions.senders.insert(
            host_id.to_owned(),
            crate::transport::ClientTx::new(ctrl_tx, bulk_tx, 1, "192.168.1.10".into()),
        );
        (ctrl_rx, bulk_rx)
    }

    #[tokio::test]
    async fn lock_bench_unlocks_again_and_leaves_pcs_locked_by_the_teacher_alone() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        for id in ["PC-01", "PC-02", "PC-03"] {
            let mut host = sample_host(id);
            host.locked = id == "PC-02";
            hub.upsert_host(host);
        }
        let shared = SharedHub::in_memory(Arc::new(Mutex::new(hub)));
        let (mut rx1, _b1) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-01");
        let (mut rx2, _b2) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-02");
        let targets = ["PC-01", "PC-02", "PC-03"].map(String::from);
        let (st, ids) = (shared.clone(), targets.clone());
        let bench = tokio::spawn(async move { crate::bench::run(&st, "mcp", "lock", &ids).await });

        let command = |f: elab_proto::Frame| {
            serde_json::from_str::<elab_proto::messages::CommandMsg>(&f.header_json).unwrap()
        };
        let lock = command(rx1.recv().await.unwrap());
        assert!(matches!(lock.action, elab_proto::messages::ClientAction::Lock { .. }));
        shared.sessions.lock().await.probes.answer("PC-01", &lock.request_id, true, "kilitlendi");
        let next = command(rx1.recv().await.unwrap());
        assert_eq!(next.action, elab_proto::messages::ClientAction::Unlock);

        let report = bench.await.unwrap();
        assert_eq!((report["measured"].as_u64(), report["p50_ms"].is_u64()), (Some(1), true));
        assert_eq!(report["results"].as_array().unwrap().len(), 3);
        assert!(rx2.try_recv().is_err(), "a locked PC must not end up unlocked");
        let log = shared.hub.lock().await;
        assert!(log.audit.recent(1)[0].result.contains("1/3 PC"));
    }

    #[tokio::test]
    async fn a_pc_that_takes_nothing_holds_up_nobody_else() {
        use elab_proto::messages::ClientAction::Unlock;
        use std::time::Duration;
        let mut s = crate::transport::LiveSessions::default();
        let (_rx1, _b1) = attach_fake_session(&mut s, "PC-01");
        let (mut rx2, _b2) = attach_fake_session(&mut s, "PC-02");
        let (stuck, other) = (s.senders["PC-01"].clone(), s.senders["PC-02"].clone());
        // Nobody reads this queue: it fills up.
        while tokio::time::timeout(Duration::from_millis(50), stuck.send_action(Unlock)).await.is_ok() {}

        let sending = tokio::spawn(crate::transport::send_actions(vec![(stuck, Unlock), (other, Unlock)]));
        let got = tokio::time::timeout(Duration::from_secs(1), rx2.recv()).await;
        assert!(got.is_ok_and(|f| f.is_some()));
        assert_eq!(sending.await.unwrap(), 1);
    }

    #[tokio::test]
    async fn exec_leaves_its_command_in_the_audit_log() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        hub.upsert_host(sample_host("PC-01"));
        hub.mcp_exec_enabled = true;
        let shared = SharedHub::in_memory(Arc::new(Mutex::new(hub)));
        let (mut rx, _bulk) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-01");
        let body = r#"{"action":"exec","targets":{"ids":["PC-01"]},
            "params":{"program":"ipconfig.exe","args":["/all"]}}"#;
        let resp = build_router(shared.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/actions")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "a few PCs need no approval once exec is on");
        assert!(rx.try_recv().is_ok());
        let log = shared.hub.lock().await;
        let entry = &log.audit.recent(1)[0];
        assert_eq!((entry.actor.as_str(), entry.action.as_str()), ("mcp", "exec"));
        assert_eq!(entry.result, "ipconfig.exe /all → ok");
    }

    #[tokio::test]
    async fn wake_reports_pcs_without_a_known_mac() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        for (id, mac) in [("PC-01", "AA:BB:CC:11:22:33"), ("PC-02", "")] {
            hub.upsert_host(HostRecord { mac: mac.into(), ..sample_host(id) });
        }
        assert!(hub.hosts["PC-01"].wol_target().is_some());
        let shared = SharedHub::in_memory(Arc::new(Mutex::new(hub)));
        let resp = build_router(shared.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/actions")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"wake","targets":{"all":true}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let log = shared.hub.lock().await;
        assert_eq!(log.audit.recent(1)[0].result, "1/2 bilgisayarın MAC adresi bilinmiyor");
    }

    #[tokio::test]
    async fn pcs_are_told_once_when_the_window_is_hidden_or_shown() {
        let mut s = crate::transport::LiveSessions::default();
        let (mut rx, _bulk) = attach_fake_session(&mut s, "PC-01");
        s.set_grid_hidden(false);
        assert!(rx.try_recv().is_err(), "shown is what the PCs assume");
        for hidden in [true, true, false] {
            s.set_grid_hidden(hidden);
        }
        let told: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .inspect(|f| assert_eq!(f.kind, elab_proto::FrameKind::Thumb))
            .map(|f| f.header_json)
            .collect();
        assert_eq!(told, [r#"{"watched":false}"#, r#"{"watched":true}"#]);
    }

    #[tokio::test]
    async fn retry_serves_the_others_when_one_pcs_file_is_gone() {
        let dir = std::env::temp_dir().join(format!("elab-retry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("var.txt"), b"abc").unwrap();
        let paths = ["silindi.txt", "var.txt"].map(|n| dir.join(n).to_string_lossy().into_owned());

        let shared = SharedHub::in_memory(Arc::new(Mutex::new(ServerHub::new("BT Lab 1", "adm", "mcp"))));
        let mut job = crate::files::SendJob::new("eski".into(), "Masaüstü".into(), paths.to_vec(), elab_proto::messages::OverwritePolicy::Rename);
        for (pc, file) in [("PC-01", "silindi.txt"), ("PC-02", "var.txt")] {
            job.add_pc(pc, &[(file.into(), 3)]);
            job.stop_pc(pc, "bağlantı koptu");
        }
        shared.sessions.lock().await.send_job = Some(job);

        let left_out = crate::rest::retry_failed_send(&shared).await.unwrap();
        assert_eq!(left_out.len(), 1);
        let rows = shared.sessions.lock().await.send_job.as_ref().unwrap().rows();
        assert_eq!(rows["PC-01"].text, "eksik dosyalar artık bu bilgisayarda yok");
        assert_eq!(rows["PC-02"].text, "çevrimdışı", "it was tried again");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn site_list_edit_reaches_only_pcs_with_the_block_on() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        for id in ["PC-01", "PC-02", "PC-03"] {
            let mut host = sample_host(id);
            host.sites_enabled = id != "PC-02";
            hub.upsert_host(host);
        }
        let shared = SharedHub::in_memory(Arc::new(Mutex::new(hub)));
        let (mut rx1, _b1) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-01");
        let (mut rx2, _b2) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-02");
        let resp = build_router(shared.clone())
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/sites")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"domains":["oyun.com"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!((body["dispatched"].as_u64(), body["offline"].as_u64()), (Some(1), Some(1)));
        assert_eq!(body["failed"], 0);
        assert!(rx1.try_recv().unwrap().header_json.contains("oyun.com"));
        assert!(rx2.try_recv().is_err());
    }

    #[tokio::test]
    async fn pcs_left_out_of_a_new_broadcast_are_told_to_stop_the_old_one() {
        let mut sessions = crate::transport::LiveSessions::default();
        let (mut rx1, _b1) = attach_fake_session(&mut sessions, "PC-01");
        let (mut rx2, _b2) = attach_fake_session(&mut sessions, "PC-02");
        let out = crate::transport::show_dropouts(&sessions, &["PC-01".to_owned()]);
        crate::transport::send_show_stop(out).await;
        assert!(rx1.try_recv().is_err());
        assert_eq!(rx2.try_recv().unwrap().kind, elab_proto::FrameKind::ShowStop);
    }

    #[tokio::test]
    async fn pc_that_stops_reading_is_disconnected_instead_of_blocking_commands() {
        let mut sessions = crate::transport::LiveSessions::default();
        let (_rx, _bulk_rx) = attach_fake_session(&mut sessions, "PC-01");
        let tx = sessions.senders["PC-01"].clone();
        let unlock = || elab_proto::messages::ClientAction::Unlock;
        for _ in 0..16 {
            tx.send_action(unlock()).await.unwrap();
        }
        let mut closing = tx.shutdown.subscribe();
        assert!(!*closing.borrow_and_update());
        assert!(tx.send_action(unlock()).await.is_err());
        assert!(*closing.borrow());
        // Later commands do not wait for it again.
        let started = std::time::Instant::now();
        assert!(tx.send_action(unlock()).await.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn rest_approval_dispatches_once_with_original_params_and_blocks_unknown_or_kvkk_bypass() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        for i in 1..=4 {
            hub.upsert_host(sample_host(&format!("PC-0{i}")));
        }
        let shared = SharedHub::in_memory(Arc::new(Mutex::new(hub)));
        let (mut ctrl_rx, _bulk_rx) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-01");
        let app = build_router(shared.clone());

        // Unknown action must return 400 (never fake 200 ok:true, dispatched:0 — AGENTS §5.6).
        let r_bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/actions")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"nonexistent_verb","targets":{"ids":["PC-01"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_bad.status(), StatusCode::BAD_REQUEST);

        // Server-side freeze_commit / freeze_volumes validation must reject credential hives & C: unprotect.
        for bad_body in [
            r#"{"action":"freeze_commit","targets":{"ids":["PC-01"]},"params":{}}"#,
            r#"{"action":"freeze_commit","targets":{"ids":["PC-01"]},"params":{"reg_key":"HKLM\\SAM\\Domains"}}"#,
            r#"{"action":"freeze_commit","targets":{"ids":["PC-01"]},"params":{"reg_key":"HKLM\\SECURITY"}}"#,
            r#"{"action":"freeze_volumes","targets":{"ids":["PC-01"]},"params":{"acik":["C:"]}}"#,
        ] {
            let r = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/actions")
                        .header(header::HOST, "127.0.0.1:7080")
                        .header(header::AUTHORIZATION, "Bearer admin-secret")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(bad_body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "must reject: {bad_body}");
        }

        // Local MCP screenshot/bench actions are allowed without the removed KVKK toggle.
        let r_bench = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/actions")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"bench","targets":{"ids":["PC-01"]},"params":{"op":"screenshot"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(r_bench.status(), StatusCode::FORBIDDEN);
        while ctrl_rx.try_recv().is_ok() {}

        // MCP message to >3 PCs waits for teacher approval, then dispatches ONCE with original text.
        let r_req = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/actions")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"message","targets":{"all":true},"params":{"text":"Orijinal Sinav Mesaji","timeout":45}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_req.status(), StatusCode::ACCEPTED);
        let approval_id = read_json(r_req).await["approval_id"].as_str().unwrap().to_owned();
        assert!(ctrl_rx.try_recv().is_err(), "unapproved request must not dispatch early");

        // MCP cannot approve its own request.
        let r_self = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/approvals/{approval_id}/decide"))
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"approved":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_self.status(), StatusCode::FORBIDDEN);

        // Admin approves -> exactly ONE frame reaches PC-01 with the verbatim original text.
        let r_ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/approvals/{approval_id}/decide"))
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"approved":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_ok.status(), StatusCode::OK);
        let sent = ctrl_rx.try_recv().expect("approved command must reach live session");
        assert_eq!(sent.kind, elab_proto::FrameKind::Cmd);
        assert!(sent.header_json.contains("Orijinal Sinav Mesaji"));

        // Re-submitting the same approval must NOT dispatch a second time.
        let r_dup = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/approvals/{approval_id}/decide"))
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"approved":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_dup.status(), StatusCode::OK);
        assert!(ctrl_rx.try_recv().is_err(), "duplicate approval must not re-dispatch");
    }

    #[tokio::test]
    async fn rest_emergency_uninstall_files_backup_and_actor_sanitization_work() {
        let mut hub = ServerHub::new("BT Lab 1", "admin-secret", "mcp-secret");
        hub.upsert_host(sample_host("PC-01"));
        let secret = elab_pki::derive_uninstall_secret_hex(&[0x77u8; 32]);
        hub.client_secrets.insert("PC-01".into(), secret.clone());
        let shared = SharedHub::in_memory(Arc::new(Mutex::new(hub)));
        let (mut ctrl_rx, _bulk_rx) = attach_fake_session(&mut *shared.sessions.lock().await, "PC-01");
        let app = build_router(shared.clone());

        // Uninstall code: MCP forbidden; Admin gets valid 16-hex code verifiable offline, never the secret.
        let r_mcp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hosts/PC-01/uninstall-code")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_mcp.status(), StatusCode::FORBIDDEN);

        let r_code = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hosts/PC-01/uninstall-code")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header("x-lab-actor", "bad actor;drop")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_code.status(), StatusCode::OK);
        let v_code = read_json(r_code).await;
        let code = v_code["code"].as_str().unwrap();
        assert!(!v_code.to_string().contains(&secret), "secret must never leak in REST response");
        assert!(elab_pki::verify_uninstall_code(&secret, "PC-01", code, chrono::Utc::now().timestamp()));
        // Invalid `x-lab-actor` (spaces/punctuation) must fall back to plain `admin` (no spoofing).
        assert_eq!(shared.hub.lock().await.audit.recent(1).last().unwrap().actor, "admin");

        // Valid `x-lab-actor` label is always prefixed with the authenticated `admin:` role.
        let r_code2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hosts/PC-01/uninstall-code")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header("x-lab-actor", "elabctl_01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_code2.status(), StatusCode::OK);
        assert_eq!(shared.hub.lock().await.audit.recent(1).last().unwrap().actor, "admin:elabctl_01");

        // Emergency password: short rejected, MCP forbidden, Admin >=10 chars pushes Argon2id hash (never plaintext).
        let r_emg = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/settings/emergency")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"SuperGucluAcilParola2026!"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_emg.status(), StatusCode::OK);
        let cfg_frame = ctrl_rx.try_recv().expect("Config frame must be pushed to connected client");
        assert!(cfg_frame.header_json.contains("$argon2id$"));
        assert!(!cfg_frame.header_json.contains("SuperGucluAcilParola2026!"));

        // `files/send` with nonexistent local file must return 400 (no fake success).
        let r_send = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/files/send")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"to":"D:\\Sinav","paths":["Z:\\yok-boyle-dosya-999.txt"],"targets":{"ids":["PC-01"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_send.status(), StatusCode::BAD_REQUEST);

        // `files/collect` rejects invalid `name_by` (400), honors `name_by: "pc"` and
        // `GET /api/files/collect/{id}` (Admin OK, MCP forbidden).
        let r_col_bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/files/collect")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"from":"Masaüstü\\Sinav","name_by":"yanlis","targets":{"ids":["PC-01"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_col_bad.status(), StatusCode::BAD_REQUEST);

        let r_col = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/files/collect")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"from":"Masaüstü\\Sinav","name_by":"pc","out_dir":"D:\\Toplanan","targets":{"ids":["PC-01"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_col.status(), StatusCode::OK);
        let job_id = read_json(r_col).await["job_id"].as_str().unwrap().to_owned();
        let fx_frame = ctrl_rx.try_recv().expect("FxGet dispatched to PC-01");
        assert!(fx_frame.header_json.contains("\"by_pc\""));

        let r_st_mcp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/files/collect/{job_id}"))
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer mcp-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_st_mcp.status(), StatusCode::FORBIDDEN);

        let r_st_adm = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/files/collect/{job_id}"))
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_st_adm.status(), StatusCode::OK);
        assert_eq!(read_json(r_st_adm).await["out_dir"], "D:\\Toplanan");

        // Backup export -> import roundtrip (Admin OK, MCP forbidden).
        let r_exp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/backup/export")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"CokGucluYedekParolasi2026!"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_exp.status(), StatusCode::OK);
        let lkb_b64 = read_json(r_exp).await["lkb_b64"].as_str().unwrap().to_owned();

        let r_imp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/backup/import")
                    .header(header::HOST, "127.0.0.1:7080")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::json!({
                        "password": "CokGucluYedekParolasi2026!",
                        "lkb_b64": lkb_b64
                    }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_imp.status(), StatusCode::OK);

        // GET /api/hosts exposes sanitized `last_result` for both Admin and MCP without leaking secrets.
        {
            let mut h = shared.hub.lock().await;
            h.record_command_result("PC-01", "req-99", "freeze_on", false, "uwfmgr hata (2)\r\n", 1_700_000_099);
        }
        for tok in ["Bearer admin-secret", "Bearer mcp-secret"] {
            let r_hosts = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/hosts")
                        .header(header::HOST, "127.0.0.1:7080")
                        .header(header::AUTHORIZATION, tok)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_hosts.status(), StatusCode::OK);
            let list = read_json(r_hosts).await;
            let pc1 = list
                .as_array()
                .unwrap()
                .iter()
                .find(|h| h["id"] == "PC-01")
                .expect("PC-01 present");
            assert_eq!(pc1["last_result"]["request_id"], "req-99");
            assert_eq!(pc1["last_result"]["action"], "freeze_on");
            assert_eq!(pc1["last_result"]["ok"], false);
            assert_eq!(pc1["last_result"]["message"], "uwfmgr hata (2)");
            assert_eq!(pc1["last_result"]["at_unix"], 1_700_000_099);
        }
    }
}
