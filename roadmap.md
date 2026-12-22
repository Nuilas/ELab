# ELab — Detaylı Uygulama Yol Haritası (Roadmap)

**Son güncelleme:** 2026-12-16  
**Kaynak mimari:** [plan.md](plan.md)  
**Hedef platform:** Windows 11 (24H2 / 25H2 / 26H2+, x64) ve Windows 10 (22H2, x64) · Yalnız Türkçe arayüz · GPL-3.0-or-later  
**Sunucu arayüzü:** [anomalyco/rune](https://github.com/anomalyco/rune) (`dev` sabit commit `rev` + `rune-kit` + dahili `tray/` + `rune-notify` + `rune-headless`)  
**Geliştirme kuralı:** Geliştirme PC'sinde yalnızca derleme, birim/fuzz testleri ve `rune-headless` UI testleri çalıştırılır; Windows servisi, UWF, disk küçültme, WFP ve ağ denemelerinin tamamı okul laboratuvarında yapılır.

---

## 1. Genel Aşama Akışı ve Bağımlılıklar

```mermaid
flowchart LR
  P0A["Aşama 0a: Okul Ağ & Donanım Testi (netcheck)"] --> P1A["Aşama 1a: MVP (Çekirdek + Rune Pro UI + Güncelleme)"]
  P0B["Aşama 0b: Geliştirme PC'si Rune Windows Spike"] --> P1A
  P1A --> P2["Aşama 2: Dondurma (UWF) & Ödevlerim (O:)"]
  P1A --> P1B["Aşama 1b: Karma Ekran Aktarımı & Canlı Kontrol"]
  P2 --> P3["Aşama 3: Kısıtlamalar (USB / WAN / hosts)"]
  P1B --> P4["Aşama 4: Dosya Gönderme, Toplama & Tek PC Aktarım"]
  P3 --> P5["Aşama 5: Envanter, Gruplar & Uzaktan Komut"]
  P4 --> P5
```

| Aşama | Odak | Temel Çıktı | Kabul Kapısı |
|---|---|---|---|
| **0** | Okul envanteri + Rune Windows Spike | `tools/netcheck` raporu + çalışan Rune/tray/headless iskeleti | Ağ/WoL/GPU/baskı verisi + Rune DX12/`CpuPainter` RAM & tepsi doğrulaması |
| **1a (MVP)** | Güvenli çekirdek, ızgara, kilit, mesaj, WoL/güç, CLI/MCP, tek tık güncelleme | `ELab-Setup.exe` v0.1.0 | 15 PC pilotu; kilit p95 ≤ 50 ms, güncelleme + geri alma doğrulaması |
| **2** | Yıl boyu UWF dondurma + `O:` VHDX + kurcalama alarmı | `freeze setup/on/off/servicing/teardown` + Rune Dondurma ekranı | Tek PC 2 hafta → 3 PC 1 hafta → 15 PC kanarya `ok` pilotu |
| **1b** | Karma ekran aktarımı (kayıpsız karo + donanımsal H.264) & 1:1 uzaktan kontrol | `crates/stream` + DXGI/MF + Rune yüzen yayın şeridi + izle/kontrol | 15 PC 1080p30 ≤ 9 Mbit/sn, öğretmen CPU < %10, gecikme ≤ 100 ms |
| **3** | USB depolama engeli, yalnız WAN internet kesme (WFP), `hosts` site engeli | `client/src/restrict/` + Rune Kısıtlamalar ekranı | Pro + Education pilotu; kaldırma sonrası internet/USB/hosts tam temiz |
| **4** | Çok noktaya dosya gönderme, toplama, tek PC çift bölmeli dosya yöneticisi | `fx_*` protokolü + `Zone.Identifier` ADS + Rune `FileTree` penceresi | 15 PC 500 MB gönderim, junction/symlink reddi, adlandırma ve `_liste.csv` |
| **5** | İleri yönetim | Grup çalışması, donanım/yazılım envanteri, teknik görünüm, uzaktan komut | Audit + onay akışlı sınıf pilotu |

---

## 2. Rune Pro Arayüz ve Menü Gruplama Mimarisi (Referans Tasarım)

Tüm sunucu ekranları (`crates/server-ui`) tek bir profesyonel tasarım sistemi (`rune_kit::shell` + OKLab `Kit::from_palette`, sistem Açık/Koyu temasına otomatik uyum, `ScrollBarStyle::windows`, `rune-motion` yay animasyonları — Reduce Motion uyumlu) üzerinde inşa edilir.

### 2.1 Bilgi Mimarisi ve Menü Grupları

- **Sol Gezinti Çubuğu (`Sidebar`, daraltılabilir — 4 mantıksal bölüm):**
  1. **Sınıf**
     - `İzleme` (ana küçük resim ızgarası + filtre çubuğu)
     - `Oda Düzeni` (sürükle-bırak fiziksel masa yerleşimi)
  2. **Koruma & Sistem**
     - `Dondurma & O:` *(Aşama 2)* — Deep Freeze Enterprise benzeri KPI filtre kartları (`Donuk`, `İzinsiz kapatıldı`, `Çözük (öğretmen)`, `Pro / Yok`), birim/kanarya/overlay/`O:` tablosu
     - `Kısıtlamalar` *(Aşama 3)* — USB depolama, yalnız WAN internet, `hosts` engelli site listesi ve PC başına uygulanan sürüm
  3. **Ders İşlemleri**
     - `Dosyalar` *(Aşama 4)* — Tek pencereli dosya yöneticisi (tüm sınıf / tek PC)
  4. **Yönetim**
     - `Kayıt Modu` — SPAKE2 6 haneli kod, 2 saat sayaç, yeni kaydolanlar, 5 yanlış deneme uyarısı
     - `Ayarlar` — Genel & Ağ · Acil Durum Paneli · Güncelleme · Şifreli Yedek (`.lkb`) · Yönetim API / MCP · Denetim Kaydı (`audit.log`)

- **Üst Kalıcı Uyarı Şeritleri (`Callout`):**
  - Kapanmayan kırmızı **Dondurma İzinsiz Kapatıldı** şeridi (`Hepsini yeniden dondur`)
  - Aktif **Ekran Yayını** şeridi *(1b — yayın sürerken öğretmen masaüstünde ayrıca `rune::overlay` ile `WS_EX_NOACTIVATE` yüzen mini kontrol çubuğu)*
  - **Güncelleme hazır** şeridi (`Sürüm notları` · `Dosyadan güncelle` · `Tek tıkla güncelle`)
  - **MCP Onay Bekliyor** göstergesi (60 sn geri sayımlı `Dialog`)

- **Bağlamsal Üst Komut Çubuğu (`Toolbar` — hedef kapsamı + 4 kompakt grup):**
  - **Kapsam etiketi:** `Seçili: N PC` veya `Tüm sınıf (15 PC)` + tek tık `Tümünü seç / Temizle`
  - **Grup 1 — Dikkat & İletişim:** `Kilitle` · `Kilidi aç` · `Mesaj…`
  - **Grup 2 — Yayın & İzleme (1b):** `Ekranımı göster ▾` *(Tüm ekran / Monitör / Tek pencere / Düşük bant)* · `İzle / Kontrol et`
  - **Grup 3 — Kısıtla & Dosya (3–4):** `Kısıtla ▾` *(USB / İnternet WAN / Site engeli)* · `Dosya ▾` *(Gönder / Topla)*
  - **Grup 4 — Güç:** `Güç ▾` *(Aç WoL / Yeniden başlat / Kapat / Oturumu kapat)*

- **Merkez Alan & Yardımcı Paneller:**
  - **Filtre & Arama Satırı:** Durum çipleri (`Tümü`, `Çevrimiçi`, `Kilitli`, `Kapalı`, `Alarm`) + anlık arama (`TextInput`) + hızlı komut paleti (`Ctrl+K`, `Combobox`/`PopupList`).
  - **Sağ Ayrıntı Çekmecesi (katlanabilir):** Tek PC seçiliyken telemetri (`Overlay`, `O:`, RAM/CPU, Win10 güvenlik desteği uyarısı, USB 30 dk geçici izin, tek PC eylemleri); çoklu seçimde toplu işlem özeti.
  - **Sağ Tık Bağlam Menüsü (`context_menu`) & Çift Tık:** Kart üzerinde anlık tek PC komutları; çift tıkta tam ekran anlık görüntü (1b'de canlı izleme/kontrol `media-viewer` / `zoom-pan`).
  - **Alt Durum Çubuğu:** Lab adı · mTLS durumu · `procwatch` sunucu RAM · Görünüm seçici (`SegmentedControl`: `Izgara` / `Oda` / `Liste`) · Küçük resim boyutu `Slider` (15–40 PC uyumu).

---

## 3. Aşama Bazlı Detaylı Yol Haritası

### Aşama 0 — Ağ/Donanım Testi ve Rune Windows Spike
**Süre tahmini:** 1–2 gün · **Amaç:** Kodlamaya başlamadan önce hem FATİH okul ağının gerçek kısıtlarını hem de Rune ön sürümünün Windows davranışlarını doğrulamak.

#### 0a. Okul Laboratuvarı Envanteri (`tools/netcheck`)
- [x] `tools/netcheck` ikilisini derle (sunucu dinleme + istemci tarama kipi).
- [ ] Okulda 1 öğretmen + 2–3 öğrenci PC ile çalıştırıp raporla:
  - `7443/tcp` erişimi ve `7444/udp` yayın keşfi (aynı VLAN / alt ağ teyidi).
  - DNS/NetBIOS/LLMNR ad çözümü, gidiş-dönüş gecikmesi (p50/p95), bağlantı hızı (100 Mbit / 1 Gbit).
  - Wake-on-LAN doğrulaması (kendi sihirli paketimizle).
  - Windows `EditionID` (**Pro Education vs Education ayrımı**), `Client-UnifiedWriteFilter` varlığı, RAM, iç disk/USB birimler (`BusType`), BitLocker durumu.
  - `239.255.x.y:7445` TTL=1 çok noktaya yayın kayıp testi (8 Mbit/sn, 60 sn) ve switch IGMP/dışa taşma kontrolü.
  - GPU modeli ve Media Foundation donanımsal H.264 kodlayıcı/çözücü varlığı, Windows "N" baskısı denetimi.
  - Sistem/WPAD/PAC okul proxy tespiti.

#### 0b. Geliştirme PC'sinde Rune Windows Spike
- [x] Kök `Cargo.toml` iskeletini kur: `resolver = "3"`, `anomalyco/rune` tam commit `rev` sabitleme ve `[patch.crates-io]` (`wgpu`, `wgpu-hal`, `naga`) eşlemesi.
- [x] `deny.toml` (`allow-git = ["https://github.com/anomalyco/rune"]`, GPLv3 uyumlu lisans izin listesi) ve CI'da Rune `rev` eşleşme denetimi (`ci.yml` içindeki adım).
- [x] `server-ui` derleme profilinde `lto = "thin"`, `client`/`elabctl` için `lto = "fat"` yapılandır.
- [ ] Aşağıdaki 5 teknik riski spike ile doğrula:
  1. **Sistem tepsisi + pencere gizleme:** Rune dahili `tray/` modülüyle ana pencere kapatıldığında uygulamanın çıkmadan tepside yaşaması ve tepsiden/arka plan `tokio` kanalından pencerenin yeniden uyandırılması.
  2. **15 küçük resim performansı:** `rune-image` doku atlasında 15 adet 480 px JPEG karesinin 2 fps yenilenmesinde CPU/GPU yükü ve bellek kararlılığı (sızıntı yok).
  3. **RAM ölçümü (`procwatch`):** DX12 (`wgpu`) açıkken vs pencere tepsideyken vs `CpuPainter` modunda özel çalışma kümesi ölçümü (hedef: DX12 ≤ 150 MB, tepsi/`CpuPainter` ≤ 60 MB).
  4. **Windows toast:** `rune-notify` ile pencere küçültülmüşken bildirim gösterimi.
  5. **Headless doğrulama:** `rune-headless` ile örnek kabuğun PNG çıktısı (`--snap`) ve WAI-ARIA öğe ağacı (`--tree`) altın testinin çalışması.

**Çıkış kapısı (Go/No-Go):** `netcheck` raporu tamamlandı, Rune tepsi + pencere gizleme + 15 küçük resim + `rune-headless` spike'ı sorunsuz geçti. *(Rune `tray/` veya Windows DX12 engelleyici bir hata çıkarırsa `server-ui` izole olduğu için plan kararından önce burada yakalanır.)*

---

### Aşama 1a — MVP (Çekirdek, Pro Rune Konsol, CLI/MCP, Tek Tık Güncelleme)
**Amaç:** okulda günlük derste kullanılabilecek, güvenli, uzaktan güncellenebilir ilk sürüm (`v0.1.0`).

#### 1. Protokol ve PKI (`crates/proto`, `crates/pki` — `#![forbid(unsafe_code)]`)
- [x] İkili çerçeve kodlayıcı/ayrıştırıcı (`4B len | 1B tip | 2B header_len | JSON | ham yük`), kayıt 64 KB / oturum 16 MB sınırı.
- [x] `hello` içine SemVer'den ayrı tamsayı `protocol_version` ekle.
- [x] UDP `7444` keşif paketi (kayıt modu sorgusu + CA özetli sunucu bulma).
- [x] `pki`: ECDSA P-256 CA, sunucu sertifikası, CSR imzalama, parmak izi, iptal (`revoke`) listesi.
- [x] **TLS 1.3 ALPN ayrımı (`7443/tcp`):**
  - `elab-enroll`: yalnız kayıt modu açıkken, istemci sertifikası opsiyonel, sunucu TLS sertifika SPKI SHA-256 özetine **channel-bound SPAKE2** (5 yanlışta kod otomatik yenilenir), yalnız `enroll`/`enroll_ok` çerçeveleri kabul edilir.
  - `elab-v1`: zorunlu mTLS (CN + seri numarası `clients.json` ile eşleşir).
- [x] Şifreli sunucu yedeği (`.lkb`: Argon2id + XChaCha20-Poly1305, ≥ 12 karakter parola).
- [ ] `cargo fuzz` hedefleri: çerçeve ve üst bilgi ayrıştırıcıları.

#### 2. Sunucu Çekirdeği (`crates/server-core` — `#![forbid(unsafe_code)]`)
- [x] Hub, öncelikli yazma kuyruğu (kontrol > 16 KB toplu veri parçaları), `TCP_NODELAY`, 15 sn ping / 60 sn okuma zaman aşımı.
- [x] Kalıcı depolama: `clients.json`, `layout.json`, `audit.log` (dönemlik saklama, JSON satırları), kalıcı uyarı deposu.
- [x] Kayıt modu yöneticisi (6 haneli bellek içi kod, 2 saat zaman aşımı, 5 yanlışta yenileme + uyarı).
- [x] Wake-on-LAN gönderici (UDP 9/7, alt ağ yayını + `255.255.255.255`).
- [ ] Wake-on-LAN yedeği: 30 sn içinde bağlanmayan PC için çevrimiçi bir öğrenci PC'sinden `wol_relay`.
- [x] MCP onay kuyruğu (60 sn zaman aşımı; `power`, `freeze_set`, `show_start`, kısıtlama kaldırma, 10 dakikada >3 PC).
- [x] REST API (`axum`, `127.0.0.1:7080`): sabit zamanlı Bearer token, `Host` başlığı denetimi, 64 KB gövde sınırı, dar kapsamlı `mcp.token`.

#### 3. İstemci (`crates/client`)
- [x] **Session 0 Servis (`src/service/`):** bağlantı döngüsü (son IP → UDP keşif CA özetiyle → makine adı; 1–30 sn üstel bekleme), komut yürütme (idempotent), güç (`InitiateShutdownW` anında / `WTSLogoffSession`), Olay Günlüğü 7036/7034 kapanma tespiti.
- [x] **Kullanıcı Jetonlu Yardımcı (`src/ui/` + `src/ipc/`):**
  - Servis yardımcıyı **oturum kullanıcısının jetonuyla** (`WTSQueryUserToken` + `CreateProcessAsUser`) başlatır; SYSTEM GUI penceresi açılmaz (LPE önlemi).
  - Named pipe `\\.\pipe\elab-ui`: ACL SYSTEM + aktif oturum SID; servis `GetNamedPipeClientProcessId` ile yalnızca kendi başlattığı yardımcı PID'ini kabul eder.
  - Süreç tutamacı gözetimi: yardımcı kapatılırsa 2 sn içinde yeniden başlatılır + öğretmene uyarı gider.
  - Win32/GDI pencereleri (Per-Monitor DPI v2):
    - GDI `StretchBlt` doğrudan 480 px yakalama + değişiklik özeti karşılaştırma + WIC JPEG (q55).
    - Kilit ekranı (büyük kilit simgesi + "Bilgisayar öğretmen tarafından kilitlendi", `WH_KEYBOARD_LL` kısayol engeli, 60 sn bağlantı kopma güvenlik ağı).
    - Süreli / bağlantılı mesaj (yalnız `http(s)://` tıklanabilir, öğrenci yetkisiyle açılır).
    - Ön plan program izleme (`SetWinEventHook`, yalnız görünen ad + ≤ 32×32 px / 8 KB PNG simge; pencere başlığı yok).
    - KVKK izleme göstergesi ("Öğretmen bu ekranı görüntülüyor").
    - Acil durum paneli UI (`Ctrl + Shift + F7`, ayarlanabilir) — Argon2id parola doğrulaması, 5 yanlışta üstel kilit sayacı ve tüm ayrıcalıklı işlemler Session 0 serviste yürütülür.
    - "Güncelleniyor, lütfen bekleyin" tam ekran görünümü.
- [x] **Kurulum Hazırlığı (`src/provision/`):**
  - Mevcut aktif hesabı SID ile tespit (yeni hesap açılmaz, hesap türü/parola değişmez).
  - Tek parolasız yerel hesapta oturum ayarına dokunulmaz; `LimitBlankPasswordUse=1` denetlenip kapalıysa açılır.
  - WoL denetimi (`--fix-wol` opsiyonel), tek kullanımlık imzalı kaldırma kodu (10 dk) ve uzaktan kaldırma.

#### 4. Güncelleme Altyapısı (`crates/update` — `#![forbid(unsafe_code)]`)
- [x] Ed25519 imzalı `.epkg` doğrulaması (derlemede gömülen açık anahtar; `minisign` biçimi kullanılmaz), sürüm geri düşürme reddi.
- [x] Sunucu: açılıştan 30 dk sonra GitHub Releases kontrolü, tek tık sessiz Inno Setup güncellemesi ("Dosyadan güncelle" 2026-12-20 kararıyla kaldırıldı, plan §0).
- [x] İstemci güncelleme durum makinesi (`update.json`):
  - UWF kapalı PC'lerde doğrudan `C:\Program Files\ELab\` içinde `elab-client update-apply` + 2 dk sağlık kontrolü + geri alma.
  - UWF açık PC'lerde (Aşama 2 ile devreye girer) geçici `Winlogon\Shell` (`elab-client.exe ui --updating` → işlem/hata/zaman aşımında `explorer.exe` geri yükleme garantili) + UWF kapat → güncelle → doğrula → UWF aç + WoL ile açılanları sonunda kapat.

#### 5. CLI & MCP (`crates/elabctl`)
- [x] `clap` alt komutları: `hosts`, `lock`, `unlock`, `message`, `power`, `wake`, `bench`, `info`, `enroll`, `update`, `mcp`.
- [ ] Eksik alt komutlar: `layout`, `screenshot`, `revoke`, `uninstall`, `uninstall-code`, `backup`, `freeze servicing`, `usb allow` (tam liste plan §9.1).
- [x] `--json`, `--dry-run`, sabit çıkış kodları (`0/1/2/3/4`), `X-Lab-Actor` başlığı.
- [x] `elabctl mcp` (stdio üzerinde kendi küçük JSON-RPC katmanımız; `rmcp` kullanılmıyor): dar yetkili `mcp.token`, KVKK gereği `screenshot` varsayılan kapalı.

#### 6. Pro Rune Sunucu Arayüzü (`crates/server-ui`)
- [x] `rune_kit::shell` kabuğu: daraltılabilir `Sidebar`, bağlamsal 4 gruplu `Toolbar`, katlanabilir sağ ayrıntı çekmecesi, alt durum çubuğu (`SegmentedControl` + küçük resim `Slider` + `procwatch` RAM).
- [x] Izgara (`rune-image`), sürükle-bırak Oda Düzeni (`layout.json`), yoğun Liste (`Table` + `TableState`), sağ tık `context_menu`, çift tık tam ekran anlık görüntü.
- [x] Kayıt Modu ekranı (büyük 6 haneli SPAKE2 kodu), İlk Açılış Sihirbazı (ağ/lab adı, ≥10 karakter acil parola, `.lkb` yedek, kayıt kodu), MCP 60 sn Onay `Dialog`, Ayarlar (Genel, Acil Panel, Güncelleme, Yedek, API/MCP, Audit).
- [x] Dahili `tray/` + `rune-notify` entegrasyonu.
- [x] `rune-headless` altın PNG ve erişilebilirlik ağacı test paketi.

#### 7. Paketleme & CI (`.github/workflows/`)
- [x] `ci.yml`: `cargo test`, `clippy`, `cargo deny` (açıklar, lisanslar, kaynaklar; `cargo audit` ile aynı RustSec verisi), Rune `rev` denetimi, `rune-headless` testleri.
- [x] `release.yml`: korumalı `release` ortamında `windows-latest` derleme, `ELab-Setup.exe` (Inno Setup: Öğretmen / Öğrenci seçimi, Win11 24H2+ & Win10 22H2 denetimi, sessiz parametreler), imzalı istemci paketi, `SHA256SUMS`, GitHub artifact attestation.

**Aşama 1a Pilot & Kabul Ölçütleri (Okulda 3 PC → 15 PC):**
- Kilit/mesaj ulaşma gecikmesi p95 **≤ 50 ms**, küçük resim yaşı ≤ 1 sn, tam ekran anlık görüntü ≤ 300 ms.
- İstemci servisi ≤ 8 MB, yardımcı (boşta) ≤ 15 MB, sunucu DX12 ≤ 150 MB (tepside/`CpuPainter` ≤ 60 MB).
- `v0.1.0` → `v0.1.1` tek tık sunucu + 15 PC istemci güncellemesi ve bozuk/geri düşen sürüm reddi doğrulandı.
- Tüm olumsuz güvenlik testleri (sahte sunucu SPAKE2, yanlış kod 5 deneme, kodsuz `uninstall`, `file:`/`javascript:` mesaj bağlantısı, onaysız MCP `power`, bozuk `fg_app` simgesi) geçti.

---

### Aşama 2 — Dondurma (Yalnız UWF) ve Öğrenci Klasörü (`O:`)
**Ön koşul:** Öğrenci PC'lerin okulda Windows 11 Education (veya Win10 22H2 Education) lisansına geçirilmesi.  
**Amaç:** Deep Freeze'in yerini alan, yıl boyu sıfır haftalık bakımlı UWF dondurma ve kurulumda sabit boyutlu `O:` "Ödevlerim" alanı.

#### İş Paketleri
- [x] `crates/client/src/freeze/`:
  - Baskı + özellik çift denetimi (`EditionID` + `Client-UnifiedWriteFilter` WMI). Pro / Pro Education'da "Dondurma yok" döner (yedek yöntem yok).
  - **Düzeltilmiş `freeze setup` sırası:**
    1. Ön denetim (UWF, boş alan, BitLocker).
    2. BitLocker varsa onay sormadan çöz (`Win32_EncryptableVolume.Decrypt`) + `PreventDeviceEncryption=1`.
    3. **Küçültmeden önce taşınamaz dosyaları temizle:** `powercfg /h off` (Hızlı Başlatma + `hiberfil.sys` silme), Sistem Geri Yükleme/VSS, Search/SysMain/Defrag/Bakım kapatma (`setup-state.json` kaydı); RAM ≥ 16 GB ise sayfa dosyasını kapat (gerekirse tek ara yeniden başlatma).
    4. İç diskteki ek NTFS birimleri (`BusType != USB`) tara; `C:` her zaman donuk, her ek birim öğretmene sorulur (CLI/REST'te eksik ek birim varsa çıkış kodu 2). USB diskler sessizce atlanır.
    5. `LabVeri` bölümünü aç (önce en boş iç ek birim, yoksa temizlenmiş `C:` üzerinden `Resize-Partition`). RAM < 16 GB ise `LabVeri`'ye gizli sürücü harfi (`NoDrives`) verip 2–4 GB sabit sayfa dosyası taşı.
    6. `LabVeri` içinde **yalnız kurulumda** sabit boyutlu VHDX oluştur (`--folder-size`, varsayılan 1 GB; sonradan canlı büyütme yok) → `O:` "Ödevlerim" + NTFS `FILE_EXECUTE` reddi + AppLocker yol reddi.
    7. `%ProgramData%\ELabIstemci\` UWF istisnası + **NTFS `FILE_EXECUTE` reddi + AppLocker yol reddi** + beklenmeyen dosya denetimi (güncelleme `C:\Program Files\ELab\`'dan çalıştığı için etkilenmez).
    8. `Client-UnifiedWriteFilter` etkinleştir → yeniden başlat (filtre kapalı başlar).
  - `freeze on/off/commit/exclude/volumes/status/teardown` (bakım modu `servicing` yapılmadı; 8 GB disk overlay, %70/%90 eşik, kalıcı overlay kapalı, `NoAutoUpdate=1`/Store/tarayıcı güncelleyicileri kapalı, Defender tanımları açık).
  - **Kanarya doğrulaması:** her donuk birime açılışta kanarya dosyası yazılır; sonraki açılışta hâlâ duruyorsa kırmızı `canary=fail` alarmı.
  - **Kurcalama tespiti:** 15 sn'de bir UWF şimdiki/sonraki açılış, birim listesi ve kalıcı overlay kontrolü; izinsiz değişiklikte anında `freeze_state` olayı.
- [x] `crates/server-ui` **Dondurma & O:** görünümü (Deep Freeze Enterprise tarzı KPI kartları, birim/kanarya/overlay/`O:` tablosu, kapanmayan kırmızı şerit, tek tık `Yeniden dondur → Şimdi / Ders sonunda` `Dialog`, `freeze setup` birim seçici sihirbazı).
- [x] `elabctl freeze ...`, `elabctl alerts`, `elabctl folder status|clear` + MCP `freeze_status`, `freeze_set` (onaylı), `folder_status`, `list_alerts`.

**Aşama 2 Pilot & Kabul Ölçütleri:**
- **Tek PC, 2 hafta** → **3 PC, 1 hafta** → **15 PC**: her gün gerçek kapatma (WoL doğrulamalı), her açılışta `canary=ok`, gün sonu overlay < %70, `O:` kalıcı ve `.exe` çalıştırılamaz, `%ProgramData%\ELabIstemci\` içinden `.exe` çalıştırılamaz.
- Yönetici öğrenci `uwfmgr filter disable` yaptığında ≤ 15 sn içinde kapanmayan kırmızı uyarı + tepsi/toast bildirimi; yalnız kanarya `ok` gelince kalkar.
- Ayrı bir PC'de `freeze teardown` sonrası disk, güç ayarları ve UWF eksiksiz eski haline döner.

---

### Aşama 1b — Karma Ekran Aktarımı, Canlı İzleme ve Uzaktan Kontrol
**Amaç:** Metinde piksel keskinliği + videoda akıcı 30 fps; öğrenci sayısından bağımsız ağ yükü.

#### İş Paketleri
- [x] `crates/stream` (`#![forbid(unsafe_code)]`): yayın paket başlığı, 64×64 karo ve ayrı imleç mesajları, AES-256-GCM (yayın başına mTLS üzerinden taze anahtar, replay korumalı nonce), kare içi pacing.
- [ ] `crates/stream`: RaptorQ FEC (%5–20 dinamik yedek) — henüz yazılmadı.
- [ ] `crates/stream`: paket/karo/imleç ayrıştırıcıları için `cargo fuzz` hedefleri.
- [x] `crates/client/src/screen/`:
  - DXGI Desktop Duplication yakalama (değişen/taşınan dikdörtgenler; `DXGI_ERROR_ACCESS_LOST` toparlama).
  - Bölge sınıflandırma: az değişen karolar fark + `zstd` kayıpsız; çok değişen bölgeler kopyasız D3D11 Video Processor (BGRA→NV12) + `IMFDXGIDeviceManager` Media Foundation donanımsal H.264 (`CODECAPI_AVLowLatencyMode`, B-kare yok, kademeli yenileme/GDR; 0,5 sn durgunlukta kayıpsız netleştirme).
  - Tek pencere paylaşımı (`Windows.Graphics.Capture`), donanımsal kodlayıcı yoksa 720p/15 fps yazılımsal yedek.
  - Alıcı: tek GPU dokusunda karo + H.264 birleştirme, en-boy oranlı sığdırma, kilit penceresi her zaman yayının üstünde.
  - Uzaktan kontrol (`SendInput` mutlak `0–65535` koordinat, ölçek/siyah bant düzeltmeli).
- [ ] Ağ: çok noktaya yayın `7445/udp` (`239.255.x.y` CA özetinden türetilmiş, TTL=1); alamayan öğrenciye 3 sn içinde otomatik tek tek TLS yedeği; öğrenci ekranını sınıfa gösterirken sunucu yeniden kodlamadan aktarır.
- [ ] Güncelleme akışına (Adım 4 — UWF kapalıyken) öğrenci PC'de yerel alt ağ `7445/udp` gelen kuralı eklenir.
- [ ] `crates/server-ui`:
  - `Ekranımı göster ▾` (kodda var, okulda denenmedi: `Yayın` düğmesi → ana ekran / pencere / monitör seçimi; düşük bant seçeneği yok) + yayın sırasında öğretmen masaüstünde `rune::overlay` (`WS_EX_NOACTIVATE`) yüzen kontrol ve ekran çizim (ok/kalem/vurgulayıcı) şeridi.
  - 1:1 canlı izleme/kontrol penceresi (`media-viewer` / `zoom-pan`, gecikme/kayıp telemetrisi), "Bu öğrencinin ekranını sınıfa göster", Hızlı Başlat, Ses Kapat, Çift Monitör.
- [ ] Rune `dev` revizyon güncellemesi (`[patch.crates-io]` uyumuyla) + varsa Authenticode kod imzalama / MSI değerlendirmesi.

**Aşama 1b Pilot & Kabul Ölçütleri (15 PC, 1080p):**
- Yazı/menü: < 1 Mbit/sn, öğretmen & öğrenci CPU < %3, gecikme p95 ≤ 50 ms, renkli küçük yazı bulanıksız.
- Tam ekran video 30 fps: ≤ 9 Mbit/sn (FEC dahil), öğretmen CPU < %10, öğrenci CPU < %5, gecikme p95 ≤ 100 ms.
- Kablo çek-tak / geç katılan öğrenci ≤ 1 sn içinde görüntüye oturur; multicast kapalı ağda otomatik TLS yedeğine düşer.

---

### Aşama 3 — Kısıtlamalar (USB, Yalnız WAN İnternet, `hosts` Site Engeli)
**Amaç:** Hem Pro hem Education PC'lerde çalışan, varsayılanı serbest, kurcalamayı tespit edip düzelten ve kaldırmada sıfır iz bırakan kısıtlamalar.

#### İş Paketleri
- [x] `crates/client/src/restrict/`:
  - `policy.json` ve `restrict-state.json` (UWF istisnasında, açılışta oturum öncesi yeniden uygulanır).
  - **USB depolama (`usb.rs`):** `RemovableStorageDevices` ilkesi + `USBSTOR`/`UASPStor` devre dışı + `CM_Register_Notification` / SetupAPI anında devre dışı bırakma + açıkta takılı aygıt çıkarma (`CM_Request_Device_EjectW`). Klavye/fare/kamera etkilenmez; takılınca marka/model bildirimi (seri no yok), öğretmen için 30 dk / ders sonu geçici izin, 15 sn kurcalama denetimi.
  - **İnterneti kapat (`internet.rs` — yalnız WAN):** Sabit GUID'li WFP sağlayıcı/alt katmanı ve **4 seviyeli açık ağırlık sırası**:
    1. En yüksek (`PERMIT`): Loopback + Öğretmen PC (`7443/tcp`, `7444/udp`, `7445/udp`).
    2. Yüksek (`BLOCK`): Tespit edilen veya elle girilen okul proxy `adres:port`'u.
    3. Orta (`PERMIT`): RFC1918 özel aralıklar, link-local, ULA, DHCP/yayın/multicast.
    4. En düşük (`BLOCK`): Kalan tüm giden IPv4/IPv6.
    - 15 sn kurcalama denetimi; kaldırma/`teardown`/acil panel `restrict-state.json` bozuk olsa bile sabit GUID ile WFP katmanını siler.
  - **Site engelleme (`hosts.rs`):** İlk açılışta `hosts.orijinal` yedeği; her güncellemede özgün içerik + ELab bölümü (`0.0.0.0` / `::`, alan adı doğrulama + punycode, 5000 satır sınırı) baştan yazılır → UWF açıksa `UWF_Volume.CommitFile` + `DnsFlushResolverCache`. İsteğe bağlı "Kontrol et" komutu; proxy'li ağda uyarı.
  - **Web kamerası kapatma** (tasarımı Aşama 3 başında netleştirilir).
- [x] `crates/server-ui` **Kısıtlamalar** görünümü (3 durum kartı, canlı doğrulamalı Engelli Siteler tablosu, `.txt` içe/dışa aktar, PC başına sürüm + `Kontrol et`, kart rozetleri).
- [x] `elabctl usb|internet|sites` + MCP (`usb_set`, `internet_set`, `sites_set`, `sites_list`; liste düzenleme MCP'ye kapalı).

**Aşama 3 Pilot & Kabul Ölçütleri:**
- USB bellek/harici disk/MTP telefon Gezgin'de görünmez; klavye/fare çalışır; `regedit` kurcalaması 15 sn içinde geri alınır.
- İnternet kapalıyken WAN + okul proxy + telefon tethering kapalı, yerel ağ + ELab açık; `netsh` silme denemesi 15 sn içinde geri gelir.
- ELab hangi yoldan kaldırılırsa kaldırılsın (sunucu, kod, acil panel, `teardown`) internet, USB ve `hosts` tamamen eski haline döner.

---

### Aşama 4 — Dosya Gönderme, Toplama ve Tek PC Aktarımı
**Amaç:** Yalnız öğretmenin başlattığı, `O:` kullanmayan, OneDrive'sız yerel profil uyumlu, güvenli ve yüksek hızlı dosya dağıtım/toplama.

#### İş Paketleri
- [x] `crates/proto` + `crates/stream`:
  - `fx_put`, `fx_get`, `fx_manifest`, `fx_data`, `fx_result`, `fx_list`, `fx_listing`, `fx_op`. 16 KiB başlığa sığmayan dosya ve site listeleri çerçeve gövdesinde taşınır.
- [ ] Aşama 4'ten kalanlar (henüz yazılmadı):
  - `fx_*` ayrıştırıcıları için `cargo fuzz` hedefleri.
  - **Blok bazlı güvenilir çok noktaya dosya gönderimi** (≥ 3 PC ve > 5 MB): 1–4 MB RaptorQ kaynak blokları, AES-256-GCM, blok bitmap NACK tamamlama (TLS), en yavaş PC diskine göre backpressure/pacing.
- [x] `crates/client/src/files/`:
  - Yerel profil kısaltmaları (`Masaüstü`, `Belgeler`, `İndirilenler`) `WTSQueryUserToken` + `SHGetKnownFolderPath` ile çözülür (**OneDrive kapsam dışı**).
  - Sistem klasörlerine yazma reddi (`C:\Windows`, `Program Files`, `ProgramData`); `%ProgramData%\ELabIstemci\` okuma/yazma tamamen kapalı.
  - Yönlendirme koruması: yol parça parça açılır, `IO_REPARSE_TAG_SYMLINK` ve `IO_REPARSE_TAG_MOUNT_POINT` reddedilir, `GetFinalPathNameByHandle` istenen hedef kök içinde doğrulanır.
  - Kullanıcı klasörlerinde `ImpersonateLoggedOnUser` ile öğrenci sahipliğinde yazma; SHA-256 doğrulamalı geçici dosya → atomik yeniden adlandırma.
- [x] `crates/server-core`:
  - İstenmeyen İ→S `fx_data` / sınır aşımı (`200 MB / 500 dosya / PC`, toplam 4 GB, aynı anda en çok 4 PC) anında bağlantı keser + audit.
  - Toplanan her dosyaya öğretmen PC'de anlık NTFS **`Zone.Identifier` ADS** (`[ZoneTransfer]\r\nZoneId=3`, Mark-of-the-Web) yazılır; `.exe/.msi/.bat/.ps1/...` varsayılan alınmaz.
  - Adlandırma (`PC adına göre` / `Öğrencinin klasörüne göre`: çakışmada `Ahmet (PC-03)`, adsızda `_adsız\PC-05`), UTF-8 BOM + CSV formül enjeksiyonu korumalı `_liste.csv`.
  - Donuk birim uyarısı ve kapat/yeniden başlat öncesi "toplanmamış gönderim" uyarısı.
  - **MCP'ye tamamen kapalı.**
- [x] `crates/server-ui` **Dosyalar** görünümü:
  - Tek pencere (`file_manager`), üç kip: sınıfa gönder, sınıftan topla, tek bilgisayar. Solda öğretmen diski ve gönderilecekler listesi (toplamada ne toplanacağı), sağda sınıf (hız, PC başına ilerleme ve sonuç, yalnız başarısızlara yeniden gönderme, 30 sn kaydet geri sayımı) ya da tek PC'nin diski (gezinme, yeni klasör, yeniden adlandırma, kalıcı silme, iki yönlü sürükle-bırak).

**Aşama 4 Pilot & Kabul Ölçütleri:**
- 15 PC'ye 500 MB gönderim tek akışta tamamlanır; multicast kapalı ağda TLS'ye düşer.
- `Masaüstü\Sınav` → `C:\Windows\System32` junction saldırısı reddedilir + audit'e yazılır.
- Öğrenciden alınan `.docx` öğretmen PC'de Office Korumalı Görünüm'de açılır (`Zone.Identifier` doğrulanır); `_liste.csv` formül enjeksiyonu etkisizleştirilmiştir.

---

### Aşama 5 — İleri Yönetim (Opsiyonel)
- [ ] **Grup çalışması:** PC'leri gruplara ayırma, toplu komut/kısıtlamayı tek gruba uygulama.
- [ ] **Donanım/yazılım envanteri & teknik görünüm:** Süreçler/servisler, Defender/güvenlik duvarı durumu, kurulu yazılımlar (`Table` görünümü).
- [ ] **Uzaktan komut:** Seçili PC'lerde PowerShell çalıştırma (yalnız öğretmen arayüzü/CLI, onaylı, audit'li; MCP'ye kapalı).

---

## 4. Çapraz Kesit Güvenlik (OWASP Top 10) Denetim Kapıları

Her aşama kapanmadan önce şu kontrollerin tamamı yeşil olmalıdır:

| OWASP | Kontrol Maddesi | Hangi Aşamada Zorunlu |
|---|---|---|
| **A01 Erişim Kontrolü** | Yardımcı kullanıcı jetonunda, named pipe PID doğrulamalı; `O:` ve `%ProgramData%\ELabIstemci\` çalıştırma yasaklı; junction/symlink reddi; MCP dar yetkili + 60 sn onay | 1a, 2, 4 |
| **A02 Kriptografi** | TLS 1.3 zorunlu; ALPN `elab-enroll` SPKI channel-bound SPAKE2; `.lkb` Argon2id + XChaCha20-Poly1305; acil parola yalnız Argon2id özeti | 1a |
| **A03 Enjeksiyon** | İstemci metinleri kontrol karakterlerinden temizlenir, Rune `text(...)` ile işlenir (Markdown kapalı); `_liste.csv` `=+-@` kaçışlı; `hosts` yalnız doğrulanmış alan adı → `0.0.0.0`/`::` | 1a, 3, 4 |
| **A04 Güvensiz Tasarım** | `Winlogon\Shell` güncelleme güvenlik ağı (elektrik kesintisinde `explorer.exe` geri yükleme); WFP sabit GUID temizliği; toplama disk kotası + 4 PC eşzamanlılık sınırı | 1a, 3, 4 |
| **A05 Yanlış Yapılandırma** | REST yalnız `127.0.0.1:7080` + `Host` denetimi; `LimitBlankPasswordUse=1`; öğrenci PC'de yalnız 1b'de `7445/udp` (yerel alt ağ + AES-GCM) | 1a, 1b |
| **A06 Bileşenler** | `cargo deny` (RustSec açıkları dahil; `allow-git` yalnız `anomalyco/rune`), `Cargo.lock` repoda, CI'daki Rune `rev` denetimi ile `[patch.crates-io]` uyumu | 0b ve tüm aşamalar |
| **A08 Bütünlük** | Ed25519 (`.epkg`) güncelleme doğrulaması, sürüm geri düşürme reddi, `SHA256SUMS` + GitHub attestation, alınan dosyalarda `Zone.Identifier` ADS + SHA-256 | 1a, 4 |
| **A09 Loglama** | Tüm eylemler (`app`/`elabctl`/`mcp`), acil panel denemeleri, kurcalama olayları `audit.log`'a JSON satırı olarak yazılır (dönemlik saklama) | 1a ve sonrası |
