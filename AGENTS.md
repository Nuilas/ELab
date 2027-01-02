# ELab — Proje Kuralları

## 1. Değişmez ortam kuralları
- Bu PC öğretmenin **kişisel bilgisayarı**. Burada hiçbir şey kurulmaz/denenmez: UWF, servis, hesap,
  bölüm, ağ, WFP, USB, hosts, `elab-client.exe`/`ELab.exe` çalıştırma YOK. Testler okulda yapılır.
- İzinli: kod okuma/yazma, `cargo check`, `cargo clippy`, `cargo build`.
- **`cargo test` çalıştırma** (test ikilisi çalıştırmaktır). `build.ps1` yalnız `-SkipTests` ile:
  `powershell -File build.ps1 -SkipTests`.
- Yanıt dili Türkçe; teknik, kısa. Dokunduğun dosyadaki OWASP Top 10 risklerini bildir.

## 2. Doğrulama kapısı
```powershell
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
```
Hata **ve uyarı** sıfır olmalı.

## 3. Karar kaynağı
- Tasarım ve kararlar: `plan.md` (özellikle §0 ve §13 kararlar), aşamalar: `roadmap.md`.
- Kapanmış kararları yeniden tartışma. Örnek: BitLocker'ın sorulmadan çözülmesi ve VSS gölgelerinin
  silinmesi plan §13 gereği **kasıtlıdır**.

## 4. Bozulmaması gereken güvenlik değişmezleri
Bunları geri alan/zayıflatan değişiklik yapılmaz:
1. **Oturum kimliği yalnız sertifikadan:** mTLS oturumunda `host_id` = istemci sertifikası SHA-256
   parmak izinin `ClientCertRegistry` karşılığı. `Hello` alanları yalnız görüntü verisidir.
2. **Kayıt el sıkışması sırası:** istemci önce `cli-confirm` ile kodu kanıtlar; sunucu `srv-confirm`'u
   yalnız başarıdan sonra (`EnrollServerStep2`) gönderir. SPAKE mesajından sonraki her kopma/hata bir
   başarısız deneme sayılır. Kayıtlar sıralı (`ENROLL_GATE`), zaman aşımlı.
3. **CSR konusu yok sayılır;** CN'yi sunucu `make_host_id` ile atar (`sign_client_csr(csr, host_id)`).
4. **MCP izin listesi** (`MCP_ALLOWED_ACTIONS`), yasak listesi değil. Onaylı işlem `decide_approval`
   üzerinden **bir kez** ve **orijinal parametrelerle** çalışır (REST ve arayüz aynı yolu kullanır).
5. **Kaldırma kodu** PC'ye özel sırdan (`derive_uninstall_secret_hex`) ve 10 dk pencereden türetilir;
   istemci `verify_uninstall_code` ile çevrimdışı doğrular. Sırlar REST/MCP'ye açılmaz.
6. **Sahte başarı yok:** uygulanmamış özellik hata ya da "bilinmiyor" (0) döner; işletim sistemi
   adımlarında zorunlu hatalar `?` ile yukarı iletilir.
7. `ClientConfig` `#[serde(default)]` taşır; yeni alan eski yapılandırmayı okunmaz yapamaz.
8. Komut çalıştırma: sabit argüman dizisi (`Command::new(..).args(..)`), `cmd /c` birleştirme yok;
   PowerShell betiklerine yalnız bizim ürettiğimiz değerler (sayı, ayrıştırılmış IP, harf) girer.
9. Ekran paylaşım anahtarı 32 rastgele bayt (`new_show_session_key_b64`).
10. **Uzaktan kontrol:** yalnız `server-ui` → `server-core` içinden açılır (REST/MCP yolu yok);
    kilit ekranında yalnız aktif kontrol + `LLKHF_INJECTED` + `ELAB_INPUT_TAG` tuşlarına izin verilir.

## 5. Git, dallar ve sürüm (ayrıntı: `docs/GELISTIRME.md`)
- Repo herkese açık: `github.com/Nuilas/ELab`. Okullar `main`'den çıkan kararlı sürümü **kendiliğinden** indirir.
- Ajanlar yalnız `dev` (veya `feature/<ajan>-<konu>`) dalında çalışır. `main`'e push, PR birleştirme,
  etiket (`v*`) atma ve kararlı sürüm onayı (`release-stable` ortamı) **yalnız insan** yapar.
- Commit: tek amaçlı, Conventional Commits; yalnız kendi dosyalarını `git add <yol>` ile ekle.
- Commit başlığı **emir kipiyle bitmez** (`yap`, `ekle`, `düzelt`, `gider`, `kapat` yok). Yapılan değişiklik
  geçmiş zamanla yazılır: `eklendi`, `düzeltildi`, `kaldırıldı`. Sürüm commit'i yalnız `chore(release): Sürüm X.Y.Z`
  olur. Bu kural genel commit skill'indeki emir kipi kuralının yerine geçer. Ayrıntı ve örnekler:
  `docs/GELISTIRME.md` "Commit mesajı".
