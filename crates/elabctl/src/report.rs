// SPDX-License-Identifier: GPL-3.0-or-later
//! What `elabctl` shows a person; `--json` prints the server's reply unchanged.

use serde_json::Value;

/// Names come from student PCs: control characters could rewrite the terminal (OWASP A03).
fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).collect()
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// UTC time of the server in the clock of this PC.
fn local_time(v: &Value) -> String {
    let raw = text(v);
    chrono::DateTime::parse_from_rfc3339(&raw)
        .map_or(raw, |t| t.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M").to_string())
}

/// One row per line, columns padded to their longest cell.
fn table(rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        widths.resize(widths.len().max(row.len()), 0);
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    rows.iter().fold(String::new(), |mut out, row| {
        let cells: Vec<String> = row.iter().zip(&widths).map(|(cell, w)| format!("{cell:<w$}")).collect();
        out.push('\n');
        out.push_str(format!("  {}", cells.join("  ")).trim_end());
        out
    })
}

/// PC list with one detail per PC. Values of an offline PC are the last ones it reported.
pub fn hosts(v: &Value, detail: fn(&Value) -> String) -> String {
    let list = items(v);
    let online = list.iter().filter(|h| h["online"] == true).count();
    let rows: Vec<_> = list
        .iter()
        .map(|h| {
            let alias = text(&h["alias"]);
            let state = if h["online"] == true { "çevrimiçi" } else { "çevrimdışı" };
            let name = if alias.is_empty() { text(&h["hostname"]) } else { alias };
            vec![text(&h["id"]), name, state.to_owned(), detail(h)]
        })
        .collect();
    let note = if online < list.len() { "; çevrimdışı olanlarda son bilinen durum" } else { "" };
    format!("{} bilgisayar, {online} çevrimiçi{note}{}", list.len(), table(&rows))
}

pub fn general(h: &Value) -> String {
    let locked = if h["locked"] == true { "kilitli" } else { "" }.to_owned();
    let version = text(&h["app_version"]);
    let version = if version.is_empty() { version } else { format!("sürüm {version}") };
    let parts = [text(&h["room"]), locked, text(&h["fg_app"]), version];
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn freeze(h: &Value) -> String {
    let f = &h["freeze"];
    if f["supported"] != true {
        return "desteklenmiyor ya da bilinmiyor".into();
    }
    if f["uwf_enabled"] != true {
        return "UWF kapalı".into();
    }
    let (now, next) = (f["current_enabled"] == true, f["next_enabled"] == true);
    let mut out = if now { "donuk" } else { "çözük" }.to_owned();
    if now != next {
        out.push_str(if next { ", yeniden başlayınca donacak" } else { ", yeniden başlayınca çözülecek" });
    }
    if f["canary"] == "fail" {
        out.push_str(", KORUMA TESTİ BAŞARISIZ");
    }
    let volumes: Vec<String> = items(&f["protected_volumes"]).iter().map(text).collect();
    if !volumes.is_empty() {
        out.push_str(&format!(" · {}", volumes.join(" ")));
    }
    if let (Some(used), Some(max @ 1..)) = (f["overlay_used_mb"].as_u64(), f["overlay_max_mb"].as_u64()) {
        out.push_str(&format!(" · katman {used}/{max} MB"));
    }
    out
}

pub fn folder(h: &Value) -> String {
    match h["folder_total_mb"].as_u64() {
        Some(total @ 1..) => format!("O: {}/{total} MB dolu", h["folder_used_mb"].as_u64().unwrap_or(0)),
        _ => "O: yok ya da bilinmiyor".into(),
    }
}

pub fn usb(h: &Value) -> String {
    if h["usb_blocked"] == true { "USB engelli" } else { "USB serbest" }.into()
}

pub fn internet(h: &Value) -> String {
    if h["internet_blocked"] == true { "internet kapalı" } else { "internet açık" }.into()
}

pub fn sites(h: &Value) -> String {
    if h["sites_enabled"] != true {
        return "site engeli kapalı".into();
    }
    format!("site engeli açık · liste sürümü {}", h["sites_applied_version"].as_u64().unwrap_or(0))
}

pub fn site_list(v: &Value) -> String {
    let rows: Vec<_> = items(&v["domains"]).iter().map(|d| vec![text(d)]).collect();
    format!("{} engelli site (liste sürümü {}){}", rows.len(), v["version"], table(&rows))
}

pub fn info(v: &Value) -> String {
    format!(
        "ELab {} — {}\n  Bilgisayar: {} kayıtlı, {} çevrimiçi\n  CA SHA-256: {}",
        text(&v["version"]),
        text(&v["lab_name"]),
        v["hosts_total"],
        v["hosts_online"],
        text(&v["ca_sha256"]),
    )
}

pub fn enroll(v: &Value) -> String {
    match v["code"].as_str() {
        Some(_) if v["open"] == true => format!("Kayıt modu açık. Kod: {}", text(&v["code"])),
        _ => "Kayıt modu kapalı.".into(),
    }
}

pub fn alerts(v: &Value) -> String {
    let rows: Vec<_> = items(v)
        .iter()
        .map(|a| {
            let kind = match a["kind"].as_str().unwrap_or_default() {
                "freeze_disabled" => "dondurma kapalı",
                "canary_fail" => "koruma testi başarısız",
                "usb_tamper" => "USB engeli kurcalandı",
                "internet_tamper" => "internet engeli kurcalandı",
                _ => "bilinmeyen uyarı",
            };
            vec![local_time(&a["first_detected"]), text(&a["host_id"]), kind.into(), text(&a["detail"])]
        })
        .collect();
    format!("{} açık uyarı{}", rows.len(), table(&rows))
}

/// Keeps the file transfers of the audit log.
pub fn file_jobs(log: Value) -> Value {
    let Value::Array(mut list) = log else { return Value::Array(Vec::new()) };
    list.retain(|e| e["action"].as_str().is_some_and(|a| a.starts_with("files.")));
    Value::Array(list)
}

pub fn audit(v: &Value) -> String {
    let rows: Vec<_> = items(v)
        .iter()
        .map(|e| {
            let targets = items(&e["targets"]);
            let who = match targets {
                [one] => text(one),
                many => format!("{} PC", many.len()),
            };
            vec![local_time(&e["timestamp"]), text(&e["action"]), who, text(&e["result"])]
        })
        .collect();
    format!("{} dosya işi kaydı{}", rows.len(), table(&rows))
}

/// Problems of a send request, one per line.
pub fn send_errors(v: &Value) -> String {
    let rows: Vec<_> =
        items(&v["errors"]).iter().map(|e| vec![[text(&e["path"]), text(&e["reason"])].join(" ").trim().to_owned()]).collect();
    table(&rows)
}

pub fn failed_files(v: &Value) -> String {
    let rows: Vec<_> = items(&v["files"])
        .iter()
        .filter(|f| f["write_error"].is_string())
        .map(|f| vec![text(&f["host_id"]), text(&f["rel_path"]), text(&f["write_error"])])
        .collect();
    table(&rows)
}

pub fn bench(v: &Value) -> String {
    let rows: Vec<_> = items(&v["results"])
        .iter()
        .map(|r| {
            let took = r["ms"].as_u64().map_or_else(|| text(&r["error"]), |ms| format!("{ms} ms"));
            vec![text(&r["host"]), took]
        })
        .collect();
    let head = match (v["p50_ms"].as_u64(), v["p95_ms"].as_u64()) {
        (Some(p50), Some(p95)) => {
            format!("p50 {p50} ms, p95 {p95} ms ({}/{} bilgisayar)", v["measured"], items(&v["targets"]).len())
        }
        _ => "Hiçbir bilgisayar ölçülemedi.".to_owned(),
    };
    format!("{head}{}", table(&rows))
}

pub fn update_status(v: &Value) -> String {
    let mut out = format!("ELab {}", text(&v["server_version"]));
    let u = &v["updater"];
    if u.is_object() {
        out.push_str(&format!("\n  Kanal: {}", if u["channel"] == "beta" { "Test" } else { "Kararlı" }));
        if u["available"].is_object() {
            out.push_str(&format!("\n  GitHub'daki sürüm: {}", text(&u["available"]["version"])));
        }
        if u["state"] == "downloading" {
            out.push_str(&format!("\n  İndiriliyor: %{}", u["download_percent"]));
        }
        if u["ready_version"].is_string() {
            out.push_str(&format!("\n  Kurulmaya hazır: {}", text(&u["ready_version"])));
        }
        if u["updates_enabled"] != true {
            out.push_str("\n  Bu derleme güncelleme indirmez (yerel derleme)");
        }
        if u["last_error"].as_str().is_some_and(|e| !e.is_empty()) {
            out.push_str(&format!("\n  Son hata: {}", text(&u["last_error"])));
        }
    } else {
        out.push_str(&format!("\n  Güncelleyiciye ulaşılamadı: {}", text(&v["updater_error"])));
    }
    let rows: Vec<_> = items(&v["hosts"])
        .iter()
        .map(|h| {
            let id = text(&h["id"]);
            let version = text(&h["app_version"]);
            let job = match v["job"]["hosts"][id.as_str()]["status"].as_str().unwrap_or_default() {
                "bekliyor" => "bağlanması bekleniyor",
                "gonderildi" => "güncelleniyor",
                "geri_alindi" => "eski sürüme döndü",
                "ulasilamadi" => "ulaşılamadı",
                "hata" => "güncellenemedi",
                _ if h["older_than_server"] == true => "eski sürüm",
                _ => "",
            };
            vec![id, if version.is_empty() { "sürüm bilinmiyor".into() } else { version }, job.into()]
        })
        .collect();
    out + &table(&rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_list_names_every_pc_and_marks_old_values() {
        let v = json!([
            { "id": "PC-01", "hostname": "LAB1-01", "alias": "Ön sıra", "online": true, "locked": true, "room": "BT 1" },
            { "id": "PC-02", "hostname": "LAB1\u{1b}[2J-02", "alias": "", "online": false, "usb_blocked": true }
        ]);
        let out = hosts(&v, general);
        assert!(out.starts_with("2 bilgisayar, 1 çevrimiçi; çevrimdışı olanlarda son bilinen durum"), "{out}");
        assert!(out.contains("  PC-01  Ön sıra") && out.contains("BT 1 · kilitli"), "{out}");
        assert!(!out.contains('\u{1b}'), "a PC name must not control the terminal");
        assert!(hosts(&v, usb).contains("USB engelli"));
    }

    #[test]
    fn freeze_line_tells_what_the_next_start_brings() {
        let pc = |now, next| {
            json!({ "freeze": {
                "supported": true, "uwf_enabled": true, "current_enabled": now, "next_enabled": next,
                "canary": "ok", "protected_volumes": ["C:", "D:"], "overlay_used_mb": 10, "overlay_max_mb": 4096
            }})
        };
        assert_eq!(freeze(&pc(true, true)), "donuk · C: D: · katman 10/4096 MB");
        assert!(freeze(&pc(true, false)).starts_with("donuk, yeniden başlayınca çözülecek"));
        assert_eq!(freeze(&json!({})), "desteklenmiyor ya da bilinmiyor");
    }

    #[test]
    fn bench_shows_figures_and_why_a_pc_has_none() {
        let v = json!({
            "measured": 1, "p50_ms": 42, "p95_ms": 42, "targets": ["PC-01", "PC-02"],
            "results": [{ "host": "PC-01", "ms": 42 }, { "host": "PC-02", "ms": null, "error": "çevrimdışı" }]
        });
        let out = bench(&v);
        assert!(out.starts_with("p50 42 ms, p95 42 ms (1/2 bilgisayar)"), "{out}");
        assert!(out.contains("PC-02  çevrimdışı"), "{out}");
    }

    #[test]
    fn file_jobs_leave_out_other_log_entries() {
        let log = json!([
            { "timestamp": "x", "action": "files.send", "targets": ["PC-01"], "result": "Masaüstü (2/2 dosya)" },
            { "timestamp": "x", "action": "lock", "targets": ["PC-01"], "result": "ok" }
        ]);
        let jobs = file_jobs(log);
        assert_eq!(jobs.as_array().unwrap().len(), 1);
        assert!(audit(&jobs).contains("PC-01  Masaüstü (2/2 dosya)"));
    }

    #[test]
    fn enroll_code_and_update_state_are_visible() {
        assert_eq!(enroll(&json!({ "open": true, "code": "123456" })), "Kayıt modu açık. Kod: 123456");
        assert_eq!(enroll(&Value::Null), "Kayıt modu kapalı.");
        let v = json!({
            "server_version": "0.1.1", "updater": null, "updater_error": "servis yok", "job": null,
            "hosts": [{ "id": "PC-01", "app_version": "0.1.0", "older_than_server": true }]
        });
        let out = update_status(&v);
        assert!(out.contains("Güncelleyiciye ulaşılamadı: servis yok") && out.contains("PC-01  0.1.0  eski sürüm"), "{out}");
    }
}