- **Sürüm notu zorunlu:** kullanıcının fark edeceği her değişiklik, aynı commit'te kökteki `CHANGELOG.md` →
  `## [Yayınlanmadı]` altına, `### Eklendi` / `### Düzeltildi` / `### Çıkarıldı` bölümlerinden birine tek cümleyle
  yazılır. Sürüm yükseltilirken bu başlık `## [X.Y.Z] - YYYY-AA-GG` olur ve üstüne boş `## [Yayınlanmadı]` açılır.
  ELab güncellemeden sonra öğretmene bu metni gösterir; notu olmayan sürümde CI ve `release.yml` durur.
  Ayrıntı: `docs/GELISTIRME.md` "Sürüm notu".
- Kod/belge/commit'e parola, token, imza anahtarı, okul/kişi bilgisi, iç IP yazılmaz.
- Testler CI'da koşar; sonucu `gh run view --log-failed` ile oku, yerelde `cargo test` çalıştırma.
- Güncelleme yolunda (imza doğrulama, geri düşürme reddi, updater pipe'ının sabit komut kümesi,
  öğrenci PC'de sabit commit yolları) zayıflatma yapılmaz; yeni güncelleme davranışı önce okulda
  Test kanalıyla (`vX.Y.Z-beta.N`) denenir. Geri düşürmenin tek istisnası: çalışan sürüm beta, hedef imzalı
  kararlı sürüm ve en az `SWITCH_FLOOR` (`crates/update/src/lib.rs`; 2026-12-23 kullanıcı kararı).

## 6. Proje haritası
| Yol | İçerik |
|---|---|
| `crates/proto` | Çerçeve formatı, mesajlar, doğrulama, `remote` (uzaktan izleme/kontrol protokolü) |
| `crates/pki` | CA/CSR, SPAKE2 kayıt, kaldırma kodu, yedek şifreleme, TLS ayarları |
| `crates/server-core` | `hub` (durum), `transport` (TLS/kayıt/oturum), `rest` (127.0.0.1:7080 API), `store`, `approval`, `audit`, `files` (toplama/dağıtma), `browse` (tek PC diskinde gezinme; REST/MCP yolu yok), `lesson` (öğretmen tercihleri ve kayıtlı listeler; REST/MCP yolu yok), `broadcast` (7445/udp ekran yayını), `remote` (1:1 uzaktan izleme/kontrol), `update_job`, `wol` |
| `crates/server-ui` | Rune masaüstü arayüzü (`ELab.exe`), `bridge`, `model`, `class` (hedef ve ders komutları), `shell` (üst çubuk, sol menü, komutlar, alt çubuk, açılır menüler), `monitor` (ekran ızgarası, büyütme, oda, liste), `details` (PC bilgileri), `tools` (küçük pencereler), `palette` (Ctrl+K), `views` (Ayarlar), `capture` (ana ekran yakalama), `source_capture` (seçilen ekran/pencere yayını, WGC), `remote_viewer` (ayrı izleme/kontrol penceresi), `file_manager` (Dosyalar sayfası), `release_notes` (güncelleme sonrası Yenilikler penceresi), `icons` |
| `crates/elabctl` | CLI ve `elabctl mcp` |
| `crates/client` | `elab-client.exe`: `net` (oturum), `os_exec` (OS işlemleri), `win` (güvenli sarmalayıcılar; `win/win_impl/` servis/pipe/yardımcı/WFP unsafe Win32, öğrenci pencereleri `paint`/`student_ui`/`emergency`/`name_screen` ve ders araçları `lesson`; `win/safe_fs` tanıtıcı üzerinden dosya erişimi), `remote` (uzaktan kontrol karo fark/zstd + oturum kapısı), `freeze`, `state`, `files`, `receive` (gelen dosyaları parça parça diske yazma), `restrict`, `update_flow` |
| `crates/update` | `.epkg` biçimi, Ed25519 doğrulama, faz durumu, `changelog` (`CHANGELOG.md` okuma); `src/bin/epkg.rs` imzalama ve sürüm notu aracı |
| `crates/updater` | `elab-updater.exe`: öğretmen PC güncelleyici servisi `ELabGuncelleyici` (GitHub yoklama, kurulum) |
| `crates/stream` | Ekran akışı paketleri (AES-256-GCM, tekrar penceresi), `repair` (H.264 karelerinde RaptorQ kayıp onarımı) |
| `tools/netcheck` | Aşama 0 ağ testi |
| `installer/ELab.iss` | Inno Setup kurulum paketi |
| `.github/workflows` | `ci.yml` (dev/main/PR), `release.yml` (etiket → imzalı `.epkg`, beta = ön sürüm) |
| `CHANGELOG.md` | Sürüm notlarının tek kaynağı (ELab penceresi + GitHub Release) |
| `docs/GELISTIRME.md` | Dallar, kanallar, sürüm çıkarma, ajan çalışma düzeni |
| `dist/` | `build.ps1 -SkipTests` çıktısı + `SHA256SUMS` |
