# ELab — Uygulama Planı

Okul bilgisayar laboratuvarları için ücretsiz, hafif, yerel ağda çalışan, açık kaynak sınıf yönetim aracı. **Her okulda BT öğretmeninin kendisi kurar**: makine adları, hesap adları, IP'ler, PC sayısı ve Windows sürümü okuldan okula değişir; hiçbiri koda veya kuruluma sabit yazılmaz.

**Temel ilke:** Her şey **Rust** ile ve tek API üzerinden çalışır. Bir **Sunucu** (öğretmen uygulaması) ve bir **İstemci** (öğrenci uygulaması) vardır. Sunucu öğretmen penceresinden, `elabctl` komut satırından veya bir yapay zekâ ajanı (MCP) üzerinden aynı komutlarla yönetilir. Uygulamanın içinde yapay zekâ yoktur; yalnız dışarıdan kullanılmaya hazırdır.

```
[Öğrenci PC × N]                                    [Öğretmen PC]
ELab İstemci (elab-client.exe)                 ELab Sunucu (ELab.exe)
  ├─ servis (SYSTEM, Session 0)                       ├─ server-core: bağlantılar, komutlar, audit, WoL
  └─ yardımcı (öğrenci oturumu, Win32 pencereler)     ├─ arayüz (Rune, GPU/native pencere + tepsi)
        │                                             ├─ REST API 127.0.0.1 ─┬─ elabctl      (komut satırı)
        └──(TLS 1.3 + mTLS, kalıcı, giden)───────────►├─ UDP keşif yanıtlayıcı └─ elabctl mcp (yapay zekâ ajanları)
                                                      └─ Wake-on-LAN gönderici
```

**Test kuralı (2027-01-01, öğretmen kararı; önceki "geliştirme PC'sinde deneme yok" kuralının yerini alır):**
- **Geliştirme PC'si (öğretmen tarafı):** `cargo test`, ölçüm programları ve `ELab.exe` ile yayın, izleme ve MCP denemeleri yapılabilir. Kişisel PC olduğu için UWF, disk bölümü, hesap, WFP, USB ve hosts değişikliği burada denenmez; öğrenci istemcisi kurulmaz.
- **Deneme öğrenci PC'si (donduruluyor, sanal makine):** istemci, servis, kısıtlama ve ağ denemeleri burada yapılır. Yeniden başlatma, UWF ve disk değişikliğinden önce sorulur. Başka bir kişinin kullandığı PC deneme hedefi olmaz.
- **Okul laboratuvarı (test kanalı, §8.1):** farklı ekran kartları, çok noktaya yayın, 15 PC ölçeği ve kurulum burada doğrulanır; kararlı sürüm bu denemeden sonra çıkar.

---

## 0. Kararlar ve kullanıcı yanıtları (son güncelleme 2026-12-20)

| Konu | Yanıt / karar | Plana etkisi |
|---|---|---|
| Öğrenci OS | Yalnız Windows | Pardus/Linux kapsam dışı. Windows'a özel API'ler (servis, WTS, WIC, virtdisk, UWF/WMI, klavye kancası) serbestçe kullanılır |
| Çoklu laboratuvar | Aynı okulda birden fazla lab, aynı kurulum dosyasıyla (2026-12-15) | Her PC'ye aynı `ELab-Setup.exe`; kurulumda "Öğretmen / Öğrenci" seçilir, öğrencide lab adı listeden seçilip öğretmen ekranındaki 6 haneli kayıt kodu girilir. Ek dosya/paket yok. Her lab'ın öğretmen PC'si kendi CA'sını üretir; keşifte yalnız kendi sunucusu cevap verir. Öğretmen PC bozulursa şifreli yedekten geri yükleme (§10) |
| Ölçek / ağ | Pilot okul 15 PC; FATİH altyapısı, öğretmen aynı ağda | Diğer okullarda PC sayısı farklı → ızgara 40 PC'ye kadar kendini uyarlar. Kodlamadan önce **Aşama 0 ağ testi** |
| Dağıtım | **Her okulda öğretmen kendisi kurar** (2026-12-15) | Kurulum sihirbazla, komut satırı bilgisi gerektirmez. Adres, hesap ve oda adları sabit değil (§4, §10). Türkçe/İngilizce Windows farkı için gruplar ad yerine SID ile (§5) |
| Diğer sınıf yönetim yazılımları | Kurulum aramaz (2026-12-15) | Kurulum başka sınıf yönetimi veya dondurma yazılımı **aramaz**; varsa temizliği öğretmen yapar |
| Programlama dili | **Rust** | Yalnız Windows hedeflendiği için Go'nun çapraz platform avantajı kalmadı. Rust: en düşük RAM, çöp toplayıcı yok, `windows-rs` ile tüm Win32/COM/WinRT erişimi, bellek güvenliği (SYSTEM yetkili, ağa açık istemci için önemli) |
| Sunucu arayüzü | Native masaüstü → **Rune** (`anomalyco/rune`, 2026-12-16 kararı) | Slint'ten vazgeçildi. WebView yok; GPU-rendered (DX12, `rune-gpu` + `CpuPainter` yedeği), saf Rust bileşenleri (`rune` + `rune-kit`), headless PNG + öğe ağacı testi. Ön sürüm: `dev` revizyonuna sabitlenir ve `server-ui` katmanında izole tutulur (§2) |
| İstemci pencereleri | Kilit, mesaj, gösterge, "Güncelleniyor" ekranı | Arayüz kütüphanesi yok; doğrudan Win32/GDI (`windows-rs`) |
| Performans | Az RAM, minimum ağ gecikmesi | Ölçülebilir hedefler §7'de; kabul ölçütü pilotta doğrulanır |
| Yapay zekâ | Uygulamada yok; ajana hazır olmalı (CLI veya MCP) | `elabctl` (`--json`, `--dry-run`, belirli çıkış kodları) + `elabctl mcp` MVP'de |
| Öğretmen PC | Windows, IP sabit değil (DHCP) | İstemci sunucuyu **son bilinen IP → UDP keşif (CA özetiyle) → kayıtta öğrenilen ad** sırasıyla bulur (§4) |
| Windows sürümü | Pilot okulda Windows 11; diğer okullarda Windows 10 veya 11 olabilir (2026-12-16) | Desteklenen: **Windows 11 (24H2, 25H2, 26H2+)** ve **Windows 10 (22H2)**, yalnız x64. Önerilen: Windows 11 Education 26H2. Kurulum yalnız desteklenmeyen sürümleri (Win11 ≤23H2, Win10 <22H2, Win7/8.1) reddeder; Win11 24H2/25H2'yi engellemez. Win10 22H2'de güvenlik desteği bittiği için kartta uyarı görünür (§2) |
| Etki alanı | **Domain'de değil**, çalışma grubu (2026-12-15) | Yerel hesaplar yeterli; makine hesabı parola yenilemesi ve GPO ile UWF çakışması yok. Ayarlar istemci tarafından yerel olarak yapılır |
| Windows baskısı | Şu an Pro; **Education'a geçirilecek** | UWF yalnız Education / Enterprise / IoT Enterprise'da var; Pro ve Pro Education'da yok (§13 baskı tablosu). Dondurma **yalnız UWF** ile (`C:` her zaman korunur; iç diskteki ek birimler kurulumda tek tek sorulur, USB diskler atlanır). **Yedek yöntem yok** (2026-12-15 kararı, `profile` çıkarıldı): UWF olmayan veya UWF'nin sorun çıkardığı PC'de dondurma olmaz, uygulamanın geri kalanı çalışır (§13) |
| Öğrenci hesabı | Şu an yerel yönetici. Hesap adları okuldan okula değişir. **Yeni hesap açılmaz, hesap türüne dokunulmaz** (2026-12-15) | PC'de **zaten kullanılan aktif hesap** kullanılır, adı ve türü ne olursa olsun (planda "öğrenci hesabı" = bu ortak hesap). Yöneticiyse yönetici kalır; koruma UWF'nin yeniden başlatmada geri dönmesine ve kurcalama alarmına dayanır (§5 A01, §10) |
| Oturum açma | Öğrenciler parolasız masaüstüne düşüyor, **öğrenciler oturum açmaz** | Tek parolasız yerel hesap zaten şifresiz açıldığı için oturum ayarına dokunulmaz (yalnız birden çok hesap varsa kurulum raporlar). Öğrenci açılışta adını ve soyadını yazar (2027-01-02 kararı, §8); ızgarada bu ad, yazılmamışsa makine adı görünür; yardımcı her zaman çalışır |
| Geri yükleme | Windows'un yerel özelliği; uzaktan ve CLI'dan | `elabctl freeze …` Aşama 2'de; UWF WMI üzerinden |
| Overlay | 8 GB yeterli, PC'ler her gün kapatılıyor (2026-12-15: artırılmaz) | Disk overlay 8 GB, eşikler %70 / %90. Dolarsa zorla yeniden başlatma yok, %90 uyarısı yeterli. Kapatmanın gerçek olması için Hızlı Başlatma ve hazırda bekletme kapatılır (§13) |
| BitLocker | Öğrenci PC'lerinde kullanılmıyor; **varsa kapatılır** (2026-12-15) | `freeze setup` onay sormadan şifreyi çözer ve otomatik cihaz şifrelemesini engeller (§13 Hazırlık 1a). Disk şifresiz kalır: bilinçli kabul edilen risk (§5 A02) |
| USB depolama engelleme | **Varsayılan serbest**; yalnız öğretmen uygulamadan açınca engellenir, öğretmen kapatana kadar sürer (2026-12-15) | USB bellek/disk/telefon Gezgin'de görünmez; klavye/fare etkilenmez; takılınca karta bildirim; geçici izin; Pro'da da çalışır. Aşama 3 (§13 "Aşama 3 — Kısıtlamalar") |
| İnterneti kapatma | **Varsayılan açık**; öğretmen açınca **yalnız dış ağ (WAN) kapanır, yerel ağ açık kalır** (2026-12-15) | Yerel ağ kapanırsa öğretmen PC'siyle bağlantı kopar. WFP ile özel aralıklar + öğretmen PC'si açık, gerisi kapalı; okul proxy'si ayrıca engellenir. Aşama 3 (§13) |
| Site engelleme | **hosts dosyasıyla**, öğretmenin listesi; varsayılan kapalı (2026-12-15) | Servis (SYSTEM) yazar, UWF'ye yalnız bu dosya commit edilir; açılışta yeniden yazma ve periyodik denetim yok. Liste Ayarlar → "Engelli siteler"de, kartta uygulanan sürüm. Proxy'li ağda çalışmaz. Aşama 3 (§13) |
| Ekran aktarımı | **Karma kodlama:** az değişen bölge kayıpsız karo, çok değişen bölge donanımsal H.264; **çok noktaya yayın** + FEC, olmazsa tek tek (2026-12-15) | Yazı keskin, bant öğrenci sayısından bağımsız, CPU yükü düşük. Öğrencide tek gelen güvenlik duvarı kuralı `7445/udp`. Hedefler §7, ayrıntı Aşama 1b (§13 "Ekran aktarımı") |
| Dosya gönderme / toplama | **Yalnız öğretmen** gönderir ve alır, **her klasöre / her klasörden**; `O:` kullanılmaz; otomatik toplama yok; Aşama 4 (2026-12-15) | Öğrenci dosya gönderemez (protokol düzeyinde). Dosya gönder + Topla + tek PC dosya penceresi; kayıtlı ödev işlemi yok, sistem klasörlerine yazılamaz, MCP'ye kapalı; toplananlar PC adına veya öğrencinin ad klasörüne göre. Ayrıntı §13 "Aşama 4 — Dosya gönderme ve toplama" |
| Birimler | **`C:` her zaman donar; `D:`, `E:`, `F:` … kurulumda tek tek sorulur** (önerilen: Evet); **USB diskler atlanır, sorulmaz** (2026-12-15) | Kurulumda tüm birimler taranır; USB ayrımı `BusType` ile. "Hayır" denen birim açık ve kalıcı kalır, sonradan değiştirilebilir. "Gizle" modu yok (§13 "Birimler") |
| Donanım (pilot) | 16 GB RAM, 256 GB disk (2026-12-15) | 8 GB overlay + 8 GB `LabVeri` rahat sığar; RAM ≥ 16 GB olduğu için sayfa dosyası kapatılır (< 16 GB okullarda `LabVeri` üzerinde sabit 2–4 GB tutulur, §13 Hazırlık) |
| Bakım | **Haftalık bakım yok** (2026-12-15): bir kez kurulur, UWF açılır, öğretim yılı sonuna kadar aynı kalır | Donukken Windows Update ve uygulama güncellemeleri kapatılır; yoksa her açılışta GB'larca indirip overlay'i doldurur. Acil durum için elle `freeze off` / `servicing` kalır (§13) |
| Öğrenci klasörü | Kalıcı olmalı, varsayılan **1 GB** (2026-12-16), **yalnız kurulumda** (`freeze setup`) boyutlandırılır | Dondurulmayan bölümde sabit boyutlu sanal disk, `O:` "Ödevlerim"; sonradan canlı boyutlandırma yapılmaz (§13) |
| Wake-on-LAN | Evet; bu ağda **zaten çalışıyor** | Güç ve WoL MVP'de. BIOS/NIC ayarları hazır; Aşama 2'de Hızlı Başlatma kapatılınca WoL pilotta yeniden doğrulanır (§13) |
| Acil durum | Öğretmen PC bozulur / ağ kesilirse kilitli PC açılabilmeli (2026-12-15) | Öğrenci PC'de **Ctrl + Shift + F7** (öğretmen uygulamasından değiştirilebilir) + öğretmen parolası → yerel acil durum paneli. Parola öğrenci PC'de yalnız tersine çevrilemez özet olarak durur (§6, §5) |
| Arayüz dili | **Yalnız Türkçe** (2026-12-15) | Öğretmen arayüzü, öğrenci pencereleri, `elabctl` çıktıları, hata mesajları, README ve yükleyiciler Türkçe. Çeviri altyapısı (i18n) kurulmaz; metinler tek bir modülde toplanır ki ileride gerekirse taşınabilsin. Kod içi tanımlayıcılar ve JSON alan adları İngilizce kalır (`--json` çıktısı makine içindir). Windows'un dili fark etmez: İngilizce Windows'ta da çalışır (SID'ler, §5) |
| Lisans | **Açık kaynak** | Tüm repo **GPL-3.0-or-later**; Rune **MIT** lisanslıdır (GPL-3.0 uyumlu) |
| Windows etkinleştirme | Pilot okulda **MAK** (2026-12-15) | Kalıcı etkinleştirme; yıl boyu dondurmayla sorun yok. Uygulama **lisans kontrolü yapmaz** (2026-12-15 kararı); KMS notu yalnız README'de (§10) |
| Kod imzalama | **Şimdilik yok** (2026-12-15) | İlk sürümler imzasız. SmartScreen uyarısı README'de ekran görüntüsüyle anlatılır; bütünlük SHA-256 özeti ve GitHub derleme kanıtıyla (§5 A08). İmzalama 1b'de yeniden değerlendirilir |
| Dağıtım kanalı | **GitHub**, herkese açık repo `Nuilas/ELab` (2026-12-15; repo 2026-12-20) | Sürümler GitHub Releases'ta. Derleme GitHub Actions'ta yapılır, geliştirici PC'sinden yayın çıkmaz |
| Güncelleme | **Otomatik, yalnız GitHub'dan** (2026-12-20, öğretmen kararı; 2026-12-16 kararının yerini alır) | Öğretmen PC'de `ELabGuncelleyici` servisi yeni sürümü kendisi indirir ve doğrular; en üst barda "Yeniden başlat" düğmesi çıkar, tıklayınca UAC'siz kurulur ve ELab yeniden açılır. **"Dosyadan güncelle" yok.** Ayarlar'da Sürüm ekranı. İmza: Ed25519 `.epkg` (minisign biçimi kullanılmaz). Ayrıntı §8.1 |
| Öğrenci PC güncellemesi | **Kendiliğinden ve yeniden başlatmadan** (2026-12-20) | Sunucu güncellenince eski sürümdeki PC'lere kendiliğinden dağıtır; istemci exe'yi değiştirip `uwfmgr file commit` ile kalıcı yapar, 3–5 sn kesinti, açık çalışma kaybolmaz. Sistem değişikliği isteyen nadir sürümler iki yeniden başlatmalı akışa düşer, yalnız PC boştayken (§8.1) |
| Dallar ve kanallar | **`dev` geliştirme, `main` kararlı**; Kararlı / Test güncelleme kanalı (2026-12-20) | `main` korumalı, yalnız PR ile; `vX.Y.Z` etiketi tüm okullara, `vX.Y.Z-beta.N` ön sürümü yalnız Test kanalındaki laba gider. İki kanal arasında sürüm numarasına bakmadan geçilir (2026-12-23, §8.1). Ayrıntı [docs/GELISTIRME.md](docs/GELISTIRME.md) |
| Uzaktan kontrol | **Pilot öncesi zorunlu** (2026-12-16, öğretmen kararı: "olmazsa olmaz") | Öğretmen bir öğrenci PC'sinin ekranını canlı izler ve fare/klavyesini kullanır (`SendInput`, yardımcı kullanıcı oturumunda). İlk sürüm: kayıpsız karo yolu (DXGI veya GDI yakalama + 64×64 zstd, TLS 1:1); H.264 hızlandırma sonraki adım. Güvenlik §13 "Ekran aktarımı → Güvenlik" aynen geçerli (yalnız öğretmen arayüzü, öğrencide gösterge, audit, MCP'ye kapalı) |
| Arayüz sekmeleri | **Oda Düzeni, Dosyalar ve İlk Açılış Sihirbazı pilot öncesi tamamlanır** (2026-12-16, öğretmen kararı) | §8 (Oda Düzeni `layout.json`, Dosyalar `FileTree` + `_liste.csv`) ve §10 sihirbaz adımları pilot kabul ölçütüne girer; statik bilgi kutusu kabul edilmez |

---

## 1. MVP kapsamı (Aşama 1a)

- **İstemci:** Windows servisi (SYSTEM) + öğrenci oturumunda yardımcı süreç; tek `ELab-Setup.exe` → "Öğrenci bilgisayarı" → lab + kayıt kodu ile kurulur (§10)
- Kurulumda PC hazırlığı: mevcut öğrenci hesabını bulma + gerekirse otomatik oturum (yeni hesap açılmaz, hesap türü ve parolalar değişmez), WoL denetimi. **Disk ve UWF'ye dokunulmaz** (Aşama 2'de sunucudan uzaktan yapılır)
- Kayıt (lab adı + 6 haneli kayıt kodu, SPAKE2) ve bağlantı (mTLS); sunucu yedeği / geri yükleme
- Ekran ızgarası (15 PC, değişen ekranlar için 3 sn'de bir küçük resim)
- Tek ekranı tam boyut görme (anlık görüntü)
- Sınıf yönetimi kolaylıkları (§13 tablo): oda düzeni, kartta ön plandaki uygulama simgesi, kilit ekranında kilit işareti, süreli/bağlantılı mesaj
- Kilitle / kilidi aç (klavye kısayolları engelli), mesaj gönder
- **Acil durum paneli:** öğrenci PC'de Ctrl + Shift + F7 (ayarlanabilir) + öğretmen parolası ile yerel kilit açma, yeni sunucuya bağlama, kaldırma (§6)
- **Güç:** kapat, yeniden başlat, oturumu kapat, **Wake-on-LAN ile aç**
- **Sunucu:** Rune arayüzü, sistem tepsisi, REST API
- `elabctl` + `elabctl mcp`, denetim kaydı (audit log)
- **Güncelleme:** GitHub'dan otomatik indirme ve imza doğrulaması, üst barda "Yeniden başlat", öğrenci PC'lerinin yeniden başlatmadan kendiliğinden güncellenmesi (§8.1). İlk sürümden itibaren olmalı; yoksa ilk sürümü kuran okullara düzeltme ulaştırılamaz
- RAM/gecikme ölçümü (`elabctl bench`, istemcinin kendi kaynak raporu)

**MVP dışında:**
- **Aşama 1b:** canlı izleme ve uzaktan kontrol, öğretmen ekranını yansıtma (karma kayıpsız karo + donanımsal H.264, çok noktaya yayın; §13 "Ekran aktarımı"), DXGI yakalama, MSI/kod imzalama.
- **Aşama 2:** Education geçişi sonrası dondurma (UWF), öğrenci klasörü, güncelleme kapatma; yıl boyu donuk kullanım. Hazırlık (`freeze setup`) sunucudan uzaktan yapılır; PC başına yeniden USB ile gitmek gerekmez.

---

## 2. Mimari kararlar

| Konu | Karar | Gerekçe |
|---|---|---|
| Programlama dili | Rust (stable), MSVC araç zinciri, `x86_64-pc-windows-msvc` | Tek exe, runtime yok, GC yok |
| Sunucu arayüzü | **Rune** (`github.com/anomalyco/rune`, sabit `dev` rev + `rune-kit` + dahili `tray/` + `rune-notify`) (2026-12-16) | Native GPU-rendered Rust (Windows DX12, `rune-gpu` + WARP / `CpuPainter` yedeği, ön-derlenmiş DXBC + ClearType), WebView yok, harici tepsi kütüphanesi gerekmez, `rune_kit::shell` (`SplitView`/`Sidebar`/`Toolbar`/`Table`/`FileTree`/`Dialog`/`Menu`), `rune-headless` PNG + öğe ağacı testi. Bütün Rune crate'leri kök `Cargo.toml`'da aynı `rev`'e sabitlenir |
| Arayüz bağımsızlığı | Tüm mantık `server-core`'da; Rune yalnız ince görünüm katmanı | Rune ön sürüm (`dev`) olduğundan olası API değişiklikleri veya kütüphane değişimi yalnız `server-ui` içinde izole kalır |
| İstemci pencereleri | Doğrudan Win32 + GDI (`windows-rs`), mesajda `TaskDialog` | Yardımcı 15 MB'ın altında kalır |
| Asenkron ağ | `tokio`: istemcide **`current_thread`**, sunucuda 2 işçi iş parçacığı | İstemcide gereksiz iş parçacığı ve yığın yok |
| TLS | `rustls` (TLS 1.3, mTLS + ALPN ayrımı), sertifika üretimi `rcgen` | OpenSSL bağımlılığı yok |
| İstemci ↔ Sunucu | Kalıcı TLS 1.3 bağlantısı, **ALPN ayrımı** (`elab-v1` mTLS / `elab-enroll` SPAKE2), **ikili çerçeve**, **öncelikli yazma kuyruğu**, **7443/tcp** | Bkz. §3 ve §5. Bağlantıyı istemci başlatır; **öğrenci PC'de gelen port açılmaz** |
| Sunucu adresi | **son bilinen IP** → **UDP keşif (CA özetiyle)** → kayıtta öğrenilen ad | Adlar okuldan okula değiştiği için sunucu adla değil CA özetiyle tanınır. Keşifte istemci `7444/udp`'ye yayın sorgusu gönderir, sunucu tek noktaya yanıt verir; öğrencide dinleyen port yok |
| Yönetim API | REST (`axum`), `127.0.0.1:7080`, Bearer token | `elabctl` ve MCP için. Arayüz HTTP kullanmaz, `server-core`'u doğrudan çağırır |
| İstemci yapısı | Servis (Session 0, SYSTEM; `windows-service`) + yardımcı (öğrenci oturumu, **oturum kullanıcısı jetonuyla** `WTSQueryUserToken`) (2026-12-16) | Session 0 ekrana erişemez. Yardımcı SYSTEM yetkisiyle GUI çizmez (standart kullanıcı okullarında LPE riskini kaldırır). Tüm ayrıcalıklı işler serviste; öğrenci yardımcıyı kapatırsa servis süreç tutamacından anında fark edip 2 sn'de yeniden başlatır ve öğretmene bildirir (§5 A01) |
| Ekran yakalama | MVP: GDI `StretchBlt` ile **doğrudan 480 px'e küçülterek**; 1b: DXGI Desktop Duplication | 1080p tam kare (~8 MB) yerine ~0,9 MB tampon |
| JPEG | **Windows WIC** (kodla/çöz), q80; küçük resim 960 px (2026-12-22) | Ek kütüphane yok |
| Ekran aktarımı (1b) | **Karma:** az değişen bölge kayıpsız karo (zstd), çok değişen bölge donanımsal H.264 (Media Foundation); çok noktaya yayın `7445/udp` + AES-GCM + RaptorQ FEC, yedek tek tek TLS (2026-12-15) | Yazı keskin, bant öğrenci sayısından bağımsız, CPU yükü düşük. Ayrıntı §13 "Ekran aktarımı" |
| Wake-on-LAN | Sihirli paket UDP 9 ve 7: alt ağ yayını + 255.255.255.255, öğretmen PC'den | WoL bu ağda çalışıyor. Öğrenci istemcisi üzerinden aktarma yalnız yedek |
| Dondurma | **Yalnız UWF** (Education / Enterprise / IoT Enterprise); yedek yöntem yok (2026-12-15) | UWF olmayan PC'de dondurma komutları "bu PC'de dondurma yok" döner; diğer özellikler etkilenmez |
| Öğrenci klasörü | Dondurulmayan `LabVeri` bölümünde sabit boyutlu VHDX → `O:` | Windows istemcide klasör kotası yok; sınır fiziksel |
| CLI / MCP | `clap`; MCP için kendi küçük JSON-RPC katmanımız (stdio; `rmcp` kullanılmadı) | Aynı exe: `elabctl mcp` |
| Derleme profili | `release`: `client`/`elabctl` için `lto = "fat"`, `codegen-units = 1`; `server-ui` (Rune) için `lto = "thin"`, `panic = "abort"`, `strip = true` | Küçük istemci exe, düşük bellek; CI'da bağlayıcı OOM ve 15+ dk bekleme önlenir |
| Windows 10 | **Windows 10 22H2 x64 de desteklenir** | Kullanılan API'lerin hepsi (WTS, WIC, virtdisk, UWF WMI, DXGI, `TaskDialog`) Windows 10'da var; Rust'ın MSVC hedefi ve Rune (DX12 / `CpuPainter`) Windows 10'da çalışır (eski GPU'da `CpuPainter` yedeği pilotta doğrulanır). Maliyeti test matrisine bir sürüm eklemek. Kod sürüme göre dallanmaz; baskı (Pro / Education) dallanır. Windows 10'un ücretsiz güvenlik desteği Ekim 2025'te bitti: UWF yıl boyu açık kaldığı için kabul edilir, ama sunucu kartında "güvenlik güncellemesi yok" uyarısı gösterir |

**Değerlendirilen arayüz kütüphaneleri:**

| Kütüphane | Durum (2026-12) | Karar |
|---|---|---|
| **Rune (Anomaly)** | Ön sürüm (`dev` git revizyonu, MIT, DX12 (`rune-gpu`) + `CpuPainter`, `rune-kit`, `rune-headless`, `rune-cli`) | **Seçildi (2026-12-16)** — `dev` commit rev'i sabitlenir (2027-01-02: `96f2f57`; `wgpu` çatalı kalktığı için `[patch.crates-io]` gerekmez), risk `server-ui` içinde izole edilir |
| Slint | Kararlı, 1.19.x | Vazgeçildi (2026-12-16); yedek seçenek |
| egui | Kararlı, yaygın | Yedek; görünümü öğretmen uygulamasına uygun değil |
| iced, GPUI, Xilem, Floem, Makepad | 1.0 öncesi / erken | Uygun değil |
| Tauri, Dioxus, Wails | WebView2 | RAM hedefiyle çelişiyor |

**Mevcut açık kaynak alternatifler:**

| Proje | Windows öğrenci | Neden kendi projemiz |
|---|---|---|
| **Veyon** (GPLv2, C++/Qt) | ✅ | En yakın alternatif. Ancak öğretmen öğrencilere bağlanır (öğrencide açık port 11100, IP/ad listesi gerekir), dondurma ve öğrenci klasörü yok, CLI ajana uygun değil (JSON/`--dry-run`/MCP yok), Qt + UltraVNC ile birden çok süreç |
| Epoptes, Lider/Ahenk, pardus_yonet | ❌ (Linux/Pardus) | Kapsam dışı |
| MeshCentral, RustDesk | ✅ | Genel uzaktan yönetim; sınıf ızgarası ve kilit yok |

Aşama 0'da isteğe bağlı olarak 1–2 PC'de Veyon denenir; RAM ve kullanım karşılaştırması kendi projemizin hedeflerine kıyas noktası olur.

**Lisans:** tüm repo **GPL-3.0-or-later**; Rune **MIT** lisanslıdır (GPL-3.0 ile uyumlu; Rune'un kendi üçüncü parti bildirimleri `THIRD_PARTY_NOTICES.md` incelenerek dahil edilir).
- Bağımlılık lisansları GPLv3 ile uyumlu olmalı: MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0; `cargo deny` izin listesiyle her derlemede denetlenir (`allow-git` yalnız `https://github.com/anomalyco/rune` için açılır).
- Her kaynak dosyada `SPDX-License-Identifier: GPL-3.0-or-later`; kökte `LICENSE`; yükleyicide lisans metni ve kaynak kodu bağlantısı.
- Barındırma: GitHub herkese açık repo. Her sürüm etiketi (`v0.1.0` …) GitHub Actions'ta `windows-latest` üzerinde derlenir; Releases'a `ELab-Setup.exe` (öğretmen ve öğrenci PC'lere kurulan tek dosya), imzalı güncelleme paketleri `ELab-<sürüm>.epkg` ve `elab-client-<sürüm>.epkg` (yalnız uygulama içi güncelleme için; elle kurulum için değil), `SHA256SUMS` ve derleme kanıtı (artifact attestation) yüklenir. `vX.Y.Z-beta.N` etiketleri ön sürüm (pre-release) olarak yayınlanır.

---

## 3. Bileşenler ve repo yapısı (Cargo workspace)

```
crates/proto/          çerçeve, mesajlar (messages), doğrulama (validate), uzaktan izleme protokolü (remote)  #![forbid(unsafe_code)]
crates/pki/            CA, CSR imzalama, SPAKE2 kayıt, kaldırma kodu, yedek şifreleme, TLS ayarları (tls)    #![forbid(unsafe_code)]
crates/server-core/    hub, transport (TLS/kayıt/oturum), rest (127.0.0.1:7080), store, approval (MCP onayı), audit,
                       files (toplama/dağıtma), lesson (öğretmen tercihleri, kayıtlı listeler), broadcast (7445/udp), remote (1:1 izleme/kontrol), update_job, wol  #![forbid(unsafe_code)]
crates/server-ui/      ELab.exe: Rune arayüzü — main, model (durum), bridge (server-core köprüsü), class (hedef ve ders komutları), shell (üst çubuk, sol menü, komutlar, alt çubuk),
                       monitor (ekranlar/büyütme/oda/liste), details (PC bilgileri), tools (küçük pencereler), palette (Ctrl+K), views (Ayarlar), file_manager, release_notes, theme, icons,
                       capture (ana ekran: DXGI, yedek GDI), source_capture (seçilen ekran/pencere: Windows.Graphics.Capture), h264_enc, remote_viewer (ayrı izleme/kontrol penceresi)
crates/client/         elab-client.exe (install | uninstall | service | ui | update-apply): net (oturum), os_exec (OS işlemleri),
                       win (tüm unsafe Win32: servis, pipe, yardımcı, oturum jetonu), freeze (UWF), restrict (USB/WFP/hosts),
                       files, remote (karo fark/zstd + oturum kapısı), h264_dec, state, update_flow
crates/update/         .epkg biçimi, Ed25519 doğrulama, SemVer/geri düşürme ve kanal kuralı, güncelleme faz durumu; bin/epkg.rs imzalama aracı  #![forbid(unsafe_code)]
crates/updater/        elab-updater.exe: öğretmen PC güncelleyici servisi ELabGuncelleyici (GitHub yoklama, WinHTTP, kurulum) (§8.1)
crates/stream/         ekran yayını paketleri (AES-256-GCM, tekrar penceresi)  #![forbid(unsafe_code)]
crates/elabctl/        elabctl.exe: CLI (clap) + `mcp` alt komutu + REST istemcisi
tools/netcheck/        Aşama 0 ağ testi aracı
installer/ELab.iss     Inno Setup: tek kurulum dosyası (Öğretmen / Öğrenci bileşenleri)
build.ps1              cargo build --release, dist/ + SHA256SUMS (geliştirme PC'sinde yalnız -SkipTests)
.github/workflows/     ci.yml (dev/main push ve PR: test, clippy, sürüm tutarlılığı) + release.yml (etiket: derle, Ed25519 imza, SHA256SUMS, attestation, Release / ön sürüm)
docs/GELISTIRME.md     dallar, güncelleme kanalları, sürüm çıkarma, ajan çalışma düzeni
AGENTS.md              ajanlar için değişmez kurallar ve güvenlik değişmezleri
deny.toml              cargo-deny: lisans izin listesi + bilinen açıklar
LICENSE                GPL-3.0-or-later
README.md              kurulum, kullanım, kurtarma prosedürü, KVKK notu
```

### Protokol (İstemci ↔ Sunucu)

**İkili çerçeve:** `4 bayt uzunluk (BE) | 1 bayt tip | 2 bayt üst bilgi uzunluğu | üst bilgi (kısa JSON) | yük (ham bayt)`.
- Görüntüler JSON/base64 içinde değil, ham JPEG olarak yükte gider.
- Kayıt aşamasında çerçeve en fazla 64 KB, oturumda 16 MB.

**Öncelikli yazma kuyruğu:** iki kuyruk — kontrol (komut, sonuç, ping) ve toplu veri (görüntü). Büyük görüntüler 16 KB parçalara bölünür; kontrol çerçeveleri her parça arasında araya girer.

| Tip | Yön | Açıklama |
|---|---|---|
| `discover` / `discover_ok` | İ→S / S→İ (UDP 7444) | kurulumda: kayıt modu açık lab'lar (lab adı + makine adı); sonrasında: CA özetiyle kendi sunucusunu bulma |
| `enroll` / `enroll_ok` | İ→S / S→İ | SPAKE2 mesajları (kayıt kodu ağdan gitmez) → doğrulanmış kanalda CA sertifikası + CSR → istemci sertifikası |
| `hello` | İ→S | hostname, oturumdaki kullanıcı, OS sürüm/baskı/derleme, oda, sürüm, kilit durumu, **MAC + IP + maske**, dondurma durumu, kanarya sonucu, öğrenci klasörü doluluğu |
| `ping` | İ→S | 15 sn'de bir; RAM/CPU, overlay doluluğu. Sunucu 60 sn okuma zaman aşımı uygular. Gönderimde: bir PC'nin komut kuyruğu (64) 2 sn boşalmazsa ya da tek çerçeve 30 sn'de yazılamazsa yalnız o PC'nin bağlantısı kapatılır, diğerlerinin komutları beklemez |
| `restrict_event` (3) | İ→S | USB / internet engeli kurcalandı ve geri uygulandı. "USB takıldı" bildirimi **yapılmadı** |
| `freeze_state` | İ→S | UWF durumu değişince hemen: şimdiki / sonraki açılış, korunan birimler, değişikliği ELab mü yaptı (`izinli`/`izinsiz`), son kanarya sonucu (§13 "Kurcalamaya karşı") |
| `fg_app` | İ→S | ön plandaki program değişince: exe'nin görünen adı + 32 px simge (ör. "Google Chrome"). Pencere başlığı gönderilmez (belge adı gibi kişisel bilgi içerebilir); geçmiş tutulmaz |
| `thumb` | İ→S | küçük resim akışı açıkken ve ekran değiştiyse küçük resim |
| `chunk` | İ→S | parçalanmış büyük görüntü (tam ekran) |
| `session` | İ→S | oturum açıldı/kapandı (WTS bildirimi) |
| `cmd` / `result` | S→İ / İ→S | `lock`, `unlock`, `message`, `screenshot`, `power`, `freeze`, `folder`, `restrict` (3: USB, internet ve site engeli ayarı), `update`, `uninstall`, `config` (her bağlantıda sunucudaki ayarlar; istemci yerel değeri ezer) (istek kimliğiyle) |
| `update_data` | S→İ | imzalı istemci paketi, 16 KB parçalar halinde toplu veri kuyruğunda |
| `show_start` / `show_stop` (1b) | S→İ | ekran yayını: grup adresi, akış çözünürlüğü, oturum anahtarı (yalnız bu TLS kanalında) |
| `show_report` (1b) | İ→S | 2 sn'de bir kayıp oranı, eksik karo listesi, yenileme isteği |
| `show_data` (1b) | S→İ / İ→S | çok noktaya yayın almayan alıcıya aynı kodlanmış veri (yedek yol), geç katılan için tam ekran karolar; 1:1 izlemede öğrenciden öğretmene |
| `input` (1b) | S→İ | uzaktan kontrol: fare (0–65535 oran), klavye |
| `fx_put` / `fx_get` (4) | S→İ | dosya gönder / topla: iş kimliği, yol, desen, dosya listesi (göreli ad, boyut, SHA-256), sınırlar |
| `fx_manifest` / `fx_data` / `fx_result` (4) | İ→S (`fx_data` iki yönlü) | toplanacak dosya listesi, 16 KB parçalar toplu veri kuyruğunda, dosya başına sonuç. İ→S veri **yalnız sunucunun açtığı `fx_get` iş kimliğine bağlıysa** kabul edilir, yoksa bağlantı düşer |
| `fx_list` / `fx_listing` / `fx_op` (4) | S→İ / İ→S / S→İ | tek PC dosya penceresi: klasör içeriği, yeni klasör / yeniden adlandır / sil |

Servis ↔ yardımcı: iki tek yönlü named pipe (`\\.\pipe\elab-ui-cmd-<ek>`, `…-rep-<ek>`); `<ek>` her servis başlangıcında rastgele üretilir ve yardımcıya `--pipe` ile verilir, servis yaşadığı sürece ad boşa çıkmaz (öğrenci süreci adı kapamaz). Kilit ve mesaj, yardımcı komutu alınca başarılı sayılır; 5 sn içinde almazsa hata döner. ACL SYSTEM + aktif oturum kullanıcısı SID'ine açık, servis bağlanan ucun PID'ini (`GetNamedPipeClientProcessId`) kendi başlattığı yardımcı PID'iyle eşleştirir (başka süreç bağlanamaz); aynı çerçeve biçimi.

---

## 4. Ağ (FATİH altyapısı)

- **Sabit IP gerekmez (2026-12-15 teyidi):** okulda tüm PC'ler DHCP ile dinamik IP alır; hiçbir yere IP yazılmaz, hiçbir işlem IP'ye bağlı değildir.
  - **Öğrenci PC hiç aranmaz:** bağlantıyı her zaman öğrenci başlatır; sunucu öğrenciyi IP ile değil **sertifikasıyla** tanır. Öğrencinin IP'si değişirse bir sonraki bağlantıda yeni IP'den gelir, kartı aynı kalır.
  - **Öğretmen PC yayınla bulunur:** öğrenci "ELab sunucusu kim?" diye ağa yayın yapar, sunucu cevap verir (aşağıda). Kaydedilen son IP yalnız hızlı deneme içindir; yanlışsa birkaç saniyede keşfe geçilir.
  - **Wake-on-LAN** IP değil **MAC adresi** ile çalışır; sihirli paket ağın tamamına yayın olarak gider.
  - **Tek koşul:** öğretmen ve öğrenci PC'leri aynı ağ bölümünde (aynı alt ağ / VLAN) olmalı ki yayın ulaşsın. Ayrı bölümlerdeyse makine adıyla bulma devreye girer; Aşama 0 ağ testi bunu okulda baştan doğrular.
- **Adres stratejisi (adlardan bağımsız):** öğretmen PC'nin adı ve IP'si her okulda farklıdır ve DHCP ile değişebilir. İstemci kayıt sırasında (kayıt koduyla doğrulanmış kanaldan) yalnız sunucunun **CA özetini** öğrenip saklar ve sunucuyu sonra şu sırayla arar:
  1. Son başarılı bağlantının IP'si (`client.json` önbelleği)
  2. UDP keşif: istemci `7444/udp`'ye kendi CA özetini taşıyan yayın sorgusu gönderir; **yalnız özeti eşleşen sunucu** tek noktaya yanıt döner (aynı ağdaki diğer laboratuvarların sunucuları sessiz kalır), istemci yanıttaki özeti de doğrular
  3. Kayıt sırasında öğrenilen öğretmen PC makine adı (ad sonradan değişirse 1 ve 2 yeterli)
  Kurulumdan önce (henüz CA özeti yokken) keşif sorgusu "kayıt modu açık laboratuvarlar" ister; yalnız kayıt modu açık sunucular lab adı + makine adıyla yanıt verir. Bu yanıt güvenilir sayılmaz, yalnız listeyi doldurur; doğrulama kayıt koduyla yapılır.
  Hangisi çalışırsa IP önbelleğe yazılır. Aynı ağda iki laboratuvar (iki öğretmen sunucusu) varsa her istemci yalnız kendi CA özetine bağlanır; başka laboratuvarın sunucusuna yanlışlıkla bağlanamaz. Sunucu kimliği her durumda mTLS ile doğrulandığı için yanlış adrese bağlanmak güvenlik açığı oluşturmaz.
- **Wake-on-LAN:** istemci her `hello`'da MAC/IP/maske bildirir, sunucu `clients.json`'da saklar. Uyandırma sırası:
  1. Öğretmen PC'den alt ağ yayınına (ör. `10.x.x.255`) ve `255.255.255.255`'e, UDP 9 ve 7 portlarına sihirli paket
  2. Yedek (**yapılmadı**): 30 sn içinde istemci bağlanmazsa çevrimiçi bir öğrenci istemcisinden `wol_relay` ile yerel yayın. MAC adresi bilinmeyen PC'ye paket gönderilemez; arayüz ve audit bunu yazar
- **Firewall:** yalnız öğretmen PC'de gelen **7443/tcp** ve **7444/udp**; öğrenci PC'de gelen kural yok. Kurallar kurulumda eklenir. **Aşama 1b'de tek istisna:** ekran yayınını almak için öğrenci PC'de `elab-client.exe`'ye bağlı, yalnız yerel alt ağdan `7445/udp` gelen kuralı (§13 "Ekran aktarımı").
- **Aşama 0 — ağ testi (kodlamadan önce, ~1 saat, okulda):** `netcheck` öğretmen PC'de dinler, 2–3 öğrenci PC'den çalıştırılır ve raporlar:
  1. Öğrenci → öğretmen 7443/tcp erişimi
  2. Öğrenci yayın sorgusunun öğretmene ulaşıp ulaşmadığı ve yanıtın dönmesi
  3. Öğretmen PC adının öğrenci PC'den çözümlenmesi (DNS / NetBIOS / LLMNR)
  4. Gidiş-dönüş gecikmesi (p50/p95) ve bant genişliği
  5. WoL: `netcheck`'in kendi sihirli paketiyle bir PC'yi uyandırma (ağda çalıştığı biliniyor; yalnız doğrulama)
  6. Envanter: Windows baskısı (`EditionID`; **Pro Education ile Education ayrımı**) / derlemesi, `Client-UnifiedWriteFilter` özelliği mevcut mu, RAM, disk boyutu ve boş alan, **tüm birimler (`D:`, `E:` …: boyut, dolu alan, dosya sistemi, aynı disk mi ikinci disk mi, bağlantı türü `BusType`: iç / USB)**, BitLocker durumu
  7. **Ağ hızı:** öğretmen PC ve öğrenci PC bağlantı hızı (100 Mbit / 1 Gbit), switch'ler arası bağlantı
  8. **Çok noktaya yayın:** öğretmen PC'den `239.255.x.y:7445`'e TTL=1 test akışı (ör. 8 Mbit/sn, 60 sn); her öğrenci PC alıp almadığını ve **paket kaybı oranını / ardışık kayıp uzunluğunu** raporlar. Aynı anda başka bir porttan (laboratuvar dışı bir PC varsa) akışın dışarı taşıp taşmadığı; IGMP snooping olmayan switch'te tüm portlara basılması laboratuvar içinde sorun değil, okul ağına taşıyorsa not edilir
  9. **Ekran kartı / kodlayıcı envanteri:** ekran kartı üreticisi ve modeli, Media Foundation donanımsal H.264 kodlayıcı ve çözücü var mı, Windows "N" baskısı mı (Media Feature Pack)
  Sonuca göre adres stratejisinin varsayılanı, Aşama 2 disk düzeni ve Aşama 1b ekran aktarımının çok noktaya yayın / tek tek gönderim varsayılanı belirlenir.

---

## 5. Güvenlik modeli

1. Sunucu ilk çalıştırmada üretir: CA (ECDSA P-256), sunucu sertifikası, `admin.token`, `mcp.token`, `clients.json`, `audit.log` → `%ProgramData%\ELab\` (ACL: yalnız Administrators + öğretmen hesabı).
2. **Kayıt (`7443/tcp`, ALPN `elab-enroll`):** `elab-client install --lab <ad> --code <6 hane>` (setup'ın "Öğrenci bilgisayarı" seçeneği bunu çalıştırır; dosya yok). Kayıt modu açıkken sunucu `7443/tcp` üzerinde TLS 1.3 ALPN `elab-enroll` bağlantısını istemci sertifikası olmadan kabul eder ve bu kanalda yalnız `enroll`/`enroll_ok` çerçevelerine izin verir (diğer tüm çerçeveler bağlantıyı keser). İstemci ve sunucu kayıt koduyla **SPAKE2** el sıkışması yapar ve anahtarı sunucunun TLS sertifika SPKI SHA-256 özetine bağlar (channel binding: kod ağdan gitmez, çevrimdışı deneme ve MITM aktarım yapılamaz; sahte sunucu kodu bilmediği için reddedilir). Bu doğrulanmış kanaldan istemci CA sertifikasını alıp özetini sabitler, CSR gönderir; sunucu `pc-xxxxxxxx` kimlikli istemci sertifikası imzalar. İstemci anahtarı `%ProgramData%\ELabIstemci\` (ACL: yalnız SYSTEM + Administrators).
3. **Sonraki bağlantılar (`7443/tcp`, ALPN `elab-v1`):** yalnız zorunlu **mTLS**; sertifika CN + seri numarası `clients.json` ile eşleşmeli. `revoke` anında bağlantıyı keser. Kayıt modu kapalıyken `elab-enroll` el sıkışması reddedilir.
4. **Yönetim API:** yalnız localhost; token sabit zamanlı karşılaştırma; Host başlığı denetimi (DNS rebinding'e karşı); gövde 64 KB sınırı.
5. **İstemciden gelen veri güvenilmez:** metinde kontrol karakterleri temizlenir, kısaltılır; Rune metin öğeleri (`text(...)`) biçimlendirme/markup yorumlamaz. `fg_app` simgesi en fazla 32×32 px / 8 KB PNG kabul edilir, sınırı aşan veya çözülemeyen simge atılır (bozuk görüntüyle sunucuyu çökertme / bellek tüketme denemesine karşı).
5a. **Mesajdaki bağlantılar:** öğrenci PC'de yalnız `http://` ve `https://` bağlantıları tıklanabilir yapılır; `file:`, `ms-settings:`, `javascript:` gibi şemalar düz metin kalır (mesaj yoluyla yerel program/ayar açtırmaya karşı). Yardımcı zaten oturumdaki öğrenci kullanıcısının jetonuyla çalıştığı için bağlantı doğrudan varsayılan tarayıcıda ve öğrenci yetkisiyle açılır (SYSTEM ile asla açılmaz). Servisin dosya işlerindeki kimliğe bürünme işlevi `src/win/user_token` içinde toplanır.
6. **Servis sertleştirme:** servisi yalnız Administrators durdurabilir (öğrenci hesabı yönetici olduğu için bu sınır öğrenciyi durdurmaz; tespit A01'deki alarmlarla); kurtarma eylemi "yeniden başlat"; named pipe yalnızca servisin başlattığı yardımcı PID'ini kabul eder (`GetNamedPipeClientProcessId`).
7. **Hesaplar:** yeni hesap açılmaz, hesap türü ve parolalar değiştirilmez. Tek parolasız yerel hesap zaten şifresiz açıldığı için oturum kayıt defterine gereksiz yere dokunulmaz (saklanan bir sır yok). **Boş parolalı hesap ağdan oturum açamamalı** (`LimitBlankPasswordUse=1`, Windows varsayılanı): hesap yönetici olduğu için bu ayar kritik, kapalıysa aynı ağdaki herkes PC'ye parolasız yönetici olarak bağlanabilir. Kurulum denetler; kapalıysa açar ve raporlar (hesaba değil sistem ayarına dokunur).
8. **Yüksek etkili işlemler** (kapat, yeniden başlat, oturum kapat, dondurmayı çöz, dondurmayı tamamen geri alma (`freeze teardown`), klasör temizleme, toplu işlemler, (4) öğrenci PC'de dosya silme ve "topladıktan sonra öğrenciden sil"): arayüzde onay, CLI'da `--dry-run`, audit; MCP'den gelirse öğretmen penceresinde onay zorunlu.
9. **Bellek güvenliği:** `unsafe` yalnız `client/src/win/` ve `server-ui` içindeki Win32 sınırında; `proto`, `pki`, `server-core`, `update`, `stream` (1b) `#![forbid(unsafe_code)]`. Ağdan gelen çerçeveyi ayrıştıran kod `cargo fuzz` ile test edilecek (hedefler henüz yazılmadı; bugün yalnız birim testleri var).
10. **MCP ve KVKK:** MCP üzerinden **ekran görüntüsü varsayılan olarak kapalı**. Bir yapay zekâ ajanına öğrenci ekranı vermek, görüntünün yurt dışındaki bir model sağlayıcısına aktarılması demektir (KVKK yurt dışı aktarım). Ayarlardan bilinçli olarak açılmadıkça `screenshot` aracı MCP'de görünmez.
10a. **Acil durum parolası:** öğrenci PC'de yalnız Argon2id özeti (bellek 64 MB, 3 tur, rastgele tuz) saklanır; sunucuda da parola düz metin tutulmaz, aynı özet `%ProgramData%\ELab\` altında. Özet sunucudan istemciye yalnız mTLS bağlantısı içinde gider. Öğrenci hesabı yönetici olduğu için dosya ACL'si aşılabilir; koruma özetin tersine çevrilemez ve yavaş olmasına dayanır → parola en az 10 karakter, sihirbaz zayıf parolayı reddeder. Parola karşılaştırması sabit zamanlı. Deneme sınırı sayacı servis tarafında tutulur (yardımcı yeniden başlatılarak sıfırlanamaz).
11. **Dil ve ad bağımsızlığı:** ACL ve grup işlemleri iyi bilinen SID'lerle yapılır (Administrators `S-1-5-32-544`, Users `S-1-5-32-545`, SYSTEM `S-1-5-18`). Türkçe Windows'ta grup adı "Yöneticiler" olduğu için adla işlem yapılmaz. Hesap ve makine adları yalnız görüntü içindir; kimlik sertifika ile taşınır.

### OWASP Top 10 notları

- **A01 Erişim kontrolü:** tek öğretmen rolü; MCP token'ı daha dar kapsamlı (revoke, kayıt modu, güncelleme, klasör temizleme yok; ekran görüntüsü varsayılan kapalı). **Öğrenci hesabı yönetici kalır (2026-12-15 kararı, bilinçli kabul edilen risk):** öğrenci UAC'ye "Evet" diyerek servisi durdurabilir, yardımcıyı Görev Yöneticisi'nden kapatıp kilidi atlatabilir, ELab'ü kaldırabilir, `O:`'daki çalıştırma yasağını kaldırabilir. Dondurma açıkken bunların hepsi **yeniden başlatınca geri döner**. Geri dönmeyen tek şey UWF'nin kendisini kapatmaktır (`uwfmgr filter disable` kalıcıdır). Önlemler: servis durunca/bağlantı koparsa kartta "istemci kapatıldı" uyarısı, yardımcı 2 sn'de yeniden başlar, UWF izinsiz kapatılırsa ve kanarya hatasında UWF yeniden açılana kadar kapanmayan kırmızı uyarı; öğretmen tek tıkla yeniden dondurur (§13 "Kurcalamaya karşı"). Kilit ve ayarlara karşı öğrencinin yerel bir seçeneği yoktur (§6 "Öğrenci tarafında ayar yok"). Aşama 2 (UWF) öncesinde öğrencinin yaptığı değişiklikler kalıcıdır.
- **A02 Kriptografi:** TLS 1.3 zorunlu; anahtar dosyaları için NTFS ACL (öğrenci hesabı yönetici olduğu için istemci anahtarını okuyabilir; sızan anahtar yalnız o PC'yi taklit eder, öğretmen `revoke` ile keser). Öğrenci PC disklerinde BitLocker kapatılır (2026-12-15 kararı): PC fiziksel olarak çalınırsa disk okunabilir. Diskte kişisel veri yok, yalnız `O:`'daki ödevler ve istemci anahtarı var (anahtar `revoke` ile geçersiz kılınır); risk bilinçli kabul edilir, README'de belirtilir.
- **A04 Güvensiz tasarım:** kilit penceresi güvenlik sınırı değildir (Ctrl+Alt+Del açılır); sınav güvenliği için Aşama 3 kısıtlamaları gerekir. WoL sihirli paketi kimlik doğrulamasızdır (protokol gereği). Öğrenci klasörü tek kalıcı alan olduğu için çalıştırma izni kapalı (§13).
- **A05 Yanlış yapılandırma:** REST API LAN'a açılırsa token düz HTTP'de taşınır → varsayılan kapalı, açılırsa TLS şart. Öğrenci PC'de gelen port yok (1b'de yalnız ekran yayını için `7445/udp`; şifreli ve kimlik doğrulamalı, doğrulanmayan paket ayrıştırılmaz).
- **A06 Bileşenler:** CI'da her push ve PR'da `cargo deny` (RustSec açıkları, lisanslar, kaynaklar); `Cargo.lock` repoda. Rune ön sürüm git bağımlılığı olduğundan tam commit hash'ine (`rev`) sabitlenir; bütün Rune crate'lerinin aynı `rev`'de olduğu CI'da denetlenir (`ci.yml` içindeki adım), `deny.toml` `allow-git` yalnız `https://github.com/anomalyco/rune` ile sınırlıdır.
- **A07 Kimlik doğrulama:** kayıt kodu yalnız 6 hanedir; güvenliği SPAKE2'nin çevrimdışı denemeye izin vermemesine ve çevrimiçi deneme sınırına dayanır (5 yanlışta kod değişir). Kod yalnız kayıt modu açıkken (en fazla 2 saat) geçerlidir, diske yazılmaz; kodu ekrandan gören birinin kaydettiği cihaz ızgarada görünür ve `revoke` edilir.
- **A08 Bütünlük:** ilk sürümler kod imzasız → sahte bir "ELab" exe'si başka sitede dolaşırsa Windows ayırt edemez. Önlem: yalnız GitHub Releases'tan indirme (README'de vurgulu), `SHA256SUMS`, GitHub derleme kanıtı (`gh attestation verify` ile doğrulanabilir), sürümler yalnız Actions'ta derlenir. İlk kayıtta sunucu kayıt koduyla (SPAKE2) doğrulanıp CA özeti sabitlendiği için sahte bir sunucu ne yeni kurulan ne de kayıtlı istemcileri ele geçiremez. Kalan risk: kayıt modu açıkken öğretmen ekranındaki kodu gören biri kendi cihazını kaydedebilir → yeni PC ızgarada hemen görünür, öğretmen "Kaldır" der; kayıt modu kurulum bitince kapatılır ve 2 saatte kendiliğinden kapanır. Uygulama içi güncellemeler Ed25519 imzalı `.epkg` paketleriyle doğrulanır (sunucu ve istemci ayrı ayrı), gömülü açık anahtar dışında hiçbir paket kurulmaz, sürüm geri düşürme reddedilir; öğretmen PC'deki SYSTEM güncelleyici paketi yalnız SYSTEM'e ait klasörden ve kurmadan hemen önce yeniden doğrulayarak çalıştırır (§8.1). Authenticode kod imzalama 1b'de.
- **A09 Loglama:** her işlem `audit.log`'a JSON satırı: zaman, aktör (`app`/`elabctl`/`mcp`), işlem, hedefler, sonuç. Reddedilen (iptal edilmiş, sürümü uymayan) PC 10 dakikada en çok bir kez yazılır; sürekli yeniden denemesi eski kayıtları silemez. Saklama süresi bir dönem (KVKK: gereğinden uzun tutulmaz).

---

## 6. İstemci davranışı

- **Servis (`elab-client service`):** ağ bağlantısı, kayıt, komut yönlendirme, güç, dondurma, acil panel doğrulaması ve klasör işlemleri. `WTSRegisterSessionNotification` ile oturum değişimini izler; aktif konsol oturumunda yardımcıyı **oturum kullanıcısının jetonuyla** (`WTSQueryUserToken` + `CreateProcessAsUser`) başlatır ve süreç tutamacını (`WaitForSingleObject`) izler. Yardımcı kapanırsa/öldürülürse servis 2 sn içinde yeniden başlatır ve sunucuya "yardımcı kapatıldı" uyarısı gönderir. Yardımcı SYSTEM yetkisi taşımadığı için standart kullanıcı bulunan okullarda GUI üzerinden yetki yükseltme (LPE) yüzeyi oluşmaz.
- **Yardımcı (`elab-client ui`):** Win32 pencereleri (kilit, mesaj, gösterge, "Güncelleniyor" ekranı), ekran yakalama; Per-Monitor DPI-aware v2.
- **Yakalama hattı:** 3 sn'de bir (2026-12-22, öğretmen isteği; okulda denenmedi) GDI `StretchBlt` → 960 px tampon → karenin özeti bir öncekiyle aynıysa **gönderilmez** → WIC JPEG → yazma kuyruğu. Tamponlar yeniden kullanılır.
- **Komutlar:** `lock`, `unlock`, `message`, `screenshot`, `power`, `freeze`, `folder`, `restrict` (3: USB, internet ve site engeli ayarı), `update`, `uninstall`, `config` — hepsi idempotent.
- **Ön plan izleme:** yardımcı `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` ile ön plandaki pencerenin exe'sini bulur; yalnız exe değişince `fg_app` gönderir (görünen ad + simge). Pencere başlığı, URL ve geçmiş gönderilmez/tutulmaz.
- **Süreli mesaj:** `message` komutu isteğe bağlı `timeout_s` taşır; süre dolunca pencere kendiliğinden kapanır. Bağlantı kuralı §5 madde 5a.
- **Klavye (2026-12-23, okulda denenmedi):** kilitte ve tam ekran yayında öğrencinin bastığı hiçbir tuş arkadaki programa geçmez; acil panel açıkken yazılabilir. `Ctrl+Shift+F7` ikisinde de çalışır: kanca Ctrl ve Shift'i kendisi izler, çünkü yuttuğu tuşu Windows basılı saymaz. Tuş kaydı tutulmaz.
- **Kilit:** sanal ekranın tamamını kaplayan en üstte pencere; ortasında büyük **kilit işareti** ve "Bilgisayar öğretmen tarafından kilitlendi" yazısı (öğrenci arıza sanmaz; 2026-12-15 kararı, ayrı "karartma" yok). Fare ve klavye kilitli; düşük seviye klavye kancası (`WH_KEYBOARD_LL`) ile Win, Alt+Tab, Alt+F4, Ctrl+Esc engellenir. Ctrl+Alt+Del engellenemez (bilinçli sınır); kilit oturum yeniden açıldığında tekrar uygulanır.
- **Güç:** `shutdown` / `reboot` / `logoff` **anında** uygulanır, geri sayım yok (2026-12-15 kararı): `InitiateShutdownW` (açık uygulamalar zorla kapatılır, "kaydedilsin mi?" penceresi beklenmez) / `WTSLogoffSession`. Uyarı yalnız öğretmen tarafındaki onay penceresindedir: "Öğrencilerin kaydedilmemiş çalışmaları kaybolur."
- **Güvenlik ağı:** sunucu bağlantısı 60 sn'den uzun koparsa kilit kendiliğinden açılır (öğretmen ayarlardan kapatabilir, ör. sınavda; o zaman tek çıkış aşağıdaki acil durum panelidir).
- **Acil durum paneli (2026-12-15 kararı):** öğretmen PC'si bozulur, ağ kesilir veya sunucu yeniden kurulursa öğretmenin öğrenci PC'sinin başında müdahale edebilmesi için.
  - **Açılış:** kısayol tuşu, varsayılan **Ctrl + Shift + F7**; öğretmen uygulamasının Ayarlar'ından değiştirilir ve tüm istemcilere gönderilir. Kilitliyken kısayolu zaten çalışan klavye kancası yakalar; kilitsizken yardımcı `RegisterHotKey` ile dinler. Kısayol başka bir programla çakışırsa kayıt hatası sunucuya bildirilir.
  - **Parola:** kısayol önce parola penceresi açar. Parola öğretmen uygulamasında belirlenir (kurulum sihirbazında zorunlu; varsayılan parola yok, en az 10 karakter). Öğrenci PC'ye **parolanın kendisi hiç gönderilmez ve saklanmaz**; yalnız **Argon2id özeti** (tuzlu, yavaş, tersine çevrilemez) gider ve `%ProgramData%\ELabIstemci\` altında yalnız SYSTEM'in okuyabildiği dosyada durur. Dosyayı ele geçiren biri parolayı göremez; yalnız tahmin deneyebilir, Argon2id her denemeyi yavaşlattığı için uzun parola pratikte kırılamaz.
  - **Deneme sınırı:** 5 yanlış denemede panel 5 dk kilitlenir, her seferinde süre ikiye katlanır; denemeler sunucuya bildirilir ("PC-04'te acil panel parolası 5 kez yanlış girildi").
  - **Paneldeki işlemler** (yalnız bunlar): Kilidi aç · Mesajı / "Güncelleniyor" ekranını kapat · Bağlantı durumu (sunucu IP'si, son bağlantı, hata) · Yeni sunucuya bağla (ağdaki kayıt modu açık laboratuvarları listeler, lab seçilir + kayıt kodu girilir; dosya seçme penceresi açmaz) · Dondurmayı kapat / aç (sonraki açılış, onaylı) · ELab'ü kaldır (onaylı; dondurma kuruluysa önce `freeze teardown` adımlarını yerel çalıştırır, §13) · Kapat.
  - **Panel penceresi** oturum kullanıcısının yetkisiyle açılır (SYSTEM değildir); parola doğrulaması ve seçilen tüm ayrıcalıklı işlemler (kilit açma, yeniden bağlama, dondurma, kaldırma) named pipe üzerinden Session 0 servisi tarafından yürütülür. Panelde dosya aç/kaydet penceresi, tarayıcı veya komut satırı açtıracak hiçbir öğe bulunmaz.
  - **Kayıt:** panelin her açılışı ve yapılan her işlem yerel log'a yazılır, sunucuya bağlanınca audit'e aktarılır ve kartta gösterilir ("PC-04: acil panelden kilit açıldı, 10:42").
  - Parola veya kısayol değişince yeni özet ilk bağlantıda tüm istemcilere gider; o an kapalı olan PC açılınca alır. Çevrimdışı PC'de eski parola geçerli kalır.
- **Otomatik oturum:** PC açılınca öğrenci hesabının oturumu kendiliğinden açılır; yardımcı her zaman çalışır.
- **KVKK:**
  - Öğrencinin açılışta yazdığı ad yalnız bellekte ve oturum boyunca tutulur: diske, yedeğe, `audit.log`'a yazılmaz, REST/MCP'ye verilmez; PC kapanınca silinir. Izgarada bundan başka makine adı, ortak hesabın adı ve ön plandaki programın adı/simgesi vardır (pencere başlığı, site adresi ve geçmiş yok).
  - İzleme sürerken öğrenci ekranında kırmızı, tıklanamayan "Öğretmen bu ekranı görüntülüyor" göstergesi; anlık görüntüde 5 sn görünür.
  - Keylogger yok (klavye kancası yalnız kilit sırasında ve yalnız kısayol engeller, tuş kaydetmez), ekran kaydı yok.
  - İzleme başlangıç/bitişi audit'e yazılır; MCP ekran görüntüsü varsayılan kapalı.
  - Okul idaresinin yazılı onayı alınır.
- **Kurcalama tespiti:** servis beklenmedik şekilde durursa veya bağlantı ani koparsa sunucuda "istemci kapatıldı" uyarısı; yeniden bağlanınca son durdurma nedeni (Olay Günlüğü 7036/7034) raporlanır. UWF izinsiz kapatılırsa ilgili kartta, UWF yeniden açılana kadar kapanmayan kırmızı uyarı ve tek tıkla yeniden dondurma (§13 "Kurcalamaya karşı").
- **Yeniden bağlanma:** üstel bekleme 1 sn → 30 sn.
- **Log:** `%ProgramData%\ELabIstemci\client.log`, 5 MB döngüsel.
- **Öğrenci tarafında ayar yok (2026-12-15 kararı):** öğrenci PC'de ELab'ün hiçbir ayar ekranı, menüsü, tepsi simgesi, "çıkış/duraklat" düğmesi yoktur. Öğrencinin gördüğü tek şeyler: kilit ekranı, öğretmen mesajı (yalnız "Tamam"), izleme göstergesi, (Aşama 4) "Öğretmen dosyalarına erişiyor" göstergesi ve toplama öncesi "Çalışmanı kaydet" geri sayımı, "Güncelleniyor" ekranı; hiçbirinde seçenek yok. Tek istisna öğretmenin parolasıyla açılan acil durum panelidir (yukarıda); parolasız hiçbir işlem yapılamaz.
  - **Tüm ayarlar sunucudadır.** İstemcinin diskte tuttuğu yalnız kimliği (sertifika), sunucunun CA özeti ve son IP'dir. Davranış ayarları (mesaj, kilit kısayolları, dondurma, klasör boyutu, küçük resim akışı vb.) her bağlantıda sunucudan gönderilir ve istemci bunları uygular; yerelde değiştirilen bir değer bir sonraki bağlantıda sunucununkiyle ezilir.
  - **Yerel komutlar kilitli:** `elab-client.exe` öğrenci PC'de elle çalıştırıldığında durum değiştiren hiçbir şey yapmaz. `uninstall` (Windows "Uygulamalar" listesinden kaldırma dahil) yalnız öğretmen uygulamasının o PC için ürettiği **tek kullanımlık kaldırma kodu** ile (sunucunun imzaladığı, 10 dk geçerli) çalışır; kodsuz denemede reddedilir ve sunucuya "yerel kaldırma denemesi" uyarısı gider. Kurulu PC'de setup yeniden "Öğrenci bilgisayarı" ile çalıştırılırsa yalnız onarım/güncelleme yapar, kaydı değiştirmez; başka bir laboratuvara kaydolmak yalnız kaldırma sonrası veya acil durum panelinden (öğretmen parolası) mümkündür. Dondurma, klasör, güç ve güncelleme işlemlerinin yerel komutu yoktur; yalnız sunucudan gelir.
  - Öğrenci PC'de `elabctl` ve REST API yoktur (yalnız öğretmen PC'de).
  - **Sınır (dürüst not):** öğrenci hesabı yönetici kaldığı için (2026-12-15 kararı) Windows'un kendi araçlarıyla (Hizmetler, Görev Yöneticisi, dosya silme) ELab'ü durdurmak teknik olarak engellenemez. ELab bu durumda kendisi değişiklik yaptırmaz; olanı **tespit eder ve öğretmene gösterir** ("istemci kapatıldı", "dondurma kapatıldı" uyarıları) ve dondurma açıksa yeniden başlatınca her şey geri döner.

---

## 7. Performans hedefleri

### RAM (Görev Yöneticisi, özel çalışma kümesi)

| Bileşen | Hedef | Nasıl |
|---|---|---|
| İstemci servisi | **≤ 8 MB** | `tokio` `current_thread`, GC yok, sabit tamponlar |
| İstemci yardımcısı (boşta) | **≤ 15 MB** | Arayüz kütüphanesi yok; 960 px'e doğrudan yakalama; tampon yeniden kullanımı |
| İstemci yardımcısı (1b, yayın / izleme sırasında) | Pilotta ölçülür (başlangıç hedefi ≤ 80 MB) | D3D11 ve Media Foundation yalnız yayın başlayınca yüklenir; yayın bitince kodlayıcı/çözücü ve dokular serbest bırakılır, boşta değer 15 MB'a döner *(Kodda, 2026-12-22, okulda ölçülmedi: izleme bitince kare tamponları da bırakılır; bekleyen yakalama iş parçacığı yoklama yapmaz, oturum başlayınca uyandırılır.)* |
| Sunucu (15 küçük resimle) | **≤ 150 MB (DX12 GPU)** · **≤ 60 MB** (`CpuPainter` / tepside) *(pilotta ölçülür)* | Rune (DX12 sürücü payı dahildir; `CpuPainter` yedeği var), WebView yok; küçük resim dokuları (`rune-image` atlas) yeniden kullanılır; pencere tepsideyken küçük resim akışı ve kare çizimi durur; `procwatch` ile canlı izlenir |
| `elabctl` / `elabctl mcp` | ≤ 10 MB | Yalnız çağrıldığında çalışır |

### Ağ gecikmesi

| Ölçü | Hedef (p95, 15 PC) |
|---|---|
| Kilit / mesaj komutunun 15 PC'ye ulaşması | **≤ 50 ms** |
| Küçük resmin yaşı | ≤ 1 sn |
| Tam ekran anlık görüntü | ≤ 300 ms |
| WoL → istemcinin bağlanması | ≤ 2 dk (donanıma bağlı) |

### Ekran aktarımı (Aşama 1b, §13 "Ekran aktarımı")

Başlangıç hedefleri; araştırmaya dayalı tahmindir, pilotta 15 PC ile ölçülüp kesinleştirilir.

| Durum (öğretmen ekranı → 15 öğrenci, 1080p) | Toplam bant | Öğretmen CPU | Öğrenci CPU | Ekrandan ekrana gecikme (p95) |
|---|---|---|---|---|
| Durgun ekran | ~0 | ~0 | ~0 | — |
| Yazı yazma / menü / pencere | < 1 Mbit/sn | < %3 | < %3 | ≤ 50 ms |
| Tam ekran video 30 fps | ≤ 9 Mbit/sn (FEC dahil) | < %10 | < %5 | ≤ 100 ms |
| Tek tek gönderime düşülmüşse (video) | ≤ 9 Mbit/sn × öğrenci sayısı | < %15 | < %5 | ≤ 120 ms |
| Bir öğrenciyi izleme (1:1, 30 fps) | ≤ 8 Mbit/sn | — | izlenen PC < %10 | ≤ 80 ms |
| Geç katılan öğrencinin görüntüye oturması | — | — | — | ≤ 1 sn |

Çok noktaya yayında bant ve öğretmen CPU'su öğrenci sayısından bağımsızdır. Donanımsal kodlayıcısı olmayan PC'de hedef 720p / 15 fps'dir.

**Gecikmeyi düşüren tasarım:** kalıcı bağlantı (komut başına el sıkışma yok), `TCP_NODELAY`, öncelikli kuyruk + 16 KB parçalama, ikili çerçeve, komutların 15 PC'ye paralel gönderimi, değişmeyen ekranın gönderilmemesi.

### Ölçüm
- İstemci her `ping`'te kendi RAM/CPU kullanımını bildirir; sunucuda kart üzerinde ve `elabctl hosts --json`'da görünür.
- `elabctl bench lock|thumb|screenshot [hedef]` komutun gönderilmesinden PC'nin yanıtına (görüntüde resmin gelişine) kadar geçen süreyi PC başına ve p50/p95 olarak ölçer. Kilit testinde kilit ölçümden hemen sonra açılır; zaten kilitli PC atlanır, böylece ölçüm öğretmenin kilidini açamaz. Sonuç audit'e de yazılır.
- Hedefler okul pilotunda 15 PC ile kabul ölçütü olarak doğrulanır.

---

## 8. Sunucu (öğretmen uygulaması — arayüz ve kullanım)

**2027-01-02 tasarımı (kodda; okulda denenmedi).** Kullanıcının onayladığı taslağa göre yazıldı; görünüm opencode masaüstü uygulamasının teması ve simgeleridir (`rune-theme-opencode`). 2026-12-23 tasarımının süzgeç satırı, durum şeridi ve sağ paneli kaldırıldı. Ölçü aynı: öğretmen pencereyi açtığında ne yapacağını okumadan anlar ve ders sırasında ana ekrandan çıkmaz.

**Dört ilke:**
1. **Tek ekran.** Ders işlerinin hepsi ana ekrandadır. Dersle ilgisi olmayanlar (kayıt, dondurma, güncelleme, yedek) Ayarlar'dadır. Ayarlar ve Dosyalar ayrı pencere değil, ana panelin sayfasıdır; `Esc` ekranlara döner.
2. **Önce hedef.** Hiçbir PC seçili değilse hedef **tüm sınıftır**. Sırayla: menüsü açılan PC, büyütülen PC, seçilenler, süzgeçte görünenler. Kaç PC'nin seçili olduğu alt çubukta yazar. “Ekranımı göster” büyütülmüş PC varken de tüm sınıfa gider. Program açılışında ve yeni PC gelince kendiliğinden seçim yapılmaz.
3. **Durum görünür kalır.** Yayın (süresiyle) alt çubukta, MCP onayı ve takılan uzaktan oturum pencerenin üst ortasında durur ve oradan bitirilir; güncelleme üst çubuğun sağındadır. Sorunlu, kilitli ve kapalı PC sayıları sol menüdedir. İnternet, USB, site engeli ve ses kendi anahtarında görünür. MCP onay metni hiçbir zaman kısaltılmaz.
4. **Sade Türkçe.** Ekranda SPAKE2, Argon2id, hosts gibi terimler yer almaz.

**Ana ekran:**
- **Sol menü:** Tüm sınıf (açık / toplam), Ara, Durum (Sorunlu / Kilitli / Kapalı; süzgeçtir, sayısı 0 olan görünmez), Tek tıkla aç (kayıtlı sayfa ve programlar), Ayarlar. Genişliği kenarından çekilir (180–420 piksel), dar çekilince kapanır. Menüye başka özellik eklenmez (2027-01-02 kararı).
- **Komutlar:** Ekranımı göster ▾ · Kilitle ▾ · Dosyalar · Mesaj · Güç ▾ ve sağda İnternet / USB bellek / Site engeli / Ses anahtarları. PC'ler arasında farklıysa anahtar “karışık” görünür, basınca hepsi açılır.
- **Ekranlar:** ekran, ad, o anki program ve varsa olağan dışı durum. Tıklamak yalnız o PC'yi seçer; köşedeki kutu, `Ctrl`, `Shift` ve boş yerden sürükleme birden çoğunu seçer; çift tık uzaktan kontrolü açar; sağ tık tek PC menüsüdür ve büyütme oradadır (**Büyüt**). Sıra ada göredir ve sayılar insan gibi sayılır (PC-2, PC-10'dan önce).
- **Ekran boyutu:** alt çubukta Sığdır, − , sürgü, + . Sürgünün üstünde tekerlek, ekranların üstünde `Ctrl` + tekerlek aynı işi yapar; düz tekerlek kaydırır. Ekranlar yeni yerine kayarak gider ve farenin altındaki ekran yerinde kalır.
- **Liste:** sıralanabilir sütunlar; internet, USB, site engeli ve ses her PC için satırdan değiştirilir.
- **Oda görünümü:** `Ctrl+K` → “Oda”. Kartlar masaların yerine göre dizilir; “Yerleşimi düzenle” ile sürüklenir, dolu yere bırakılan PC oradakiyle yer değiştirir (`%ProgramData%\ELab\layout.json`).
- **Ses anahtarı** öğretmenin istediğini gösterir ve ses kapalı kaldığı sürece öğrenci açamaz. PC komutun başarısız olduğunu söylerse anahtar geri döner. Bağlantısı kopup gelen PC'ye sunucu komutu yeniden gönderir; kapalıyken sesi açılan PC sessiz dönmez.
- **Ayarlar** ana panelin ortasında dar bir sütundur: solda kutusuz menü ("Uygulamaya dön", Ara, üç grup), sağda en çok 677 piksellik içerik.
- **Klavye:** `Ctrl+K` komut, PC ve kayıtlı öğe arar; `F1` bütün kısayolları gösterir; `Esc` sırayla menüyü, pencereyi, sayfayı, büyük ekranı, seçimi ve süzgeci kapatır.

**Ders araçları** (öğrenci programı `Hello`'da `lesson_tools` bildirmeyen eski sürümse komut gönderilmez, öğretmene kaç PC'nin almadığı yazılır):

| Araç | Davranış |
|---|---|
| Sayfa ya da program açma | Yalnız `http(s)` adresi; program için yalnız ad ya da yerel `.exe` yolu, argümansız. Öğrencinin kendi oturumunda ve yetkisiyle çalışır. Sık kullanılanlar kaydedilir |
| Programları kapatma | Pencerelere kapanması söylenir; kaydedilmemiş iş varsa program öğrenciye sorar. Zorla kapatma yok |
| Ses | Etkin bütün çıkış aygıtları sessize alınır ya da açılır. Kapalıyken yardımcı 250 ms'de bir denetler ve açılan sesi yeniden kapatır; yardımcı yeniden başlarsa servis durumu yeniden gönderir. Kilit gibi, bağlantı kopunca (ayar açıksa) ve acil parolayla serbest kalır |
| Kilit yazısı | Kilit ekranına o derse özel yazı; sık kullanılanlar kaydedilir |
| Ekranı kaydet | O anki ekran `Belgeler\ELab Ekran Görüntüleri` klasörüne yazılır; yalnız öğretmen basınca, otomatik kayıt yok |

Bu araçlar REST'te ve MCP izin listesinde **yoktur**; yalnız arayüzden çalışır. Tercihler (kayıtlı öğeler, tema, görünüm, menü genişliği) öğretmen PC'sinde tutulur. PC grupları, rastgele öğrenci ve “Normale dön” kullanılmadığı için kaldırıldı (2027-01-02 kararı).

**Neden böyle (2026-12-23 araştırması):** NetSupport School yorumlarında PC'lerin rastgele sırada görünmesi ve ilk ekranın bunaltması, Veyon isteklerinde özel kilit yazısı, kayıtlı program ve site listesi, kapalı PC'leri gizleme öne çıkıyor ([NetSupport yorumları](https://www.capterra.com/p/18847/NetSupport-School/reviews/), [Veyon istekleri](https://github.com/veyon/veyon/issues)). Karşılaştırılan beş ürünün hepsinde kart ızgarası, kilit, uzaktan kontrol, güç, yayın, sayfa ya da program açma, mesaj ve oda düzeni var.

**Diğer kurallar:**
- **Sistem tepsisi:** pencere kapanınca tepside çalışmaya devam eder; menüde ELab'ı Göster, Çıkış ve yayın sürerken dondurma seçenekleri bulunur.
- **İlk kullanım:** kayıtlı PC yokken ana ekran yapılacak ilk adımları gösterir. Kayıt açıkken kod büyük puntoyla görünür (§10).
- **Küçük resim akışı:** pencere görünürken 3 saniyede bir, simge durumunda ya da tepsideyken 15 saniyede bir. ("Yayın" kelimesi planda yalnız 1b'deki ekran yayını için kullanılır.)
- **MCP onayları:** MCP'den gelen yüksek etkili istekler ana ekranda Onayla / Reddet ile bekler; 60 sn içinde onaylanmazsa reddedilir.
- **Onay isteyen işlemler:** kapatma, yeniden başlatma, dondurma ve çözme (PC'ler hemen yeniden başlar), ödev klasörünü temizleme, programları kapatma ve kayıt silme; pencere kaç PC'nin etkileneceğini adlarıyla yazar.
- **Görünüm:** açık ve koyu tema (varsayılan: Windows'un seçimi). En küçük pencere 1080×600.
- **Ad Soyad ekranı (2027-01-02 kararı):** öğrenci oturumu açılınca tam ekran gelir; en az iki sözcük yazılana kadar kapatılamaz, küçültülemez, Windows tuşu ve Alt+Tab ile geçilemez; öğretmen bağlı olmasa da çıkar. Üstüne yalnız kilit, yayın, öğretmen mesajı ve acil parola penceresi gelir; öğretmen uzaktan kontrolle yazabilir. Ad o Windows oturumu boyunca geçerlidir: yardımcı yeniden başlarsa (ör. güncelleme) yeniden sorulmaz, yeni oturumda sorulur.
- **Görünen ad:** öğrencinin adı, yoksa PC adı. Sıralama ve oda düzeni her zaman PC adına göredir; listede ve Bilgiler'de PC adı da yazar. Ad öğrencinin beyanıdır: hedef seçiminde, kayıtlarda ve kaldırma kodunda PC adı geçer.
- **Öğrencinin gördüğü pencereler** (ad, kilit, acil parola, mesaj) öğretmen uygulamasının koyu renklerini ve düğme biçimini kullanır, her zaman koyudur ve ekran ölçeğine uyar. Yazı tipi Windows'un Segoe UI'ıdır; öğrenci programına yazı tipi gömülmez.
- **Deneme kipi (yalnız geliştirme derlemesi):** `ELAB_DEMO=1` örnek bir sınıf açar; ağ, kayıt ve ayar dosyası kullanmaz.
- **Ayarlar → Güvenlik, acil durum paneli:** parola (değiştir), kısayol tuşu (varsayılan Ctrl + Shift + F7), "bağlantı kopunca kilidi ve sesi aç" (varsayılan açık). Değişiklik tüm istemcilere `config` ile gider.

### 8.1 Güncelleme (otomatik, GitHub'dan; 2026-12-20 kararı)

Güncelleme **yalnız GitHub Releases'tan** gelir; "Dosyadan güncelle" yoktur (2026-12-20). Okul ağı GitHub'ı engellemiyor (öğretmen beyanı). Dallar, kanallar ve sürüm çıkarma adımları: [docs/GELISTIRME.md](docs/GELISTIRME.md).

**Bileşenler:**

| Parça | Nerede | Görevi |
|---|---|---|
| `elab-updater.exe` servisi `ELabGuncelleyici` (SYSTEM) | Öğretmen PC (kurulumun Öğretmen bileşeni) | GitHub'ı yoklar, paketleri indirir, imzayı doğrular, kuruluma hazır bekletir; "Yeniden başlat" gelince kurulumu **UAC'siz** sessiz çalıştırır |
| `ELab.exe` | Öğretmen PC (oturum kullanıcısı) | Üst barda "Yeniden başlat" düğmesi, Ayarlar → Güncelleme ve yedek → Sürüm kartı, öğrenci PC'lerine otomatik dağıtım |
| `elab-client.exe` servisi | Öğrenci PC | Paketi sunucudan alır, imzayı **kendisi de** doğrular, yeniden başlatmadan kurar |

**Öğretmen PC akışı:**
1. **Yoklama:** servis açılıştan 30 dk sonra, sonra 24 saatte bir `api.github.com/repos/<repo>/releases` sorgular; Sürüm ekranındaki "Şimdi kontrol et" anında sorar. WinHTTP kullanılır (Windows proxy ayarı ve sertifika deposu kendiliğinden; ek HTTP kütüphanesi yok). GitHub'a yalnız sürüm sorgusu gider; User-Agent `ELab/<sürüm>`, okul/PC/öğrenci bilgisi yok.
2. **Kanal:** *Kararlı* (varsayılan) yalnız normal Release'leri, *Test* ön sürümleri (`vX.Y.Z-beta.N`) de görür. Kanal Ayarlar → Güncelleme ve yedek'ten seçilir. SemVer sırası: `0.2.0-beta.1 < 0.2.0-beta.2 < 0.2.0`. **Kanal değiştirme (2026-12-23 kararı; okulda denenmedi):** çalışan sürüm betaysa Kararlı kanal son kararlı sürümü numarası küçük olsa da verir (alt sınır `SWITCH_FLOOR` = `0.2.0`); düğme "Kararlı sürüme geç" olur. Test kanalı yalnız daha yeni sürüm verir. Kural tek yerdedir (`elab_update::check_upgrade_version`); öğretmen servisi ve öğrenci PC'si aynı işlevi kullanır, imza ve özet denetimi değişmez.
3. **Hazırlık (sorulmadan):** kanalın verdiği sürüm varsa yalnız `ELab-<sürüm>.epkg` (içinde `ELab-Setup.exe`) indirilir, Ed25519 imzası gömülü anahtarla doğrulanır ve `C:\Program Files\ELab\guncelleme\` içinde bekletilir. Bu klasör bilerek Program Files altındadır: standart kullanıcı yazamaz (`%ProgramData%` alt klasörü `Users: dosya oluştur` iznini devralırdı ve doğrulanmış kurulum dosyası SYSTEM çalıştırmadan önce değiştirilebilirdi). İstemci paketi ayrıca indirilmez: Release iş akışı `elab-client-<sürüm>.epkg`'yi kurulumun içine `{app}\elab-client.epkg` olarak gömer. Servis yeniden başlarsa önceden indirilmiş ve hâlâ doğrulanan paket ağsız "hazır" olur.
4. **Bildirim:** ELab.exe en üst barda yeşil düğme gösterir: `↻ ELab <sürüm> hazır — Yeniden başlat`.
5. **Yeniden başlat:** ELab.exe `elab-updater.exe`'nin `%TEMP%\elab-relaunch-<pid>.exe` kopyasını kullanıcı haklarıyla `relaunch` kipinde başlatır, servise parametresiz `install` gönderir (named pipe) ve kapanır. Servis paketi **kurmadan hemen önce yeniden** doğrular, `ELab-Setup-<sürüm>.exe`'yi çıkarır ve kendi kopyası `guncelleme\elab-updater-run.exe` ile `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` çalıştırır (kopya, Setup'ın `elab-updater.exe`'yi değiştirebilmesi için). Kurulum servisi durdurur, dosyaları yazar, `elab-updater.exe install` ile servisi yeniden kaydedip başlatır; sonuç `guncelleme\son-kurulum.json`'a yazılır. Yardımcı servis yeni sürümü bildirince (ya da kurulum hatasını görünce, en çok 15 dk) ELab.exe'yi açar. Kesinti 10–20 sn; bilgisayar yeniden başlamaz, öğrenci PC'leri kendiliğinden yeniden bağlanır. `CreateProcessAsUser` gerekmez: oturumda çalışan yardımcıyı ELab kendisi başlatır.
6. **Sürüm notları (2026-12-23, öğretmen isteği; okulda denenmedi):** ELab yeni sürümle ilk açıldığında "ELab güncellendi" penceresi Eklendi / Düzeltildi / Çıkarıldı bölümlerini gösterir; atlanan sürümler varsa hepsi listelenir. Pencere kapatılınca sürüm `config.json`'a (`notes_seen_version`) yazılır ve bir daha açılmaz; kapatılmadan elektrik giderse yeniden açılır. Yeni kurulumda açılmaz. Metin `CHANGELOG.md`'den derlemeye gömülür (internet gerekmez); GitHub Release metni de aynı dosyadan üretilir. Yazım kuralı: `docs/GELISTIRME.md` §13.
7. **Sürüm kartı (Ayarlar → Güncelleme ve yedek):** kurulu sürüm, protokol sürümü, kanal, GitHub'daki son sürüm ve notları, son kontrol zamanı, güncelleme durumu (yok / indiriliyor / hazır / hata: …), öğrenci PC'lerinin sürüm dağılımı, "Şimdi kontrol et".

**Öğrenci PC akışı (yeniden başlatmasız, 2026-12-20):**
1. ELab.exe yeni sürümle açılınca kurulumla gelen `elab-client.epkg`'yi doğrular (imza + sürüm ELab'ın kendi sürümüne eşit olmalı), bellekte tutar ve **eski sürümdeki her çevrimiçi PC'ye kendiliğinden** gönderir (mevcut mTLS oturumu, 16 KB parçalar, toplu veri kuyruğu). Sonradan bağlanan eski sürümlü PC bağlanınca güncellenir. Öğretmen testten kararlıya döndüyse beta çalıştıran PC'ler de aynı yoldan kararlı sürüme iner. Öğrenci PC'si internete çıkmaz. Öğrenci PC'leri kanal seçmez: bağlı oldukları ELab'ın sürümünü alırlar.
2. Servis imzayı kendisi doğrular (sunucuya güvenmez), `update-apply` sürecini başlatır: servis durur → eski exe `elab-client.old.exe` olur → yeni exe yerine konur → **UWF açıksa** her iki dosya `uwfmgr file commit` ile kalıcı diske yazılır ve yerindeki dosyanın özeti paketle karşılaştırılır → servis yeni sürümle başlar.
3. **Doğrulama:** yeni servis 2 dk içinde çalışıp sunucuya doğru sürümle bağlanmazsa eski exe geri konur ve o da commit edilir (**geri alma**). Kesinti 3–5 sn: öğrenci ekranındaki yardımcı bir an kapanıp açılır, öğrencinin açık programları ve çalışması etkilenmez; bu yüzden ders sırasında da yapılır.
4. Kartta "güncel ✓ / geri alındı ⚠ / hata".

**Exe dışında değişiklik gerektiren sürümler (2026-12-20 tasarımı):**
- **Kurulum klasöründeki ek dosyalar** (ileride DLL, veri dosyası vb. gerekirse): `.epkg` bir dosya kümesi taşıyacak biçimde genişletilir (`EPKG002`): imzalı manifest her dosyanın yolunu ve SHA-256'sını listeler. Yol yalnız `C:\Program Files\ELab\` altına göreli olabilir (`..`, mutlak yol, `:` / ADS, kısayol yok; uzantı izin listesi). Her dosya `.new` olarak yazılır → özeti doğrulanır → yerine konur → `uwfmgr file commit`; kaldırılan dosya `uwfmgr file commit-delete`. Bugün istemci tek exe olduğu için paket `EPKG001`'de kalır; ihtiyaç doğduğunda `EPKG002`'ye geçilir (eski istemci tanımadığı MAGIC'i "biçim desteklenmiyor" diye reddeder, yanlışlıkla kurmaz).
- **Sistem değişiklikleri** (güvenlik duvarı kuralı, kayıt defteri değeri, servis ayarı, klasör ACL'i): pakete **betik veya komut girmez**. Yeni istemci sürümünün kendi kodunda sürüm numaralı **geçiş adımları** (migration) bulunur; servis açılışta uygulanmamış adımları sırayla çalıştırır, her adım değiştirdiği kayıt defteri değerini `uwfmgr registry commit`, dosyayı `uwfmgr file commit` ile kalıcı yapar; uygulananlar `%ProgramData%\ELabIstemci\migrations.json`'da (UWF istisnası) tutulur. Adımlar tekrar çalıştırılabilir (idempotent) yazılır ve her biri okulda dondurma açıkken test edilir.
- **Sıcak yapılamayan değişiklik** (sürücü, UWF yapılandırması, servis hesabı, yeniden başlatma isteyen Windows ayarı): paket manifestinde `requires_unfreeze: true` olur. Bu sürümler otomatik dağıtılmaz; kartta "Yeniden başlatma gerekir — Güncelle" çıkar ve aşağıdaki iki yeniden başlatmalı akış **yalnız PC boştayken** (oturum açılmadan veya 10 dk hareketsiz) uygulanır.
- `%ProgramData%\ELabIstemci\` zaten UWF istisnası olduğu için oradaki veri dosyaları commit gerektirmez.

**İki yeniden başlatmalı akış (yalnız `requires_unfreeze` paketleri):**

| Adım | Öğrenci PC | Not |
|---|---|---|
| 1 | Servis durumu `%ProgramData%\ELabIstemci\update.json`'a yazar (`asama=coz`) | Dosya istisna listesinde; yeniden başlatmalarda kaybolmaz |
| 2 | UWF'yi kapatır (sonraki açılış), `Winlogon\Shell`'i geçici olarak `elab-client.exe ui --updating` yapar, yeniden başlatır | Çözükken öğrenci masaüstüne erişemez; elektrik kesintisinde açılış güvenlik ağı `explorer.exe`'yi geri koyar |
| 3 | `update-apply` exe'yi değiştirir, geçiş adımlarını uygular, servisi başlatır | 2 dk içinde doğrulanmazsa geri alma |
| 4 | Shell'i geri koyar, UWF'yi yeniden açar, yeniden başlatır | Başarılı da olsa geri alınsa da **her zaman** |
| 5 | Açılışta kanarya + `hello`; `update.json` silinir. WoL ile açılan PC kapatılır | |

**Güvenlik ağı:** her açılışta servis önce `update.json`'a bakar; 10 dk içinde bitmeyen iş eski sürüme döner, dondurmayı geri açar. Dondurma kapalı PC'lerde (UWF yok veya `freeze off`) commit adımı atlanır.

**Sürüm uyumu:** `hello` SemVer'den ayrı tamsayı **`protocol_version`** taşır. Sunucu kendi ve bir önceki `protocol_version`'daki istemcileri kabul eder; daha eskiler yalnız güncelleme komutunu alabilir. Önce sunucu güncellenir, istemciler arkasından gelir.

**Güvenlik:**
- Paketler GitHub Actions'ta Ed25519 ile imzalanır (`.epkg`, `ed25519-dalek`); özel anahtar yalnız GitHub `release` ortamının Secrets'ında. Açık anahtar derleme anında exe'lere gömülür; anahtarsız (yerel) derleme güncelleme kabul etmez (fail-closed).
- İmza mesajı bileşeni (sunucu/istemci) ve sürümü kapsar: sunucu kurulumu öğrenciye istemci diye gönderilemez. Daha düşük veya aynı sürüm reddedilir (beta → kararlı yükselme dahil SemVer sırası).
- Updater servisi SYSTEM'dir; bu yüzden yalnız gömülü anahtarla doğrulanan paketi, yalnız standart kullanıcının yazamadığı `{app}\guncelleme\` klasöründen ve kurmadan hemen önce yeniden doğrulayarak çalıştırır. Pipe (`\\.\pipe\ELabGuncelleyici`, SDDL: SYSTEM/Yöneticiler tam, etkileşimli kullanıcı yalnız oku-yaz, uzak istemci reddi) yalnız sabit JSON komutlarını kabul eder (`status`, `check`, `install`, `set_channel stable|beta`); dosya yolu, URL veya parametre almaz. "Şimdi kontrol et" dakikada bire sınırlıdır (GitHub'ın kimliksiz 60 istek/saat sınırı okulun NAT'ı arkasındaki tüm PC'lerce paylaşılır).
- WinHTTP yalnız `api.github.com` ve `github.com`'a https ile gider; https→http yönlendirmesi reddedilir, yanıt boyutu sınırlıdır. İndirilen içeriğe kaynağı yüzünden güvenilmez; imza her şeydir.
- `relaunch` yardımcısı yalnız mutlak yollu `ELab.exe`'yi açar; sürüm argümanı yol karakteri taşıyamaz.
- Öğrenci PC'de commit edilen dosya yolları sabittir; sunucudan yol alınmaz.
- GitHub hesabı ele geçirilirse: 2FA zorunlu, `main` korumalı, imzalama işi korumalı `release` ortamında elle onayla çalışır. Anahtar sızarsa yeni anahtarlı sürüm elle dağıtılır.
- Güncelleme audit'e yazılır; MCP'nin güncelleme yetkisi yoktur.

**Geçiş notu:** 2026-12-20'den önce okullara kurulan sürümler yerel derlemedir ve gömülü anahtar taşımaz; GitHub'dan çıkan ilk sürüm her PC'ye bir kez elle (`ELab-Setup.exe`) kurulur, sonrası otomatiktir.

---

## 9. elabctl ve yapay zekâ ajanları

Sunucuyu dışarıdan yönetmenin iki yolu var; ikisi de aynı REST API'yi kullanır.

### 9.1 CLI

```
elabctl hosts      [--room R] [--json]
elabctl lock       [--all|--room R|--host id,..] [--text T] [--dry-run] [--json]
elabctl unlock     [hedef] [--dry-run] [--json]
elabctl message    --text T [--timeout SN] [hedef] [--dry-run] [--json]   # metindeki http(s) bağlantısı tıklanabilir
elabctl layout     export|import dosya.json         # (yapılmadı) oda düzenini yedekle / geri yükle
elabctl screenshot --host id [-o out.jpg] [--json]  # (yapılmadı; REST'te var)
elabctl power      shutdown|reboot [hedef] [--dry-run] [--json]   # anında, geri sayım yok (logoff yapılmadı)
elabctl wake       [hedef] [--wait] [--json]        # Wake-on-LAN; --wait: bağlanana kadar bekler (en çok 5 dk)
elabctl bench      lock|thumb|screenshot [hedef] [--json]
elabctl revoke     --host id                        # (yapılmadı; REST'te var)
elabctl uninstall  --host id [--restore] [--dry-run] # (yapılmadı) istemciyi uzaktan kaldır (onaylı)
elabctl uninstall-code --host id                    # (yapılmadı; arayüzde ve REST'te var) PC başında kaldırma için tek kullanımlık kod (10 dk)
elabctl info       # sürüm, lab adı, CA özeti
elabctl enroll     on|off [--json]                  # kayıt modu; açıkken 6 haneli kodu gösterir (2 saatte kendiliğinden kapanır)
elabctl backup     export dosya.lkb | import dosya.lkb   # (yapılmadı; arayüzde ve REST'te var) sunucu yedeği (parola sorar; MCP'ye kapalı)
elabctl update     status [--json]                  # kurulu / GitHub'daki son sürüm, kanal, hazır paket, öğrenci sürüm dağılımı
elabctl update     check                            # GitHub'ı şimdi yokla (güncelleyici servisi indirir ve doğrular)
elabctl update     restart                          # hazır sürümü kur ve ELab'ı yeniden aç (üst bardaki düğmeyle aynı)
elabctl update     channel stable|beta              # güncelleme kanalı (Kararlı / Test)
elabctl update     clients [hedef] [--dry-run] [--json]   # eski sürümdeki PC'leri şimdi güncelle (normalde kendiliğinden)
elabctl update     cancel                           # açık istemci güncelleme işini iptal et
elabctl mcp        # MCP sunucusu (stdio)

# Aşama 2 (dondurma ve öğrenci klasörü)
elabctl freeze     setup [hedef] [--dondur D:,E:] [--acik F:] [--folder-size 1GB|2GB] [--dry-run]   # birimleri tarar; güç/VSS/sayfa dosyası → LabVeri, sabit VHDX (O:, yalnız kurulumda boyutlanır), UWF (tek sefer); C: her zaman; her ek birim --dondur veya --acik ile açıkça yazılmalı, yazılmayan varsa reddedilir (çıkış 2) ve birimler listelenir; USB atlanır
elabctl freeze     volumes [hedef] [--dondur …] [--acik …] [--dry-run]       # ek birim korumasını sonradan değiştir (sonraki açılışta; C: hariç)
elabctl freeze     status [hedef] [--json]
elabctl alerts     [--json]                         # açık uyarılar (ör. izinsiz kapatılan dondurma); çözülene kadar listede kalır
elabctl freeze     on|off [hedef] [--reboot] [--dry-run] [--json]
elabctl freeze     servicing [hedef]                # (yapılmadı) bakım modu: Windows Update, sonra otomatik dondurma
elabctl freeze     commit --path P|--reg K [hedef]  # tek dosyayı / kayıt defteri değerini kalıcı yaz
elabctl freeze     exclude --add|--remove --path P [hedef]
elabctl freeze     teardown [hedef] [--dry-run]     # freeze setup'ı tamamen geri al: LabVeri, VHDX, güç/Windows ayarları, UWF özelliği (onaylı)
elabctl folder     status [hedef] [--json]          # öğrenci klasörü (O:) doluluğu
elabctl folder     clear [hedef] [--dry-run]        # içeriği siler (onaylı)

# Aşama 1b (ekran aktarımı, §13 "Ekran aktarımı")
elabctl show       start [hedef] [--dry-run]          # öğretmenin ana ekranını göster (ekran/pencere seçimi yalnız arayüzde)
elabctl show       student --host id [hedef]          # (yapılmadı; arayüzde var) bir öğrencinin ekranını sınıfa göster
elabctl show       stop
elabctl show       status [--json]                    # yayın açık mı (yöntem, alıcılar, kayıp oranı, bant yapılmadı)
elabctl view       --host id                          # (yapılmadı) canlı izleme penceresi; izleme ve kontrol yalnız öğretmen arayüzünden

# Aşama 3 (kısıtlamalar, §13 "Aşama 3 — Kısıtlamalar")
elabctl usb        block|unblock [hedef] [--dry-run]           # USB depolama engeli aç/kapat (kalıcı, her açılışta uygulanır)
elabctl usb        allow [hedef] --for 30m|ders [--dry-run]     # (yapılmadı) geçici izin (öğretmenin kendi USB'si)
elabctl usb        status [hedef] [--json]
elabctl internet   off|on [hedef] [--dry-run]                  # off: yalnız dış ağ (WAN) kapanır, yerel ağ açık; on: engeli kaldırır
elabctl internet   status [hedef] [--json]
elabctl sites      list [--json]                              # öğretmenin engelli site listesi
elabctl sites      add|remove ALAN...                         # listeyi düzenle
elabctl sites      import|export DOSYA.txt
elabctl sites      on|off [hedef] [--dry-run]                 # site engelini uygula / kaldır
elabctl sites      status [hedef] [--json]                    # PC başına uygulanan liste sürümü
elabctl sites      check [hedef]                              # hosts bölümünü listeyle karşılaştır (isteğe bağlı)

# Aşama 4 (dosya gönderme ve toplama, §13 "Aşama 4 — Dosya gönderme ve toplama")
elabctl files      send DOSYA... --to "Masaüstü\Sınav" [hedef] [--dry-run]   # aynı adlı dosyanın üzerine yazar (seçim yalnız arayüzde)
elabctl files      collect --from "Masaüstü\Sınav" [--pattern "*.docx"] [--name-by pc|klasor] [--out DİZİN] [--save-warning] [--lock-after] [hedef] [--dry-run]
elabctl files      jobs [--json]                              # audit'teki son dosya işleri; toplamanın sonucu: collect-status İŞ
elabctl files      ls --host id YOL [--json]                  # (yapılmadı; arayüzde var) tek PC: klasör içeriği
elabctl files      get --host id UZAK_YOL YEREL_YOL           # (yapılmadı; arayüzde var) tek PC: öğrenciden al
elabctl files      put --host id YEREL_YOL UZAK_YOL           # (yapılmadı; arayüzde var) tek PC: öğrenciye gönder
```

**Ajana hazırlık kuralları:**
- Her komutun `--json` çıktısı sabit bir şemaya sahip; insan çıktısı ile karışmaz.
- Komutlar idempotent; tekrar çalıştırmak zarar vermez.
- Hedef verilmezse reddedilir; "tümü" yalnız açık `--all` ile.
- Toplu ve tehlikeli işlemlerde `--dry-run` hangi PC'lere ne yapılacağını listeler.
- Çıkış kodları: `0` başarılı, `1` hata, `2` kullanım hatası, `3` kısmi başarısızlık, `4` öğretmen onayı reddedildi / zaman aşımı.
- `--help` çıktısı örnek içerir; bir ajanın belge okumadan kullanabileceği açıklıkta.
- Her istek `X-Lab-Actor` başlığı gönderir → audit'e yazılır.
- Token sırası: `--token` → `LAB_TOKEN` → `%ProgramData%\ELab\admin.token`.

### 9.2 MCP (`elabctl mcp`)
- stdio taşıması, kendi küçük JSON-RPC katmanımız (`crates/elabctl/src/mcp.rs`; resmî SDK `rmcp` kullanılmadı); Claude Code, Codex vb. bir MCP sunucusu olarak ekler.
- Araçlar: `list_hosts`, `lock`, `unlock`, `message`, `wake`, `power`, `bench`, (1b) `show_start` / `show_stop` (öğretmen penceresinde onay zorunlu: öğretmenin ekranında kişisel bilgi olabilir; canlı izleme ve uzaktan kontrol MCP'de yok), (Aşama 2) `freeze_status`, `freeze_set`, `folder_status`, `list_alerts`, (Aşama 3) `usb_set`, `internet_set`, `sites_set` (yalnız aç/kapat; liste düzenleme MCP'ye kapalı), `sites_list`. Aşama 4 dosya gönderme/toplama MCP'de yoktur (2026-12-15). `screenshot` yalnız ayarlardan açılırsa (§5.10).
- `mcp.token` ile çalışır; `revoke`, `uninstall` / kaldırma kodu, kayıt modu, `folder clear`, `freeze teardown` ve güncelleme yetkisi yok.
- `power`, `freeze_set`, `show_start`, kısıtlama kaldıran işlemler (`unlock`, internet/USB açma, site engelini kaldırma) ve 3'ten fazla PC'yi etkileyen işlemler öğretmen penceresinde onay bekler (§8). PC sayısı işlem türü başına son 10 dakikada toplanır; sınıf küçük parçalara bölünerek onay atlanamaz. Onay şeridi mesaj metnini ve seçenekleri gösterir, en eski isteği önce getirir.
- Audit'te `actor=mcp`.

### 9.3 REST API

| Yöntem | Yol | Açıklama |
|---|---|---|
| GET | `/api/info` | sürüm, lab adı, CA özeti |
| GET / POST / DELETE | `/api/enroll` | kayıt modu durumu ve kodu / aç / kapat (MCP'ye kapalı) |
| POST | `/api/hosts/{id}/uninstall` | `{restore, dry_run}`; uzaktan kaldırma (MCP'ye kapalı) |
| POST | `/api/hosts/{id}/uninstall-code` | PC başında kaldırma için tek kullanımlık kod (10 dk) |
| POST | `/api/backup/export` / `/api/backup/import` | şifreli sunucu yedeği (parola gövdede; MCP'ye kapalı) |
| GET | `/api/hosts?room=` | kayıtlı + çevrimiçi makineler (MAC, son IP, RAM/CPU, dondurma ve klasör durumu dahil) |
| GET | `/api/hosts/{id}/thumb` | son küçük resim (yoksa 204) |
| GET | `/api/hosts/{id}/screenshot` | tam boyut anlık görüntü (audit'li) |
| POST | `/api/actions` | `{action, text, timeout_s, targets:{all,room,ids}, dry_run}`; `action`: `lock`, `unlock`, `message`, `shutdown`, `reboot`, `logoff`, `wake` |
| POST | `/api/actions` | `action: "bench"`, `params.op`: `lock` / `thumb` / `screenshot` → gecikme ölçümü (§7 "Ölçüm") |
| GET | `/api/update` | mevcut / en son sürüm, sürüm notları, istemci sürümleri (`needs_update`: bu ELab'ın sürümüne geçecek PC) |
| POST | `/api/update/check` | GitHub'ı şimdi yokla |
| POST | `/api/update/restart` | hazır sürümü kur, ELab'ı yeniden aç |
| PUT | `/api/update/channel` | `{channel: "stable"\|"beta"}` |
| POST | `/api/update/clients` | `{targets, dry_run}`; eski ya da test sürümündeki PC'leri şimdi bu sürüme geçirir (paket yalnız GitHub'dan indirilmiş ve doğrulanmış olandır; dosya yolu kabul edilmez) |
| DELETE | `/api/update/clients` | açık güncelleme işini iptal et |
| GET / PUT | `/api/layout` | oda düzeni (kart konumları) |
| GET | `/api/approvals/{id}` | MCP onay isteğinin durumu (bekliyor / onaylandı / reddedildi) |
| DELETE | `/api/hosts/{id}` | istemciyi iptal et (revoke) |
| GET | `/api/alerts` (2) | açık uyarılar: PC, tür (`freeze_disabled`, `canary_fail`, `client_stopped`, (3) `usb_tamper`, `internet_tamper`), ilk tespit zamanı, korumasız açılış sayısı |
| GET / POST / DELETE | `/api/show` (1b) | yayın durumu (yöntem, alıcılar, kayıp, bant) / başlat (`source`: `teacher` + `monitor`/`window` veya `student` + `host`, `low_bandwidth`) / durdur. **Kodda:** REST yalnız ana ekranı başlatır; pencere/ekran seçimi arayüzdedir, `low_bandwidth` uygulanmadı. MCP'den gelirse onay bekler |
| GET | `/api/hosts/{id}/freeze` (2) | UWF mevcut mu, şimdiki / sonraki açılış, overlay, istisnalar, kanarya sonucu |
| POST | `/api/actions` (2) | `action`: `freeze_setup` (`folder_size_mb` opsiyonel, varsayılan 1024; `volumes`: `{"D:": true, "E:": false}`, eksik ek birim varsa reddedilir ve birim listesi döner; `C:` kabul edilmez), `freeze_on`, `freeze_off`, `freeze_servicing`, `freeze_commit`, `freeze_exclude`, `freeze_volumes`, `freeze_teardown` (MCP'ye kapalı), `folder_clear` |
| POST | `/api/actions` (3) | `action`: `usb_block`, `usb_unblock`, `usb_allow` (`for`: `30m` / `ders`), `internet_off`, `internet_on`, `sites_on`, `sites_off`, `sites_check` |
| GET / PUT | `/api/sites` (3) | engelli site listesi ve sürümü; PUT tüm listeyi değiştirir, her girdi alan adı biçiminde doğrulanır (MCP'ye kapalı) ve site engeli açık PC'lere hemen gönderilir; yanıtta `dispatched`, `offline`, `failed` |
| GET | `/api/hosts/{id}/restrict` (3) | USB engeli, geçici izin bitişi, internet kapalı mı, bulunan okul proxy'si, site engeli ve uygulanan liste sürümü |
| POST | `/api/files/send`, `/api/files/collect` (4) | `{paths, to/from, pattern, name_by, options, targets, dry_run}`; sistem klasörü hedefi reddedilir (MCP'ye kapalı) |
| GET / DELETE | `/api/files/jobs/{id}` (4) | iş durumu ve PC başına sonuç / iptal |
| GET / POST | `/api/hosts/{id}/files` (4) | tek PC: listele / al / gönder / klasör işlemleri (MCP'ye kapalı) |

---

## 10. Kurulum ve dağıtım (her okulda öğretmen kurar)

Kurulumu yapan, başka bir okulun BT öğretmenidir; komut satırı bilgisi, ağ ayarı veya ad bilgisi gerektirmez.

- **Tek kurulum dosyası, ek dosya yok (2026-12-15 kararı):** her PC'ye aynı `ELab-Setup.exe` kurulur (GitHub'dan indirilir veya USB'de taşınır). Kurulum paketi, `kurulum.json`, `kur.bat` **yoktur**. Kurulumun ilk ekranı:
  ```
  Bu bilgisayar:  ( ) Öğretmen bilgisayarı    ( ) Öğrenci bilgisayarı
  ```
  - **Öğretmen** seçilirse `ELab.exe` + `elabctl.exe` kurulur; ilk açılışta ana ekran (aşağıda) **laboratuvar adını** sorar, ad kaydedilince **6 haneli kayıt kodunu** gösterir.
  - **Öğrenci** seçilirse yalnız `elab-client.exe` kurulur ve iki şey sorulur:
    1. **Laboratuvar:** kurulum ağda kayıt modu açık öğretmen PC'lerini bulup listeler: "BT Lab 1 (ÖĞRETMEN-PC1)", "BT Lab 2 (ÖĞRETMEN-PC2)". Tek laboratuvar bulunursa hazır seçili gelir. Hiç bulunamazsa "Öğretmen uygulaması açık ve Kayıt modu açık mı?" der, "Yeniden ara" düğmesi verir.
    2. **Kayıt kodu:** öğretmen ekranındaki 6 haneli kod.
    "Kur" → kayıt + PC hazırlığı (hesap, otomatik oturum, WoL denetimi; aşağıda) yapılır, sonunda tek ekran rapor gösterilir. PC öğretmen ızgarasında anında görünür.
  - **Neden lab adının yanında kod da var:** lab adı ağda herkesin görebildiği bir bilgidir. Yalnız adla kayıt olsaydı, yönetici hesaplı bir öğrenci kendi PC'sinde "BT Lab 1" adıyla sahte bir öğretmen sunucusu açıp yeni kurulan PC'leri ele geçirebilirdi. Kod yalnız öğretmen ekranında durur; hiçbir dosyaya yazılmaz. Yanlış laboratuvar seçilirse kod tutmaz ("Kod yanlış"), yani yanlış lab'a kurmak mümkün değildir.
  - **Kod nasıl çalışır:** öğrenci kurulumu öğretmen PC'ye `7443/tcp` üzerinden TLS 1.3 ALPN `elab-enroll` ile bağlanır ve **SPAKE2** (RustCrypto `spake2`, sunucunun TLS sertifika SPKI özetine channel-bound) ile kodu ağdan **göndermeden** karşılıklı doğrular; ağı dinleyen biri kodu öğrenemez, MITM/sahte sunucu el sıkışmayı geçemez. Bu güvenli kanaldan istemci CA sertifikasını alıp özetini **sabitler**, kendi anahtarını üretip CSR gönderir. Sonraki tüm bağlantılar ALPN `elab-v1` üzerinden zorunlu mTLS'dir; kod bir daha kullanılmaz.
  - **Kodun ömrü:** kayıt modu açıkken aynı kod tüm PC'lerde kullanılır (15 PC tek kodla kurulur). Kayıt modu kapatılınca veya 2 saat sonra kod geçersizleşir. Toplam 5 yanlış denemede kod kendiliğinden değişir ve öğretmen ekranında "5 yanlış kod denemesi (PC-xx)" uyarısı çıkar; 6 haneli kod çevrimiçi tahminle bulunamaz.
  - **Sessiz kurulum (isteğe bağlı):** `ELab-Setup.exe /ogrenci /lab="BT Lab 1" /kod=482917` — aynı adımlar, soru sormadan; rapor `C:\ProgramData\ELabIstemci\kurulum.log`'a yazılır.
  - Öğrenci programı kurulu bir PC'de "Öğretmen" seçilirse (veya tersi) kurulum durur ve önce kaldırmayı ister.
- **Öğretmen PC:** `ELab-Setup.exe` (Inno Setup, "Öğretmen bilgisayarı") → `ELab.exe` + `elabctl.exe`, firewall kuralları, kısayol, `elabctl`'ı PATH'e ekleme. İlk açılış (hedef aşağıda):
  - **Durum (2026-12-23):** ayrı bir sihirbaz yok. Hiç PC'si olmayan yeni kurulumda ana ekrandaki kart laboratuvar adını sorar; ad kaydedilince kayıt modu açılır, kod ve öğrenci kurulumunun adımları görünür. **Henüz yok:** ağ arayüzü seçimi, ağda aynı adın denetimi, acil durum parolasının zorunlu sorulması (Ayarlar → Güvenlik'ten belirlenir) ve öğrenci kurulumunda laboratuvar listesi (ad yazılır ya da boş bırakılır).
  1. Ağ arayüzünü seçtirir (birden çok kart varsa), laboratuvar adını sorar (ör. "BT Lab 1"). Ağda aynı adla başka bir ELab sunucusu yanıt verirse adı kabul etmez ("Bu ad ağda kullanılıyor").
  2. CA ve anahtarları üretir, kayıt modunu açar, kayıt kodunu büyük puntoyla gösterir.
  2a. **Acil durum parolasını** sordurur (zorunlu, en az 10 karakter, iki kez) ve kısayolu gösterir (varsayılan Ctrl + Shift + F7). Parola bir yere not edilmesi için uyarılır: unutulursa öğretmen uygulamasından yenisi belirlenir; ama parola unutulmuş **ve** öğretmen PC'si de bozuksa öğrenci PC'de panel açılamaz (o durumda PC yeniden başlatılır; "bağlantı kopunca kilidi aç" açıksa kilit 60 sn sonra zaten açılır).
  3. "Şimdi öğrenci PC'lere aynı `ELab-Setup.exe`'yi kurun, 'Öğrenci bilgisayarı' ve '<lab adı>' seçip bu kodu girin" yönergesini gösterir. Dosya üretmez.
- **BIOS/UEFI:** pilot okulda WoL zaten çalıştığı için hazır. Diğer okullar için README'de kontrol listesi: "Wake-on-LAN / Power On by PCI-E" açık, "ErP/EuP" kapalı.
- **Öğrenci PC, Windows hazırlığı (Aşama 2'den önce, bir kez):**
  - Pro → **Education** yükseltmesi: Ayarlar → Etkinleştirme → ürün anahtarını değiştir (okulun Education anahtarı). Yeniden kurulum gerekmez. Education anahtarı olmayan okulda dondurma olmaz; ELab'ün diğer özellikleri çalışır.
  - Desteklenen sürümler: **Windows 11 (24H2, 25H2, 26H2+)** ve **Windows 10 22H2** (önerilen: Windows 11 Education 26H2). Eski/desteklenmeyen derlemelerde kurulum durur; Windows 11 24H2 ve 25H2 reddedilmez. Sıra: Windows güncelle → Education anahtarı → `freeze setup`.
  - Pilot okulda etkinleştirme **MAK** (kalıcı; sorun yok). Diğer okullar için: MAK veya dijital lisans önerilir. **KMS ise dikkat:** UWF yıl boyu açık kaldığında 180 günlük KMS yenilemesi her açılışta geri alınır ve dönem ortasında Windows etkinleştirmesi düşebilir. Uygulama lisansı denetlemez; bu bilgi README'de not olarak yer alır, KMS kullanan okul kendi önlemini alır.
- **Öğrenci PC, istemci kurulumu (MVP):** `ELab-Setup.exe` → "Öğrenci bilgisayarı" → laboratuvar + kayıt kodu (yukarıda). Kurulum yönetici izni ister (UAC). Arka planda kurulum şunu çalıştırır (elle yazılmaz):
  ```
  elab-client.exe install --lab "BT Lab 1" --code 482917 --prepare
  ```
  `install`:
  - Exe'yi `C:\Program Files\ELab\` altına kopyalar, servisi kaydeder (otomatik başlatma, kurtarma: yeniden başlat), kaydı yapar.
  - Makine adı ne olursa olsun kabul edilir; sunucuda kart adı olarak gösterilir, öğretmen arayüzden takma ad verebilir (ör. "Sıra 3 - PC 2").

  `--prepare` ek olarak:
  - **Öğrenci hesabı — yeni hesap açılmaz** (2026-12-15 kararı). PC'de zaten kullanılan hesap kullanılır:
    1. Otomatik oturum açan hesap varsa (Winlogon `DefaultUserName`) o;
    2. yoksa kurulum anında ekranda açık olan oturumun hesabı (`WTSGetActiveConsoleSessionId`);
    3. ikisi de yoksa kurulum durur ve "PC'de öğrencilerin kullandığı hesapla oturum açıp tekrar çalıştırın" der.
    Hesap SID'iyle `client.json`'a yazılır; adı sunucu kartında gösterilir. Öğrenciler oturum açmaz.
  - **Oturum açma:** PC'de tek parolasız yerel hesap zaten şifresiz açılıyorsa kayıt defterine dokunulmaz. Birden çok hesap yüzünden oturum açma ekranında kalınıyorsa kurulum raporlar (parola kayıt defterine düz metin yazılmaz).
  - **Hesap türüne dokunulmaz** (2026-12-15 kararı): hesap yöneticiyse yönetici, standartsa standart kalır. Başka hiçbir hesabın parolasına, grubuna veya görünürlüğüne dokunulmaz. Gerekçe: dondurma açıkken öğrencinin yaptığı değişiklikler yeniden başlatınca silinir. Kalan riskler §5 A01'de.
  - WoL ayarlarını yalnız **denetler** (NIC "Wake on Magic Packet", `powercfg /devicequery wake_armed`, Hızlı Başlatma); çalışan mevcut ayarlara dokunmaz. Eksik bulursa raporlar; `--fix-wol` verilirse düzeltir.
  - Disk düzenine ve UWF'ye **dokunmaz**.
  - Her adımı raporlar; `--dry-run` ile yalnız ne yapacağını gösterir.
- **Sertifika nasıl dağıtılır (özet):**
  1. GitHub'daki kurulum dosyası **herkes için aynıdır**; içinde hiçbir okul, laboratuvar veya sertifika bilgisi yoktur.
  2. Öğretmen PC'de ilk açılışta sunucu **kendi laboratuvarına özel CA'yı** (sertifika yetkilisi) üretir. Her laboratuvarın CA'sı farklıdır; özel anahtarı öğretmen PC'den çıkmaz.
  3. Öğrenci kurulumu lab adıyla öğretmen PC'yi bulur, kayıt koduyla (SPAKE2) karşılıklı doğrulanır ve bu kanaldan CA sertifikasını alıp özetini sabitler.
  4. Öğrenci PC kendi anahtar çiftini **o PC'de** üretir, imza isteği (CSR) gönderir; sunucu o PC'ye özel sertifikayı imzalar. Öğrenci PC'nin özel anahtarı da o PC'den çıkmaz.
  5. Kayıt yalnız öğretmen "Kayıt modu"nu açıkken kabul edilir; kurulum bitince kapatılır.
- **Aynı okulda birden fazla laboratuvar (2026-12-15):**
  - Her laboratuvarın kendi öğretmen PC'si olur; aynı kurulum dosyası her birine ayrı kurulur, sihirbazda farklı ad verilir ("BT Lab 1", "BT Lab 2"); aynı ad ikinci kez kabul edilmez. Her biri kendi CA'sını ve kendi kayıt kodunu üretir. Öğrenci kurulumu iki laboratuvarı da listeler; hangisi seçilirse onun öğretmen ekranındaki kod girilir.
  - Hepsi aynı ağda olabilir: keşif sorgusu istemcinin CA özetini taşır ve **yalnız özeti eşleşen sunucu cevap verir**; diğer laboratuvarın sunucusu sessiz kalır. Yanlış sunucuya bağlanmak zaten mümkün değildir (mTLS + CA özeti).
  - Lab 2'deki PC'de yanlışlıkla "BT Lab 1" seçilirse Lab 2'nin kodu tutmaz, kurulum "Kod yanlış" der; yanlış laboratuvara kayıt olmaz.
  - **PC'yi başka laboratuvara taşıma:** eski öğretmen uygulamasından "Kaldır" → setup'ı yeniden çalıştır, yeni laboratuvarı seç + onun kodu (veya acil durum panelinden "Yeni sunucuya bağla" → lab + kod). PC yeni CA'ya kaydolur, eskisinin listesinden düşer.
  - Bir öğretmen PC'si birden fazla laboratuvarı yönetmez (MVP'de); gerekirse 1b'de "oda" filtresiyle tek sunucuda birden fazla oda değerlendirilir.
- **Sunucu yedeği ve taşıma (öğretmen PC bozulursa):**
  - Sihirbazın son adımı ve Ayarlar → "Yedek al": CA, sunucu anahtarı, kayıtlı PC listesi, oda düzeni, ayarlar, ve engelli site listesi (3) tek dosyaya yazılır (toplanan öğrenci dosyaları yedeğe girmez): `ELab-Yedek-<lab>.lkb`. Dosya öğretmenin belirlediği parolayla şifrelenir (Argon2id ile anahtar türetme + XChaCha20-Poly1305); USB'de veya okulun güvenli yerinde saklanır.
  - Yeni öğretmen PC'ye ELab kurulup ilk açılışta "Yedekten geri yükle" seçilirse aynı CA ile ayağa kalkar; **öğrenci PC'lere gitmeye gerek kalmaz**, hepsi keşifle yeni PC'yi bulup bağlanır (öğretmen PC'nin IP'si ve adı değişse bile).
  - Yedek yoksa: yeni sunucu yeni CA üretir; her öğrenci PC'de acil durum panelinden "Yeni sunucuya bağla" → laboratuvarı seç + yeni kayıt kodu gerekir (dosya gerekmez).
  - Yedek dosyası CA'nın özel anahtarını içerdiği için **parolası güçlü olmalı** (sihirbaz en az 12 karakter ister); dosyayı ve parolayı ele geçiren biri sahte öğretmen sunucusu kurabilir. Yedek alma ve geri yükleme audit'e yazılır; MCP'ye kapalıdır.
- **Aşama 2 hazırlığı (uzaktan):** `elabctl freeze setup --all` ile sunucudan yapılır (§13); PC başına gitmek gerekmez. Öncesinde yedek alınır.
- Tek USB'deki aynı `ELab-Setup.exe` ile tüm PC'ler sırayla kurulur; kurulan PC sunucu ızgarasında anında görünür. Bitince öğretmen kayıt modunu kapatır (unutulursa 2 saatte kendiliğinden kapanır). MSI 1b'de (okullar domain'de olmadığı için GPO ile dağıtım planlanmaz).
- **Kaldırma:** öğretmen uygulamasında karttan "Kaldır" → sunucu komutla kaldırır (önerilen yol). PC başında kaldırmak gerekirse öğretmen uygulaması o PC için tek kullanımlık kod verir; Windows "Uygulamalar" listesinden kaldırma bu kodu sorar (arka planda `elab-client.exe uninstall --code <kod> [--restore]`). Öğretmen PC erişilemiyorsa acil durum panelinden (parola) kaldırılır. Kodsuz kaldırma reddedilir (§6 "Öğrenci tarafında ayar yok"). `--restore` otomatik oturum değişikliğini geri alır. Dondurma kuruluysa (`freeze setup` yapılmışsa) kaldırma önce `freeze teardown` ister (§13); yoksa PC ELab'süz donuk kalırdı. **Kaldırma her durumda (dondurma olsun olmasın, sunucudan, kodla veya acil durum panelinden) Aşama 3 kısıtlamalarını geri alır:** ELab'ün WFP sağlayıcı ve alt katmanı (`restrict-state.json` eksik/bozuk olsa bile) **sabit GUID** ile silinir (yoksa kalıcı kurallar yüzünden internet kapalı kalırdı), USB ilkesi kaldırılır ve `USBSTOR`/`UASPStor` başlangıç türleri `restrict-state.json`'daki eski değerlerine döner, devre dışı bırakılan aygıtlar etkinleştirilir, `hosts` dosyası `hosts.orijinal` içeriğine döner, 1b'nin `7445/udp` güvenlik duvarı kuralı silinir. Dondurma açıksa bu geri almalar `teardown`'un çözülmüş adımında yapılır ki kalıcı olsun.

---

## 11. Uygulama sırası

**Aşama 0 (okulda + geliştirme PC'sinde Rune spike, kodlamadan önce)**
0. Okulda `netcheck` + ağ, WoL ve donanım envanteri (isteğe bağlı 1–2 PC'de Veyon karşılaştırması)
0a. Geliştirme PC'sinde **Rune Windows spike (~1 gün):** sabit `dev` rev + `[patch.crates-io]` iskeleti, `rune_kit::shell` + `tray/` pencere gizleme/tepside yaşama, `rune-image` 15 küçük resim güncelleme testi, DX12 vs `CpuPainter` RAM ölçümü ve `rune-headless` PNG/a11y çıktısı doğrulaması

**Aşama 1a (MVP)**
1. `proto`, `pki` (+ birim testleri, çerçeve ayrıştırıcı için fuzz); keşif paketi, ALPN `elab-enroll` channel-bound SPAKE2 kaydı
2. `server-core`: hub, öncelikli kuyruk, store, audit, REST, WoL gönderici, onay kuyruğu, kayıt modu/kodu, kalıcı uyarılar, şifreli yedek
3. `client` servis: bağlantı döngüsü, PID doğrulamalı IPC, güç, WoL aktarma, yardımcı süreç gözetimi
4. `client` provision: kurulum, mevcut öğrenci hesabını bulma, `LimitBlankPasswordUse` denetimi, WoL denetimi, kaldırma/geri alma
5. `client` ui (oturum kullanıcısı jetonuyla): yakalama hattı, kilit penceresi (kilit işareti) + klavye kancası, süreli mesaj, gösterge, ön plan izleme, "Güncelleniyor" ekranı, acil durum paneli (kısayol + UI; Argon2id doğrulama ve ayrıcalıklı işler serviste)
6. `elabctl` + `elabctl mcp` + `bench`
6a. `update` crate + sunucu güncelleyici + istemci güncelleme (`update.json` adımları, geçici `Winlogon\Shell` koruması, UWF kapat/aç, geri alma, WoL ile açılanları kapatma) + `release.yml` imzalama
7. `server-ui`: Rune (`rune` + `rune-kit` + dahili `tray/` + `rune-notify`) profesyonel kabuk (`SplitView`/`Sidebar`/`Toolbar`), gruplanmış komut menüleri, ızgara/oda düzeni/liste görünümleri, sağ ayrıntı paneli, bağlam menüsü, onay pencereleri, güncelleme şeridi, sihirbaz + `rune-headless` görsel/öğe ağacı testleri
8. Okulda uçtan uca deneme, 3 PC → 15 PC pilot, performans ölçümü
9. README, `build.ps1`, tek yükleyici `ELab-Setup.exe` (Öğretmen / Öğrenci seçimi, lab listesi + kod ekranı, sessiz kurulum parametreleri)

**Aşama 2 (dondurma)**
10. Education geçişi (okulda, elle)
11. `client` freeze (UWF/WMI, kanarya, güç ayarları ve diske yazan Windows işleri, bakım modu, `teardown`) + folder (LabVeri, VHDX, `O:`)
12. **Tek PC'de iki hafta UWF pilotu** (§13 "Pilot ve kabul") → sorun yoksa 15 PC
13. Sunucu arayüzü dondurma görünümü; ikinci bir okulda (farklı adlar, Windows 10) öğretmenin kendi başına kurulum denemesi

**Aşama 1b (ekran aktarımı ve diğer 1b özellikleri)**
14. `stream` crate: paket biçimi, karo/imleç mesajları, AES-GCM, RaptorQ FEC, pacing (+ birim testleri, fuzz)
15. `client/src/screen/`: DXGI yakalama, karo sınıflandırma, kopyasız NV12 → Media Foundation H.264, çözme ve gösterim penceresi, `SendInput`
16. Sunucu: yayın oturumu, çok noktaya yayın / tek tek yedek seçimi, öğrenci ekranını yeniden kodlamadan aktarma; arayüzde "Yayın" menüsü, izle/kontrol; `elabctl show|view`, REST `/api/show`, MCP `show_start/stop`
17. Güncelleme akışına güvenlik duvarı kuralı adımı; okulda §13 "Ekran aktarımı → Pilot" ve §7 hedefleri
18. MSI, Authenticode, diğer 1b özellikleri

**Aşama 3 (kısıtlamalar)**
19. `client/src/restrict/`: `restrict-state.json`, USB (ilke + sürücü + aygıt bildirimi), internet (WFP), hosts (özgün kopya, baştan yazma, commit); kaldırma/teardown geri almaları
20. Sunucu: anahtarlar, "Engelli siteler" sayfası, kart simgeleri, uyarılar; `elabctl usb|internet|sites`, REST, MCP
21. Okulda Aşama 3 pilotları (USB, internet, site) ve kaldırma sonrası internetin/USB'nin açık kaldığının denetimi

**Aşama 4 (dosya gönderme ve toplama)**
22. `proto`: `fx_*` mesajları, ad ve yol denetimi (+ fuzz); `client/src/files/`: yol kısaltmaları, yönlendirme denetimi, gönder/topla/listele (yardımcı ve servis yolları)
23. Sunucu: son gönderim bilgisi, iş kuyruğu, sistem klasörü reddi, istenmemiş verinin reddi, `Zone.Identifier` ADS ile MOTW yazma, `_liste.csv`; arayüz (tek pencereli dosya yöneticisi, uyarılar); `elabctl files`, REST
24. Okulda Aşama 4 dosya pilotu (§13)

---

## 12. Doğrulama planı

**Geliştirme PC'sinde (derleme, birim testi ve öğretmen tarafı denemeleri; sınırlar: baştaki "Test kuralı"):**
1. **Birim ve headless UI testleri:** `pki` (CSR imzalama, yanlış CA özeti reddi, iptal edilmiş seri reddi, SPAKE2: doğru kodla eşleşme / yanlış kodla başarısızlık / 5 yanlışta kod yenileme, Argon2id acil parola doğrulama, yedek dosyası şifreleme ve yanlış parolada açılmama), `proto` (çerçeve boyutu aşımı, bozuk çerçeve, parçalama/birleştirme), `server-core` (hedef çözümleme, idempotent lock, öncelik sırası, sihirli paket biçimi, onay zaman aşımı), `server-ui` (`rune-headless` ile ana ızgara, alarm şeridi, onay pencereleri ve etkileşimlerin PNG + öğe ağacı doğrulaması; Rune `rev` tutarlılığı `ci.yml` adımında denetlenir).
2. **Fuzz:** `cargo fuzz` ile çerçeve ve üst bilgi ayrıştırıcısı.
2a. **Sonraki aşamaların birim testleri (geliştirme PC'sinde, yalnız `cargo test` / `cargo fuzz`; sistemde hiçbir şey değiştirilmez):**
   - **1b `stream`:** doğrulanmayan (AES-GCM etiketi bozuk) paketin ayrıştırılmadan atılması; ekran dışına taşan karo koordinatı ve boyutu; zstd açılan boyutun karo boyutunu aşması (sıkıştırma bombası); FEC ile %5–20 kayıpta karenin geri kurulması; paket sırası karışıkken doğru birleştirme. Paket, karo ve imleç ayrıştırıcıları fuzz kapsamında.
   - **3 kısıtlamalar:** site listesi doğrulaması (IP, boşluk, `#`, satır sonu, 253 karakteri aşan ad reddedilmeli; Türkçe karakterli ad punycode'a çevrilmeli; 5000 satır sınırı); hosts dosyasının özgün içerik + ELab bölümü olarak baştan üretilmesi, öğrencinin eklediği satırların atılması, yalnız `0.0.0.0` / `::` satırı yazılması; WFP izin listesinin (özel aralıklar + öğretmen PC'si + proxy) doğru kurallara çevrilmesi (yalnız kural üretimi; WFP'ye yazılmaz).
   - **4 dosya:** öğretmen PC'ye gelen adlarda `..`, mutlak yol, sürücü harfi, `:` (ADS), `CON`/`NUL`, denetim karakteri, uzun ad reddi; öğrencinin ad klasörü temizleme (Türkçe karakter korunmalı, boş kalan ad `_adsız`); aynı ad iki PC'de → `Ahmet (PC-03)` / `Ahmet (PC-07)`; `_liste.csv`'de `=`, `+`, `-`, `@` ile başlayan hücrelerin etkisizleştirilmesi; sistem klasörü hedefinin (`C:\Windows`, `Program Files`, `ProgramData`) reddi; sunucunun açık bir `fx_get` iş kimliğine bağlı olmayan, kapanmış işe ait veya bildirilenden büyük `fx_data`'yı reddetmesi; SHA-256 uyuşmazlığında dosyanın atılması. `fx_*` ayrıştırıcıları fuzz kapsamında.

**Okulda:**
3. **Uçtan uca (öğretmen PC + 1 öğrenci PC):** `hosts --json` → `screenshot` → `lock --dry-run` → `lock` (3 sn; ekranda kilit işareti) → `unlock` → `message --timeout 10` (10 sn sonra kapanmalı, `https` bağlantısı tarayıcıda açılmalı) → kartta ön plandaki programın değişmesi → oda düzenini kaydet, sunucuyu yeniden aç (düzen korunmalı) → `power reboot --dry-run` → `elabctl mcp` ile aynı akış.
4. **Kurulum testi (1 öğrenci PC):** `ELab-Setup.exe` → "Öğrenci bilgisayarı" → lab listeden seçilir + kod (aynı setup ile öğretmen PC kurulumu da) → kurulu PC'de setup yeniden çalıştırılınca kayıt değişmemeli, kayıt modu 2 saatte kapanmalı → **yeni hesap oluşmamalı** (`net user` öncesi/sonrası aynı), hesabın türü ve hiçbir hesabın parolası değişmemeli, yeniden başlatınca aynı hesap otomatik açılmalı, kartta o hesabın adı görünmeli; öğretmen uygulamasından alınan kodla `uninstall --code <kod> --restore` yapılan ayarları (otomatik oturum değiştiyse) geri almalı.
5. **Olumsuz testler:** yanlış token, öğrenci kurulumunda yanlış kayıt kodu (reddedilmeli; 5 yanlışta kod değişmeli, öğretmene uyarı), aynı lab adıyla açılmış sahte sunucu (SPAKE2 başarısız olmalı, istemci kaydolmamalı), kayıt sırasında ağ yakalamasında kodun geçmediğinin kontrolü, ikinci öğretmen PC'de aynı lab adı (sihirbaz reddetmeli), aynı ağda ikinci (yabancı) sunucu, token'sız API (401), sahte Host başlığı, kayıt modu kapalıyken kayıt, öğrenci hesabıyla servisi durdurma ve yardımcıyı kapatma (hesap yönetici olduğu için başarılı olur; sunucuda "istemci kapatıldı" uyarısı çıkmalı, yardımcı 2 sn'de geri gelmeli, yeniden başlatınca her şey eski haline dönmeli), öğrenci hesabıyla `uwfmgr filter disable` (≤ 15 sn içinde kartta kırmızı "Dondurma kapatıldı", şerit, tepsi bildirimi; sunucu kapatılıp açılınca ve PC yeniden başlatılınca uyarı hâlâ durmalı, "0 açılış" → "1 açılış" sayılmalı; "Yeniden dondur → Şimdi" ve "Ders sonunda" ikisi de denenmeli, uyarı yalnız kanarya `ok` gelince kalkmalı; servis de kalıcı durdurulmuşsa kart çevrimdışıyken uyarı kalmalı), boş parolalı hesapla ağdan erişim (reddedilmeli), MCP token'ıyla `revoke` ve `screenshot` (reddedilmeli), onaysız MCP `power` (çıkış kodu 4), `O:`'dan `.exe` çalıştırma (reddedilmeli), öğrenci PC'de kodsuz / süresi geçmiş / başka PC'nin koduyla `elab-client uninstall` (reddedilmeli, sunucuda "yerel kaldırma denemesi" uyarısı), `client.json` veya ayar dosyasını elle değiştirme (sonraki bağlantıda sunucu ayarı geri gelmeli), öğrenci ekranında ELab'e ait ayar/menü/tepsi simgesi bulunmadığının kontrolü, mesajda `file:` / `javascript:` bağlantısı (tıklanamamalı), sahte istemciden büyük/bozuk `fg_app` simgesi (atılmalı, sunucu çökmemeli).
6. **Dayanıklılık:** servis öldürülür (yeniden başlamalı), oturum kapat/aç (yardımcı yeni oturumda başlamalı), ağ kablosu 90 sn çekilir (kilit açılmalı, sonra yeniden bağlanmalı), "bağlantı kopunca kilidi aç" kapalıyken öğretmen PC kapatılır (kilit sürmeli; Ctrl + Shift + F7 + parola ile panelden açılmalı), yanlış parola 5 kez (panel 5 dk kilitlenmeli, yardımcıyı öldürmek sayacı sıfırlamamalı, sunucuya bildirilmeli), kısayol öğretmen uygulamasından değiştirilir (eski kısayol çalışmamalı, yenisi çalışmalı), parola değiştirilir (o an kapalı PC açılınca yeni parolayı almalı), istemci dosyalarında parolanın düz metin geçmediğinin aranması, sunucu yedeksiz yeniden kurulur, panelden "Yeni sunucuya bağla" → lab + yeni kod (PC yeni sunucuya bağlanmalı), tam ekran görüntü aktarılırken kilit komutu (≤ 50 ms kalmalı).
7. **Güç / WoL:** `power shutdown --all` → hepsi kapanmalı; `wake --all --wait` → 15 PC'nin hepsi 2 dk içinde bağlanmalı.
8. **Performans:** §7 hedefleri; bir ders boyunca istemci RAM/CPU kaydı ve `elabctl bench --all`.
8a. **Güncelleme:** birim testi (geliştirme PC'sinde): imzası bozuk / yanlış anahtarlı / düşük sürümlü paket reddi. Okulda (Test kanalı, `vX.Y.Z-beta.N`): GitHub'dan otomatik indirme ve "Yeniden başlat" ile UAC'siz sunucu güncellemesi; eski istemcilerin bağlı kalması; 15 PC'nin dondurma açıkken **yeniden başlatmadan** güncellenmesi (`uwfmgr file commit`, ardından yeniden başlatınca yeni sürümün kalması, kanarya `ok`); bağlanamayan sürümde geri alma ve geri alınan exe'nin de kalıcı olması; commit sırasında elektrik kesme; `requires_unfreeze` paketinde iki yeniden başlatmalı akış ve elektrik kesme (PC çözük kalmamalı); sonradan bağlanan eski PC'nin kendiliğinden güncellenmesi; kararlı kanalın ön sürümü görmemesi.
9. **Pilot:** önce 3 PC, sonra 15 PC ile bir ders boyunca.
9a. **Çoklu laboratuvar ve yedek:** aynı ağda iki öğretmen PC (Lab 1, Lab 2) ve her birine 2 öğrenci PC; her PC yalnız kendi sunucusunda görünmeli, keşifte diğer sunucu yanıt vermemeli (ağ yakalamasıyla doğrulanır); öğrenci kurulumunda iki lab'ın da listelenmesi, Lab 2 PC'sinde Lab 1 seçilip Lab 2 kodu girilmesi (reddedilmeli), Lab 1'e kayıtlı PC'nin Lab 2'ye taşınması; Lab 1 sunucusunun yedeği alınıp başka bir PC'ye geri yüklenmesi → öğrenci PC'lere dokunmadan hepsi yeni PC'ye bağlanmalı; yanlış parolayla yedek açılmamalı.
10. **Ad ve dil bağımsızlığı:** farklı makine adı, farklı öğrenci hesabı adı, İngilizce Windows ve Windows 10 22H2 olan bir PC'de kurulum; DHCP ile öğretmen IP'si değiştikten sonra istemcilerin keşifle yeniden bağlanması.
11. **Aşama 2:** §13 "Pilot ve kabul".
12. **Aşama 1b:** §13 "Ekran aktarımı → Pilot" ve §7 ekran aktarımı hedefleri.
13. **Aşama 3:** §13 USB, internet ve site engelleme pilotları; ELab kaldırıldıktan sonra internetin, USB'nin ve sitelerin açık olduğunun denetimi.
14. **Aşama 4:** §13 "Aşama 4 — Dosya gönderme ve toplama → Pilot".

---

## 13. Sonraki aşamalar

### Aşama 1b
- DXGI Desktop Duplication ile yakalama
- Canlı izleme, uzaktan kontrol (`SendInput`), öğretmen ekranını sınıfa yansıtma: aşağıdaki "Ekran aktarımı" tasarımıyla
- MSI paketi, Authenticode kod imzalama (SmartScreen uyarısını kaldırmak için)
- 1b özellikleri: hızlı başlat, ses kapat, çift monitör, öğrenci ekranını sınıfa gösterme, ekran üzerine çizim (aşağıdaki tablo)
- Rune `dev` revizyon güncellemesi (`Cargo.lock` uyumuyla) ve kararlı sürüm çıkarsa `crates.io` sürümüne geçiş

### Aşama 1b — Ekran aktarımı (2026-12-15)

**Amaç:** öğretmen ekranını paylaşınca öğrenciler kendi masaüstündeymiş gibi akıcı ve keskin görsün; öğretmen bir öğrenciyi izlerken kendi bilgisayarına bakıyormuş gibi olsun. Ağ yükü düşük, iki tarafta da CPU yükü düşük kalsın.

**Araştırmanın dayanakları (2026-12-15):**
- Uzak masaüstü verisinin ~%80'i metindir; RDP metni ayrı codec'le, resim/hareketi H.264 ile kodlar ([Microsoft](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-encoding)). Citrix de kayıpsız metin + video codec'i birleştirir.
- H.264'ün 4:2:0 renk örneklemesi renkli yazıyı bulanıklaştırır; RDP bunu AVC444 ile çözer ([RDP 10](https://techcommunity.microsoft.com/t5/microsoft-security-and/remote-desktop-protocol-rdp-10-avc-h-264-improvements-in-windows/ba-p/249588)).
- HEVC SCC ekran içeriğinde H.264'ten ~%61–66 verimli ([Microsoft Research](https://www.microsoft.com/en-us/research/?p=798826)) ama okul PC'lerinin donanımsal kodlayıcıları desteklemez; AV1 kodlama yalnız yeni ekran kartlarında. **Her okul PC'sinde donanımsal olan tek codec H.264.**
- Intel Quick Sync sabit işlevli birimdir; kodlarken CPU çoğu durumda %10'un altında kalır.
- Düzenli IDR karesi bant sıçraması yapar; kademeli yenileme (intra refresh / GDR) kayıptan sonra IDR gerektirmez ([AMD](https://docs.amd.com/r/2020.2-English/pg252-vcu/GDR-Intra-Refresh)).
- Çok noktaya yayında yeniden gönderim olmadığı için FEC gerekir; RaptorQ düşük hesapla neredeyse en iyi korumayı verir ([IETF](https://datatracker.ietf.org/doc/html/draft-ietf-fecframe-raptor-08.txt)).

**Karar: karma kodlama.** Ekranın az değişen bölgeleri **kayıpsız karo**, çok değişen bölgeleri **donanımsal H.264** ile gider.

#### Gönderen (öğretmen PC'si; öğrenci izlenirken öğrenci PC'si)
1. **Yakalama:** DXGI Desktop Duplication. Görüntü ekran kartında kalır. Windows değişen (dirty) ve taşınan (move) dikdörtgenleri bildirir; ekran değişmediyse kare üretilmez, kodlanmaz, gönderilmez. *(Kodda, 2026-12-22, okulda denenmedi: her kare bir sıra numarası taşır; ekran aynıysa kopyalama ve karşılaştırma yapılmaz. Yalnız fare oynadıysa ya da yayın donuksa görüntü ekran kartında kalır, işlemcide küçültülmez.)* `DXGI_ERROR_ACCESS_LOST` (çözünürlük değişimi, UAC ekranı, masaüstü geçişi) yakalanır, yakalama yeniden kurulur. *(Uzaktan izlemede de aynı, 2026-12-22, okulda denenmedi: öğrenci PC'si durgun ekranda ve yalnız fare oynarken kareyi kopyalamaz ve karşılaştırmaz; öğretmen tarafı kareyi izleme penceresiyle kopyalamadan paylaşır.)*
2. **Bölge sınıflandırma:** ekran 64×64 karolara bölünür; her karonun son 1 sn'deki değişim sıklığı tutulur.
   - **Az değişen karo** (yazı yazma, menü, pencere açma): yalnız değişen karolar **kayıpsız** gönderilir — önceki haliyle fark + zstd. Yazı tam renk ve piksel piksel keskin.
   - **Çok değişen bölge** (video, animasyon, sürükleme, büyük kaydırma): o bölgeyi kapsayan dikdörtgen H.264 ile kodlanır.
   - **Netleştirme:** H.264 bölgesi 0,5 sn durgun kalınca aynı bölge bir kez kayıpsız karolarla gönderilir. *(Uzaktan izlemede kodda, 2026-12-22, okulda denenmedi: tüm ekran için uygulanır; en çok 8 karoluk değişim "sakin" sayılıp kayıpsız gider, fazlası H.264'e döner. 1080p'den büyük öğrenci ekranı alan ortalamasıyla küçültülür, piksel atlanmaz.)*
   - Taşınan dikdörtgen (kaydırma) varsa alıcıya "şu bölgeyi şuraya kopyala" komutu gider; piksel gönderilmez.
3. **Kopyasız hat:** BGRA → NV12 dönüşümü ekran kartının video işlemcisinde (D3D11 Video Processor); kare `IMFDXGIDeviceManager` ile doğrudan Media Foundation donanımsal H.264 kodlayıcısına verilir. CPU'ya yalnız sıkıştırılmış veri gelir. (Her ekran kartında kopyasız çalıştığı pilotta doğrulanır.)
4. **Kodlayıcı ayarları:** `CODECAPI_AVLowLatencyMode` açık (kare sırası değişmez, dilim kodlama), B-kare yok, bit hızı üst sınırlı (1080p30 için 6–8 Mbit/sn başlangıç değeri), düzenli IDR yerine **kademeli yenileme** (~1 sn döngü). Kodlayıcı kademeli yenilemeyi desteklemiyorsa 4 sn'de bir IDR.
5. **İmleç ayrı:** konum ve şekil küçük mesajlarla gider, alıcı kendisi çizer; görüntü kare kaçırsa da fare akıcı kalır.
6. **Çözünürlük:** akış çözünürlüğü = min(öğretmen ekranı, alıcıların en büyüğü, 1920×1080). 4K / %150 ölçekli ekran ekran kartında 1080p'ye küçültülür (bant ¼'e iner, yazı boyutu doğal kalır). Öğretmen ana ekranı, bir monitörü veya tek pencereyi seçebilir (aşağıdaki "Yayın kaynağı seçimi").
7. **Donanımsal kodlayıcı yoksa:** Windows'un yazılımsal H.264 kodlayıcısı, 720p / 15 fps sınırıyla; kayıpsız karo yolu aynen çalışır (yazı yine keskin).

#### Yayın kaynağı seçimi (2026-12-22, kodda; okulda denenmedi)
Araç çubuğundaki **Yayın** düğmesi üç seçenekli menü açar; yayın sürerken düğme "Durdur" olur.

| Seçenek | Davranış |
|---|---|
| Yayınla | Ana ekranı sormadan paylaşır |
| Uygulamayı göster | Açık pencereler önizlemeyle listelenir, seçilen pencere paylaşılır |
| Ekranı göster | Tek ekran varsa hemen başlar; birden fazlaysa ekranların o anki görüntüsüyle seçim penceresi açılır |

- **Pencere küçültülürse son görüntü kalır, kapatılırsa yayın durur** (öğretmen kararı). Gizlenen pencere veya çıkarılan ekran ~2 sn sonra kapanmış sayılır ve öğretmene bildirilir.
- **Sızıntı önlemi (A01/A04):** pencere masaüstünden kırpılmaz, `Windows.Graphics.Capture` ile kendi yüzeyinden okunur; üstüne gelen pencereler gitmez. ELab'ın kendi pencereleri (kayıt/kaldırma kodları) listelenmez. Pencere tanıtıcısı süreç kimliğiyle birlikte doğrulanır; tanıtıcı başka programa geçerse yayınlanmaz.
- **Sabit çözünürlük:** akış boyutu pencerenin bulunduğu ekrana göre belirlenir (en çok 1920×1080) ve yayın boyunca değişmez. Pencere ortalanır, büyükse küçültülür, **büyütülmez**; kalan yer siyahtır.
- **Sahte başarı yok:** seçilen kaynaktan 2 sn içinde görüntü alınamazsa yayın başlamaz, nedeni gösterilir.
- **Gereksinim:** pencere yakalama Windows 10 1903+ ister. Ekran seçiminde bu özellik yoksa GDI yedeği kullanılır.
- **Bilinen sınır:** uygulamanın ayrı pencerede açılan menü ve iletişim kutuları öğrencide görünmeyebilir. Düşük bant kipi henüz yok.

#### Yayını dondurma (2026-12-22, kodda; okulda denenmedi)
Öğrenciler sabit bir kareyi görür, öğretmen bilgisayarında işine devam eder.

- **Kullanım:** `Ctrl+Shift+F8` (genel kısayol) dondurur / devam ettirir. Tepsi menüsünde yayın sürerken "Yayını Dondur", donukken "Yayına Devam Et" ve "Yeni Donuk Kare" bulunur. Tepsi menüsünde bunların dışında yalnız "ELab'u Göster" ve "Çıkış" vardır (öğretmen kararı).
- **Kaynakta dondurulur:** yayın açık kalır, öğretmen PC'si aynı kareyi göndermeyi sürdürür. İstemci değişmez; sonradan bağlanan veya yeniden başlayan PC de donuk kareyi alır.
- **Tepsi menüsü yayına girmez (A01):** ELab'ın menüsü veya Windows'un gizli simgeler paneli açıkken ve kapandıktan sonraki 0,4 sn boyunca yeni kare gönderilmez. Menüden dondurma ve yeni kare, ikisi de kaybolduktan sonraki ilk temiz kareyi alır.
- **Sahte başarı yok:** yeni kare 3 sn içinde alınamazsa öğrencilerin önceki kareyi gördüğü bildirilir; kare alınınca ayrıca haber verilir.
- **Sabit görüntü kayıpsız gider:** H.264 rengi yarı çözünürlükte taşır ve bit bütçesine sığmak zorundadır, bu yüzden küçük yazı okunmaz. Görüntü değişmezse yarım saniye iyileştirici P kareleri, 1. saniyede ise tüm kare zstd karolarla kayıpsız gönderilir; kayıplar için 2. saniyede ve sonra 10 sn'de bir yinelenir. Çok karmaşık alanlar paket sınırı aşılırsa JPEG'e döner. Biçim eski istemcilerle uyumludur. Sonradan bağlanan PC kendi IDR'sini ister. IDR bütçesi 300 kbit'ten 1 Mbit'e (60 FPS'te 1,5 Mbit) çıkarıldı.
- Donukken kaynak pencere kapanırsa kare kalır, devam edilince yayın durur. Her yeni yayın canlı başlar. Donuk kare yalnız bellektedir; dondurma ve devam audit'e yazılır. REST/MCP yolu yoktur.

#### Ağ
- **Kodda:** Ayarlar'daki "Otomatik" 1–6 PC'de tek tek UDP, 7+ PC'de çok noktaya yayın kullanır; öğretmen yöntemi ve 30/60 FPS'yi elle seçebilir.
- **Çok noktaya yayın (birincil):** tek UDP akışı `7445/udp`, tüm öğrenciler aynı paketleri alır; ağ yükü öğrenci sayısından bağımsız.
  - Grup adresi lab'ın CA özetinden türetilir (`239.255.x.y`, yönetimsel kapsam): aynı okuldaki iki laboratuvarın yayını karışmaz.
  - TTL = 1: yayın laboratuvar alt ağından dışarı yönlendirilmez.
  - Paketler kare içinde aralıklı (pacing) gönderilir, patlama yapılmaz; switch tamponu taşmaz.
- **Şifreleme:** her paket AES-256-GCM. Oturum anahtarı her yayında yeniden üretilir ve öğrencilere mevcut mTLS bağlantısından verilir; ağdaki başka biri izleyemez, sahte görüntü sokamaz. Bu anahtarı sınıftaki her PC bildiği için öğretmen paketleri ayrıca yayına özel bir Ed25519 anahtarıyla imzalar (en çok 32 pakette bir imza, Merkle yolu); açık anahtar da mTLS'ten gider. Böylece bir öğrenci de sahte kare basamaz veya paket numarasını ilerletip yayını susturamaz. İmzayı bilmeyen eski istemci yayına alınmaz, öğretmene "istemcisi eski" uyarısı çıkar. Paket numarası nonce'ın parçasıdır; tekrar oynatılan paket reddedilir.
- **FEC (RaptorQ) — H.264 karelerinde uygulandı (2027-01-01):** her kare için yedek paket. Kayıp yaşayan öğrenci oranı TCP bağlantısından 2 sn'de bir bildirir (`ShowReport`); sunucu yedek oranını en kötü alıcıya göre %5–20 arasında ayarlar. Kayıpsız karolarda yedek yok; değişen karo çeyrek saniye sonra bir kez daha gönderilir.
- **FEC'in kurtaramadığı kayıp:** öğrenci TCP'den bildirir → yalnız eksik kayıpsız karolar o öğrenciye TCP'den gönderilir; H.264 bozulduysa sınırlı sıklıkta (en çok 2 sn'de bir) yenileme istenir (uygulandı; karoların TCP'den gönderilmesi uygulanmadı). Sınıftaki bütün istemciler bunu biliyorsa (`Hello.stream_repair`) anahtar kare 4 sn'de bir, biri bile bilmiyorsa eskisi gibi her saniye gönderilir.
- **Ölçülüp alınmayanlar (2027-01-01):** kaydırmada "kopyala" komutu (hızlı kaydırmada 30–56 Mbit/sn ister, H.264 ~8; kayıp olursa yanlış görüntü taşınır) ve öğrencide flip sunum kipi (ekrana çıkışta ölçülebilir kazanç yok, GDI yedeğini bozar). Kaydırma durunca yazı 0,3 sn sonra başlayan kayıpsız geçişle ~0,7 sn'de tam netleşir.
- **Geç katılan / yeniden bağlanan öğrenci:** önce tam ekran kayıpsız karolar TCP'den gelir, sonra çok noktaya yayına katılır; kademeli yenileme döngüsüyle ≤ 1 sn'de görüntü oturur.
- **Yedek yol (tek tek gönderim):** çok noktaya yayın çalışmazsa (Aşama 0 testi veya öğrenci 3 sn'de paket alamazsa) o öğrenciye aynı kodlanmış veri mevcut TLS bağlantısından gönderilir. Kodlama bir kez yapılır; gönderim N kez.
- **Düşük bant kipi:** öğretmen seçer veya ağ kaybı yüksekse önerilir: 15 fps, 720p, bit hızı yarı.
- **Küçük resim akışı** yayın sırasında yavaşlar (3 sn yerine 15 sn'de bir); bant yayına kalır. ELab penceresi simge durumunda ya da tepsideyken de aynı yavaş tempo geçerlidir (2026-12-22).

#### Alıcı (öğrenci PC'si; öğrenci izlenirken öğretmen PC'si)
- H.264 donanımsal çözülür; kayıpsız karolar zstd ile açılıp ekran kartındaki görüntü dokusuna yazılır; ikisi aynı dokuda birleşir.
- Görüntü ekran kartında alıcının ekranına **en-boy oranı korunarak** sığdırılır, kalan yer siyah bant (5:4 ekranda üst-alt, 16:10'da ince bant). Uzatma yok.
- Öğrencide gösterim çerçevesiz, en üstte tam ekran penceredir (kilit penceresiyle aynı mantık); öğretmen isterse "pencerede göster" seçeneği.
- **Kilit her zaman önde:** yayın sürerken kilit gelirse kilit penceresi yayının üstüne çıkar; alım sürer ama görünmez, kilit açılınca yayın kaldığı yerden görünür. Mesaj penceresi yayının üstünde açılır. Acil durum paneli her ikisinin de üstündedir.
- **Uzaktan kontrol:** öğretmenin fare koordinatı 0–65535 oranıyla gönderilir (`SendInput` mutlak kip); bant ve ölçek düşülerek hesaplandığı için tıklama çözünürlük farkından bağımsız doğru yere düşer.

#### Kullanım biçimleri
| Biçim | Gönderen | Yol |
|---|---|---|
| Öğretmen ekranını sınıfa göster | Öğretmen PC | Çok noktaya yayın (yedek: tek tek) |
| Bir öğrenciyi izle / kontrol et | Öğrenci PC | O öğrencinin TLS bağlantısından 1:1, 30 fps |
| Öğrenci ekranını sınıfa göster | Öğrenci PC → öğretmen | Öğrenci 1:1 gönderir, sunucu paketleri **yeniden kodlamadan** çok noktaya yayına aktarır |
| Izgara küçük resimleri | Tüm öğrenciler | JPEG, 3 sn'de bir, yalnız değiştiyse; en yoğun yazı ekranında resim başına yaklaşık 165 KB |

#### Firewall değişikliği
Çok noktaya yayını almak için öğrenci PC'de **tek gelen kural** gerekir: `elab-client.exe` programına bağlı, yalnız `7445/udp`, yalnız yerel alt ağdan. Soket yalnız yayın sürerken açıktır; yayın şifreli ve kimlik doğrulamalı olduğu için yetkisiz paket ayrıştırılmadan atılır. Aşama 1a'daki "öğrencide gelen port yok" ilkesi 1b'de bu tek istisnayla güncellenir.

**Kuralın eklenme yolu:** 1b ile yeni kurulan PC'de kurulum ekler. 1a'dan uygulama içi güncellemeyle 1b'ye geçen PC'de kuralı güncelleme akışı (§8.1) ekler: dondurma açıkken eklenen kural overlay'de kalıp yeniden başlatmada silineceği için kural **adım 4'te (dondurma çözülmüşken)** eklenir ve adım 5'teki kontrole "güvenlik duvarı kuralı var mı" denetimi eklenir. Dondurması olmayan PC'de doğrudan eklenir. Servis her açılışta kuralın varlığını denetler; yoksa yayın yedek yola (tek tek TLS) düşer ve kartta "yayın kuralı eksik" bilgisi çıkar.

#### Bağımlılıklar
`windows-rs` (DXGI, D3D11, Media Foundation, Windows.Graphics.Capture), `zstd`, `raptorq`, AES-GCM için rustls'in kullandığı kripto kütüphanesi. Lisanslar `cargo-deny` ile GPL-3.0 uyumluluğu için denetlenir. Windows "N" baskılarında Media Feature Pack yoksa H.264 yoktur: kurulumda denetlenir, yoksa yalnız kayıpsız karo yolu (düşük fps) kullanılır ve kartta uyarı çıkar.

#### Güvenlik (OWASP)
- Ağdan gelen her paket önce AES-GCM ile doğrulanır; doğrulanmayan paket ayrıştırılmaz.
- Kendi yazdığımız ayrıştırıcılar (paket başlığı, karo başlığı, FEC çerçevesi, imleç mesajı) `cargo fuzz` kapsamında; karo koordinat ve boyutu ekran sınırına göre denetlenir (taşma = paket atılır), zstd açılan boyut karo boyutuyla sınırlıdır (sıkıştırma bombası).
- H.264 çözme Windows'un çözücüsündedir; biz bit akışını ayrıştırmayız.
- Uzaktan kontrol yalnız öğretmen başlatır, öğrencide kenarda "Öğretmen kontrol ediyor" göstergesi; audit'e yazılır. MCP'den uzaktan kontrol yoktur.

#### Pilot
Okulda (bu PC'de değil): 15 PC'ye 1080p yayında bant, öğretmen/öğrenci CPU, ekrandan ekrana gecikme ölçülür (aşağıdaki hedefler); YouTube videosu, kod editöründe yazma, belge kaydırma senaryoları; renkli küçük yazının keskinliği gözle kontrol; bir öğrencinin ağ kablosu çekilip takılınca 1 sn içinde görüntüye dönmesi; çok noktaya yayın kapalı ağda tek tek gönderime düşme; iki ekranlı öğretmen PC'sinde doğru ekranın seçilmesi; paylaşılan pencereyi boyutlandırma, örtme, küçültme ve kapatma; yayını dondurma, donuk kareyi yenileme ve tepsi menüsünün öğrencide görünmemesi; 1366×768 ve 1280×1024 öğrenci ekranında sığdırma; kopyasız hattın Intel/AMD/NVIDIA'da çalışması; kademeli yenileme desteği.

### Aşama 2 — Dondurma (Deep Freeze alternatifi)

Öğrenci PC'ler Education baskısına geçirilir (önerilen Windows 11 Education 26H2; Windows 10 22H2 Education da olur); dondurma Windows'un yerleşik **UWF (Unified Write Filter)** özelliğiyle yapılır. ELab, Deep Freeze'in yönetim katmanını (toplu dondur/çöz, kalıcı öğrenci klasörü, durum izleme) UWF'nin üzerine kurar.

**Kullanım modeli (2026-12-15 kararı):** yıl başında bir kez kurulur → programlar yüklenir, Windows güncellenir → `freeze on` → **öğretim yılı sonuna kadar dokunulmaz**. Haftalık bakım yok. Yıl sonunda `freeze off`, yeni yıl hazırlığı, tekrar `freeze on`.

**UWF hangi baskıda var (2026-12-15 araştırması):**

| Baskı | UWF | Kaynak / not |
|---|---|---|
| Home | **Yok** | Microsoft UWF sayfası gereksinim tablosu |
| Pro | **Yok** | Aynı tablo + UWF CSP "❌ Pro". "Windows özellikleri"nde görünse bile çalışmadığı bildiriliyor (`uwfmgr` boş çıktı döner) |
| Pro for Workstations | Belgelenmemiş → **yok kabul** | Pro tabanlı |
| **Pro Education** | Belgelenmemiş → **yok kabul, okulda denetlenir** | Pro tabanlıdır, Education ile karıştırılmamalı. Okullarda sık görülür; Aşama 0 envanterinde mutlaka ayırt edilir |
| Windows 11 SE | Belgelenmemiş → **yok kabul** | Okul dizüstüleri için kısıtlı baskı; kapsam dışı |
| **Education** | **Var** | Microsoft tablosu "Yes", CSP "✅". 1709'dan beri Enterprise'tan bazı özellikleri eksik ama UWF dahil |
| **Enterprise** (LTSC dahil) | **Var** | Microsoft tablosu "Yes". 24H2 LTSC'de "açık görünüp yazmaları kalıcı bırakma" bildirimi var (kanarya bu yüzden) |
| IoT Enterprise (LTSC dahil) | **Var** | UWF'nin asıl hedefi |
| Windows 10 sürümü | 1709+ | CSP ile yönetim 1709 (16299) ve sonrası; kalıcı overlay 1803+. Planın desteklediği 22H2 bunu karşılar |
| Windows 10 öncesi | Yalnız Embedded | Windows 7'de EWF/FBWF vardı; UWF masaüstü baskılara Windows 10 ile geldi |

Özet: dondurma için **Education, Enterprise veya IoT Enterprise** gerekir; **Pro ve Pro Education'da yok**. Kurulum ve `freeze setup` baskıyı adla değil iki denetimle belirler: `EditionID` (kayıt defteri, ör. `Education`, `Enterprise`, `EnterpriseS`, `IoTEnterprise`, `ProfessionalEducation`) ve `Client-UnifiedWriteFilter` isteğe bağlı özelliğinin varlığı (WMI `Win32_OptionalFeature`). İkisi de olumlu değilse UWF denenmez; kart "Bu baskıda dondurma yok (Pro / Pro Education)" der. Kaynaklar: [UWF](https://learn.microsoft.com/windows/configuration/unified-write-filter/), [UnifiedWriteFilter CSP](https://learn.microsoft.com/windows/client-management/mdm/unifiedwritefilter-csp), [Pro'da çalışmama bildirimi](https://learn.microsoft.com/en-us/answers/questions/4295214/uwfmgr-exe-unified-write-filter-returns-blank-resu).

**UWF nasıl çalışır:** korunan sürücüye yazılanlar diske değil **overlay**'e gider; yeniden başlatınca overlay atılır, korunan birimler (`C:` ve dondurulması seçilen ek birimler) ilk haline döner. Yönetim WMI (`root\standardcimv2\embedded`: `UWF_Filter`, `UWF_Volume`, `UWF_Overlay`, `UWF_OverlayConfig`, `UWF_RegistryFilter`, `UWF_Servicing`) üzerinden; istemci WMI'yi `windows-rs` COM ile çağırır, `uwfmgr.exe` yalnız yedek.

#### Hazırlık: `elabctl freeze setup` (her PC'de bir kez, uzaktan)
1. Ön denetim (lisans değil, teknik koşul): UWF özelliği bu Windows'ta mevcut mu (yoksa `freeze setup` hiçbir şey yapmaz, `LabVeri` ve `O:` dahil; kart "Bu PC'de dondurma yok" der), boş alan yeterli mi (disk overlay'i sistem biriminde gizli dosya olarak durduğu için `C:`'de ≥ 8 GB; `LabVeri` için küçültülecek birimde 4–8 GB), BitLocker durumu (aşağıda 1a). Biri tutmazsa durur ve raporlar.
1a. **BitLocker'ı kapatır (2026-12-15 kararı, onay sormaz):** öğrenci PC'lerinde BitLocker kullanılmıyor. Sabit birimlerden (`C:`, `D:` …) biri şifreliyse veya Windows'un otomatik cihaz şifrelemesi "etkinleştirme bekleniyor" durumundaysa şifre çözmeyi başlatır (`Win32_EncryptableVolume.Decrypt`, `manage-bde -off` eşdeğeri) ve bitmesini bekler (SSD'de ~20–60 dk; PC bu sırada kullanılabilir, kart ilerlemeyi gösterir). Ardından Windows'un diski kendiliğinden yeniden şifrelemesini engeller (`HKLM\SYSTEM\CurrentControlSet\Control\BitLocker\PreventDeviceEncryption=1`). Önceki durum `setup-state.json`'a yazılır. Kilitli (anahtarı girilmemiş) birim çözülemez: dokunulmaz, raporlanır. Gerekçe: kurtarma anahtarı kimsede yokken BIOS/TPM değişikliği sonrası PC'nin kurtarma ekranında kalması riski kalkar; bölüm küçültme ve UWF yalnız şifresiz diskte sınanır.
2. **Taşınamaz dosyaları temizle (küçültmeden ÖNCE, 2026-12-16 düzeltmesi):** `Resize-Partition` işleminin `hiberfil.sys`, sayfa dosyası veya gölge kopyalar (VSS) yüzünden başarısız olmaması için önce şunlar yapılır (gerekirse tek ara yeniden başlatma):
   - **Güç ayarları:** Hızlı Başlatma ve hazırda bekletme tamamen kapatılır (`powercfg /h off`; `hiberfil.sys` silinir, karma uyku kapanır). Böylece "Kapat" her zaman gerçek kapatma olur ve overlay her gün sıfırlanır.
   - **Diske gereksiz yazan Windows işleri:** zamanlanmış birleştirme/iyileştirme, Windows Search dizinleme, SysMain, Sistem Geri Yükleme (VSS gölge kopyaları dahil) ve Otomatik Bakım kapatılır. Önceki değerler `%ProgramData%\ELabIstemci\setup-state.json`'a yazılır (`freeze teardown` buradan geri alır).
   - **Sayfa dosyası hazırlığı:** RAM **≥ 16 GB** ise sayfa dosyası kapatılır (pilot okul 16 GB). RAM **< 16 GB** (ör. 8 GB okullar) ise sayfa dosyası kapatılmaz; bir sonraki adımda `LabVeri` açılınca oraya taşınır.
3. **`LabVeri` alanını hazırlar** (korunmayan, öğrenciye kapalı alan; 4–8 GB). İstemci verisi burada değil, `C:\ProgramData\ELabIstemci\` UWF istisnasında durur.
   - **İç diskte ek birim (`D:`, `E:` …) varsa:** `LabVeri` en çok boş alanı olan ek birim küçültülerek açılır, `C:`'ye dokunulmaz (aşağıda "Birimler"). USB diskler hiç hesaba katılmaz.
   - **Yalnız `C:` varsa:** taşınamaz dosyalar Adım 2'de temizlendikten sonra `C:` küçültülüp `LabVeri` bölümü açılır (`Resize-Partition` eşdeğeri, Storage WMI).
   - RAM < 16 GB ise `LabVeri`'ye Gezgin'de gizli (`NoDrives`) bir sürücü harfi verilip 2–4 GB sabit sayfa dosyası buraya taşınır (`PagingFiles` sürücü harfi gerektirir).
4. `LabVeri` içinde sabit boyutlu VHDX oluşturur (**öğrenci klasörü `O:`**; varsayılan 1 GB, `--folder-size` ile kurulumda seçilir, sonradan canlı büyütülmez).
5. UWF özelliğini etkinleştirir (`Client-UnifiedWriteFilter`).
6. Yeniden başlatır. Filtre **kapalı** kalır; öğretmen programları kurar, Windows'u son güncellemelere getirir. `freeze on` ayrı bir adımdır.

**Birimler: `C:` her zaman, ek birimler (`D:`, `E:`, `F:` …) tek tek sorulur (2026-12-15 kararı).**
- **`C:` seçenek değildir:** hazırlık bittikten sonra (programlar kuruldu, güncellemeler alındı) `freeze on` ile her zaman dondurulur; sihirbazda sorulmaz.
- **Kurulumda tarama:** `freeze setup` başlarken PC'deki tüm birimleri tarar (Storage WMI: `MSFT_Volume` + `MSFT_Partition` + `MSFT_Disk`). Sürücü türüne (`DriveType`) değil **diskin bağlantı türüne** (`MSFT_Disk.BusType`) bakılır: Windows bazı USB harici diskleri "sabit disk" gösterir, `BusType = USB` ise birim sabit sayılmaz.
- **Sorulan birimler:** iç diskteki (SATA / NVMe / SAS / RAID; USB değil), harf atanmış NTFS birimler. Her biri için ayrı satır: "`D:` (120 GB, 34 GB dolu) dondurulsun mu? **Evet (önerilen)** / Hayır, açık kalsın", aynısı `E:`, `F:` … için. Ek birim yoksa soru çıkmaz.
- **Sessizce atlananlar (sorulmaz, dondurulmaz, dokunulmaz):** USB bellek ve USB harici diskler (`BusType = USB`), kart okuyucu (SD/MMC), optik sürücü, ağ sürücüleri, harfsiz bölümler (kurtarma/EFI/OEM), FAT32/exFAT birimler, kilitli BitLocker birimleri. Yalnız kurulum raporunda "atlandı" olarak listelenir. Kurulum sırasında takılı USB disk taramayı ve küçültme hedefini hiç etkilemez.
- **CLI / REST / MCP (2026-12-15 düzeltmesi):** `elabctl freeze setup [hedef] --dondur D:,E: --acik F:`. Sorulmadan karar verilmez: PC'deki her ek birim `--dondur` veya `--acik` ile **açıkça** yazılmalıdır; yazılmayan ek birim varsa komut hiçbir şey yapmadan reddedilir (çıkış kodu 2) ve o PC'lerin ek birimlerini listeler. `--dry-run` yalnız birimleri listeler. Böylece bir ajan veya toplu komut `D:`'yi öğretmene sorulmadan donduramaz. Öğretmen arayüzünde sihirbaz her birimi ayrı sorar. Seçim sunucuda PC başına, birim başına saklanır; öğrenci tarafında değiştirilemez.
- **Neden önerilen "Evet":** UWF yalnız korunan birimi geri alır; açık bırakılan birim kalıcı çöp alanı, zararlı yazılımın sağ kalacağı yer ve `O:`'daki çalıştırma yasağını aşma yolu olur. "Hayır"ı seçince sihirbaz bu riski bir satırla gösterir, README'de de yazılır. "Gizle" gibi üçüncü bir mod yoktur.
- **Hayır seçilen birim:** UWF korumasına eklenmez, yazılanlar kalıcıdır; kanarya ve kurcalama denetimi yalnız donuk birimler için yapılır. Kart ve `freeze status` birim başına "donuk / açık" gösterir.
- **Arayüzde sorma (kodda, 2026-12-22; okulda denenmedi):** "UWF Kur" ilk basışta yalnız `C:` gönderir; PC ek birim bildirirse satırda her biri için donuk/açık anahtarı çıkar (önerilen: donuk), düğmeye yeniden basılınca seçimle kurulur. UWF özelliği açılıp PC yeniden başlayınca düğme "Kurulumu tamamla" olur.
- **Evet seçilen birim:** UWF ile korunur; öğrenci görür ve gün içinde yazabilir, yeniden başlatınca ilk haline döner. Tek overlay tüm donuk birimleri birlikte taşır (hepsine yazılanlar aynı 8 GB'tan düşer; doluluk pilotta izlenir). `freeze on` / `freeze off` / `freeze servicing` donuk birimlerin hepsini birlikte açıp kapatır; öğretmen bir donuk birime kalıcı dosya koymak isterse önce `freeze off` (ya da bakım modu) gerekir.
- **Mevcut veri uyarısı (Evet seçilen her birim için):** birim boş değilse dolu boyutu ve en büyük klasörleri raporlar; öğretmen onaylamadan dondurmaz. Birimdeki her şey o haliyle sabitlenir ve öğrencilere görünür kalır (eski öğrenci dosyaları, sınav cevapları vb. önce taşınabilsin).
- **`LabVeri` nereden açılır:** sorulan ek birimlerden en çok boş alanı olandan küçültülerek, sürücü harfi olmayan ayrı bölüm olarak; ek birim yoksa veya hiçbirinde yeterli alan yoksa `C:`'den. Seçimden bağımsızdır, böylece birim sonradan donuk/açık yapılınca `LabVeri` taşınmaz. USB disk asla küçültme hedefi olmaz.
- **Sonradan değiştirme:** öğretmen uygulamasında PC'nin dondurma ayarından veya `elabctl freeze volumes [hedef] --dondur … --acik …` ile; `UWF_Volume` koruması eklenir/kaldırılır, **sonraki açılışta** etkin olur. İzinli sayılır, alarm üretmez. `C:` bu komutla açılamaz (yalnız `freeze off`).
- **Sonradan eklenen iç disk/bölüm:** servis her açılışta birimleri yeniden tarar; yeni iç birim görürse kendiliğinden dondurmaz, kartta "Yeni birim `E:` — dondurulsun mu?" uyarısı çıkar, öğretmen karar verene kadar açık kalır. Yeni USB disk için uyarı çıkmaz.

`freeze on` ek olarak, donuk kaldığı sürece **güncelleme indirmelerini kapatır**. Donuk PC'de indirilen her güncelleme yeniden başlatmada silinir ve ertesi gün tekrar iner; büyük bir aylık güncelleme tek başına overlay'in yarısını doldurabilir:
- Windows Update: otomatik güncelleme kapalı (yerel ilke `NoAutoUpdate=1`), Teslim İyileştirme kapalı.
- Microsoft Store uygulama güncellemeleri kapalı; Edge/Chrome güncelleyici görevleri devre dışı.
- **Defender tanımları açık kalır:** her açılışta overlay'e iner (onlarca–birkaç yüz MB) ve gün içinde koruma sağlar. Taban tanımlar eskidikçe indirilen boyut büyür; overlay doluluğu pilotta izlenir.
- `freeze off` bu ayarları eski haline döndürür.

#### Standart yapılandırma (`freeze on` ilk kez uygulanırken)

| Ayar | Değer | Neden |
|---|---|---|
| Korunan birim | `C:` | Windows + programlar |
| Korunan ek birim | İç diskteki `D:`, `E:` … NTFS birimler (her biri kurulumda sorulur, önerilen: evet); USB diskler hiçbir zaman | Evet: öğrenci kullanabilir ama kalıcı iz bırakamaz; Hayır: açık ve kalıcı (yukarıdaki "Birimler") |
| Korunmayan birim | `LabVeri` bölümü (öğrenci klasörü VHDX'i dahil) | Öğrenci dosyaları kalıcı (ThawSpace karşılığı) |
| Overlay türü | **Disk** | RAM overlay'i PC'nin belleğini tüketir |
| Overlay boyutu | **8 GB** (2026-12-15: artırılmaz) | PC'ler her gün gerçekten kapatılıyor (Hızlı Başlatma ve hazırda bekletme kapalı); bir ders günü için yeterli |
| Kalıcı overlay | **Kapalı** (`UWF_Overlay` persistent = false) | Açık kalırsa overlay yeniden başlatmalar arasında saklanır, dondurma işe yaramaz. `freeze status` ve kurcalama tespiti bu değeri de denetler; açılırsa izinsiz değişiklik sayılır |
| Boş alana doğrudan yazma (free space passthrough) | Pilotta ölçülerek belirlenir | Disk overlay'inde boş alana yapılan yazmaların overlay'i daha az doldurmasını sağlayan UWF ayarı. Varsayılan değeri ve etkisi Microsoft belgesinden ve pilotta doğrulanır; karar overlay doluluk ölçümüne göre verilir |
| Uyarı / kritik eşik | %70 / %90 (UWF'ye MB olarak verilir) | Uyarıda kart sarı; kritikte kırmızı ve "teneffüste yeniden başlat" önerisi |
| Overlay dolarsa | **Zorla yeniden başlatma yok** (2026-12-15 kararı) | Ders ortasında kendiliğinden yeniden başlatılmaz; %90 uyarısı yeterli. %100'de Windows korunan birimlere yazamaz (programlar hata verir, PC donabilir); kartta kırmızı "overlay doldu", öğretmen PC'yi yeniden başlatır |
| Dosya istisnaları | `%ProgramData%\ELabIstemci\` (yalnız veri dosyaları: istemci kimliği, log, `update.json`, `setup-state.json`, `policy.json`, `restrict-state.json`, `hosts.orijinal`, acil durum paneli logu ve yanlış parola sayacı). **Çalıştırma yasağı:** NTFS `FILE_EXECUTE` reddi + AppLocker yol reddi uygulanır, beklenmeyen dosya denetlenir | Kimlik ve sayaçlar kaybolmasın; ama yönetici öğrencinin/zararlının buraya kalıcı `.exe` bırakması engellensin. Güncelleme etkilenmez çünkü `elab-client.exe` ve `update-apply` her zaman `C:\Program Files\ELab\` içinden (UWF kapalıyken) çalışır |
| Defender | **Kayıt defteri istisnası eklenmez.** Microsoft'un destek makalesine göre Defender için UWF istisnası eklemek Windows'u açılışta kilitleyebiliyor; tanımlar her açılışta overlay'e güncellenir, gerekirse `uwfmgr registry commit` kullanılır | Açılış takılması riskini önlemek |
| Diğer istisnalar | Yalnız pilotta gerekli olduğu görülürse, tek tek ve dar kapsamlı | Geniş istisnalar açılış döngüsü sorununa yol açabiliyor (`BOOTSTAT.DAT` örneği) |

#### İşlemler

| İşlem | Ne yapar |
|---|---|
| `freeze on` | Filtreyi açar, `C:`'yi ve dondurulması seçilen ek birimleri korur → **sonraki açılışta** etkin. `--reboot` ile hemen yeniden başlatır |
| `freeze off` | Filtreyi kapatır → sonraki açılışta etkin (program kurmak veya kalıcı ayar için) |
| `freeze servicing` | Yalnız elle, acil durum için (ör. kritik güvenlik açığı): UWF bakım modu, güncellemeler kurulur, filtre otomatik geri açılır. Ayrıntı aşağıda |
| `freeze commit` | Tek dosyayı veya kayıt defteri değerini overlay'den kalıcı yazar |
| `freeze exclude add/remove` | Dosya istisnası |
| `freeze status` | Şimdiki / sonraki açılış durumu, korunan birimler, overlay doluluğu, kalıcı overlay ayarı, istisnalar, bakım modu, kanarya sonucu |
| `freeze teardown` | `freeze setup`'ı tamamen geri alır (aşağıda). Onaylı, yüksek etkili |

**Bakım modu (`freeze servicing`) ayrıntısı (yapılmadı):**
- Girişte `freeze on`'un kapattığı güncelleme engellerini (`NoAutoUpdate`, Teslim İyileştirme, Store) geçici olarak kaldırır; aksi halde bakım modunda güncelleme inmeyebilir. Bakım bitip filtre geri açılınca engeller yeniden uygulanır. Defender tanımları da bu turda güncellenir.
- UWF bakım modu güncellemeleri kendi oturumuyla kurar (Microsoft belgesine göre ayrı bir bakım hesabıyla otomatik oturum açar). Öğrenci hesabının otomatik oturumuyla çakışıp çakışmadığı pilotta denenir; çakışıyorsa servis bakım süresince öğrenci otomatik oturumunu askıya alır ve sonunda geri koyar. Bakım sırasında ekranda "Güncelleniyor" kilidi durur.
- Zaman aşımında (ör. 90 dk) sunucu alarm verir (siyah ekranda kalma riski, aşağıdaki risk tablosu).

**Teardown sonucu (kodda, 2026-12-22):** bir adım başarısız olursa diğerleri yine çalışır, sonuç hata döner ve başarısız adımlar yazılır; yalnız gerçekten geri alınanlar kapalı sayılır. Başarılı olunca sunucu da o PC'nin USB, internet ve site engeli kayıtlarını kapatır.

**Dondurmayı tamamen geri alma (`freeze teardown`):** okul ELab'ü bırakırsa, PC başka işe verilirse veya UWF sorun çıkarırsa. Sırayla:
1. Dondurma açıksa önce kapatır ve yeniden başlatır (kalıcı değişiklik yapılabilmesi için).
2. `O:` içeriğini raporlar; öğretmen onay vermeden devam etmez (dosyalar önce alınabilsin).
3. VHDX'i ayırıp siler; `LabVeri` bölümünü siler ve küçültülen birimi (`D:` veya `C:`) eski boyutuna genişletir.
4. Sayfa dosyası, Hızlı Başlatma, hazırda bekletme, kapatılan Windows işleri, güncelleme engelleri ve `PreventDeviceEncryption` ayarını `setup-state.json`'daki önceki değerlere döndürür; Aşama 3 kısıtlamalarını (WFP filtreleri, USB ilkesi ve sürücü başlangıç türleri, `hosts` → `hosts.orijinal`) `restrict-state.json`'dan geri alır. Disk yeniden şifrelenmez; kurulumdan önce BitLocker açıksa raporda belirtilir.
5. UWF özelliğini kapatır (`Client-UnifiedWriteFilter`), yeniden başlatır ve sonucu raporlar.
- **Kaldırmayla ilişkisi:** dondurma kuruluysa kaldırma (§10) teardown yapılmadan çalışmaz; aksi halde PC donuk kalır ve ELab olmadan yönetilemez. Öğretmen arayüzünden kaldırmada teardown otomatik olarak önce çalışır; acil durum panelinden kaldırmada aynı adımlar yerel olarak, `O:` onayıyla birlikte yapılır.

- **Yıl boyu güncellemesiz kalmanın bedeli:** Windows yaması bir yıl gelmez. Kalıcı bulaşma riski düşüktür (her açılışta temiz `C:`), ama gün içinde tarayıcı üzerinden bir açık kullanılabilir ve öğrenci klasörü (`O:`) kalıcıdır; bu yüzden `O:`'da çalıştırma izni kapalı ve Defender tanımları güncel tutulur. Kritik bir açık çıkarsa öğretmen `freeze servicing --all` ile elle günceller.
- **Büyük sürüm yükseltmeleri** (ör. 26H2 → 27H2): yalnız yıl sonunda, `freeze off` ile, elle ve önce tek PC'de.
- **Program kurma akışı:** `freeze off --reboot` → kurulum (yönetici) → `freeze on --reboot`. Arayüzde tek düğme: "Bakım için çöz / Yeniden dondur".

#### Doğrulama: kanarya dosyası
UWF'nin "açık görünüp yazmaları kalıcı bırakması" 24H2'de bildirilmiş bir sorun. Bu yüzden istemci her açılışta kendini sınar:
1. Dondurma açıkken servis `C:\Windows\Temp\elab.canary` dosyasına o açılışın kimliğini yazar (istisna listesinde olmayan bir yol). Donuk her ek birimde aynı sınama o birimin kökündeki gizli, öğrenciye kapalı bir kanarya dosyasıyla ayrıca yapılır; sonuç birim başına bildirilir.
2. Bir sonraki açılışta dosya **duruyorsa** UWF çalışmıyordur → sunucuda kırmızı "Dondurma çalışmıyor" alarmı, `hello`'da `canary=fail`.
3. Dosya yoksa `canary=ok`; kartta "doğrulandı" işareti.

#### Bilinen riskler ve önlemler (2026-12 araştırması)

| Bildirilen sorun | Nerede | Önlem |
|---|---|---|
| UWF açıkken değişikliklerin kalıcı kalması | Win 11 LTSC 24H2 | Kanarya doğrulaması; tek PC pilotu |
| Açılışta `uwfs.sys` mavi ekranı | Win 11 Education | Pilot; README'de kurtarma prosedürü (kurtarma USB'si, filtre sürücüsünü devre dışı bırakma); sorunlu PC'de `freeze teardown` yapılır, PC dondurmasız kullanılır. Bellek dökümü toplanmaz (2026-12-15 kararı; sayfa dosyası kapalı olduğu için döküm zaten yazılmaz) |
| Açılış → yeniden başlatma → otomatik onarım döngüsü | Win 11 LTSC 2024 | İstisnalar dar tutulur; pilotta gözlenir |
| Defender istisnası sonrası açılışta takılma | Microsoft destek makalesi | Defender için istisna eklenmez |
| Bakım modunda siyah ekranda kalma | Win 10 (2021) | Bakım önce tek PC'de denenir; zaman aşımında sunucu alarm verir |
| 26H2'ye özgü UWF bildirimi | Bulunamadı | Kanıt yokluğu güvence değil; pilot zorunlu |

#### Pilot ve kabul (Aşama 2)
1. **Tek PC, iki hafta:** Education 26H2 + `freeze setup` + `freeze on`; her gün normal ders kullanımı ve kapatma; kanarya her açılışta `ok`; Windows Update / Store indirmesi olmadığı; Defender tanım indirmesinin boyutu; overlay doluluğunun gün sonu değeri; `O:`'ya yazılanların yeniden başlatmada kalması; ek birim varsa "Evet" denen birime yazılanların yeniden başlatmada silinmesi, "Hayır" denen birimde kalması, ek birim küçültülerek açılan `LabVeri`'nin ve sayfa dosyası kararının çalışması; kurulum sırasında takılı USB bellek ve USB harici diskin sorulmadan atlanması (`BusType`); bir elle `freeze servicing` turu (güncelleme inmeli, öğrenci otomatik oturumuyla çakışma olmamalı, sonunda engeller ve dondurma geri gelmeli) ve bir program kurma akışı; **Hızlı Başlatma ve hazırda bekletme kapalıyken Wake-on-LAN** (tam kapalı PC ağ kartından uyanmalı; uyanmazsa NIC/BIOS ayarı README'ye eklenir); kalıcı overlay'in kapalı olduğu; boş alana doğrudan yazma açık/kapalı overlay doluluk karşılaştırması; kapatılan Windows işlerinin overlay'e etkisi; ayrı bir PC'de `freeze teardown` (PC kurulum öncesi disk düzenine ve ayarlara dönmeli).
2. Sorun yoksa **3 PC, bir hafta**; sonra 15 PC. Yıl boyunca overlay ve Defender indirme boyutu sunucuda izlenir (tanımlar eskidikçe büyür).
3. Herhangi bir PC'de mavi ekran, açılış döngüsü veya kanarya hatası → o PC'de `freeze teardown` yapılır ve dondurmasız kullanılır, sorun kaydedilir. Sorun birden çok PC'de çıkarsa Aşama 2 durdurulur.

#### Öğrenci klasörü (kalıcı, boyutu kurulumda sabit)

Öğrencinin kaydettiği dosyaların silinmediği tek yer. Varsayılan sınır **1 GB** (2026-12-16: **yalnız `freeze setup` kurulumunda belirlenir**, sonradan canlı boyutlandırma yapılmaz).

- **Neden sanal disk:** Windows'un istemci sürümlerinde klasör başına kota yok (NTFS kotası birim ve kullanıcı bazlı; klasör kotası yalnız Windows Server FSRM'de). Bu yüzden sınır fiziksel: `LabVeri` bölümünde **sabit boyutlu VHDX**. Dolunca Windows normal "disk dolu" uyarısını verir.
- **Nasıl görünür:** servis açılışta, oturum açılmadan önce VHDX'i bağlar (`AttachVirtualDisk`, virtdisk API) ve **`O:` "Ödevlerim"** sürücüsü olarak gösterir; masaüstüne ve Belgeler'e kısayol. UWF birim bazında çalıştığı için `O:`'ya yazılanlar overlay'e değil doğrudan diske gider. (Pilotta doğrulanır.)
- **Boyut kuralı:** VHDX boyutu (`1 GB`, `2 GB`…) yalnız kurulumda (`freeze setup --folder-size`) oluşturulur; çalışma sırasında açık dosya tutamaçlarıyla çakışmamak için canlı `ExpandVirtualDisk` yapılmaz.
- **Sunucuda:** her kartta doluluk (ör. 120 MB / 1 GB); `elabctl folder status|clear`. Dönem sonu temizliği tek komutla (onaylı, audit'li).
- **Güvenlik:**
  - Tek kalıcı alan olduğu için zararlı yazılımın sağ kalabileceği tek yer de burası. Öğrenci hesabı için `O:`'da **çalıştırma izni kaldırılır** (NTFS `Execute` reddi; Education'da AppLocker yol kuralıyla pekiştirilir). Defender bu sürücüyü de tarar.
  - Tek ortak hesap olduğu için her öğrenci diğerinin dosyasını görebilir/silebilir. Öneri: şube alt klasörleri (ör. `O:\9-A`). Aşama 4'teki dosya gönderme/toplama `O:`'yu kullanmaz (2026-12-15 kararı); öğretmen klasörü kendisi seçer.

#### UWF olmayan PC'ler
Yedek dondurma yöntemi yoktur (2026-12-15 kararı; profil sıfırlama gibi kısmi çözümler "dondurma var" yanılgısı yarattığı için alınmadı). Pro / Pro Education PC'de veya UWF'nin sorun çıkardığı PC'de dondurma, `LabVeri` ve `O:` yoktur; kartta gri "Dondurma yok" görünür, dondurma komutları bu PC için "desteklenmiyor" döner. Kilit, mesaj, izleme, güç, WoL ve güncelleme normal çalışır.

#### Kurcalamaya karşı
UWF'yi her yönetici kapatabilir (parola koruması yok) ve öğrenci hesabı yönetici kalır (2026-12-15 kararı). Bu yüzden amaç engellemek değil, **öğretmenin mutlaka görmesi ve tek tıkla düzeltmesi** (2026-12-15 kararı).

**Tespit (istemci):**
- Servis UWF durumunu (`UWF_Filter`: şimdiki ve sonraki açılış) her 15 sn'de bir okur. Değişiklik görür görmez beklemeden `freeze_state` olayı gönderir (ping'i beklemez). *(Kodda, 2026-12-22: durum art arda 20 kez, yani yaklaşık 5 dk okunamazsa 5 dk'da bir denenir; okunabildiği ilk anda ve "UWF Kur" / dondurma komutunda 15 sn'ye döner.)*
- Değişikliği ELab'ün kendisi yapmadıysa (öğretmenin `freeze off`'u, güncelleme akışı, `servicing` dışında) **izinsiz** olarak işaretler.
- Yakalanan durumlar: "sonraki açılışta kapalı" (`uwfmgr filter disable`, henüz yeniden başlatılmadı), "şu an kapalı" (yeniden başlatılmış, PC korumasız), korunan birimlerden `C:`'nin veya dondurulması seçilmiş bir ek birimin ELab dışında çıkarılması, kalıcı overlay'in açılması, kanarya hatası.
- Öğrenci servisi de durdurursa: o oturumdaki değişiklik overlay'de olduğu için yeniden başlatmada geri döner, servis açılışta yine çalışır ve "şu an kapalı" durumunu bildirir. Bu arada kart "istemci kapatıldı" uyarısı verir.

**Uyarı (öğretmen uygulaması):**
- İlgili makinenin kartı **kırmızı çerçeve + kilit-açık simgesi + "Dondurma kapatıldı"** olur; altında ne zaman tespit edildiği ve kaç açılıştır korumasız olduğu yazar (ör. "14:32'den beri · 2 açılış").
- Ana ekranın üstünde kapanmayan kırmızı şerit: "2 PC'de dondurma kapalı: PC-04, PC-13 · Hepsini yeniden dondur".
- Tepsi simgesi kırmızıya döner; Windows bildirimi gösterilir (pencere küçültülmüş olsa da).
- **Uyarı "okundu" diye kapatılamaz.** UWF pasif olduğu sürece kalır: öğretmen o an görmese de sonradan açtığında görür. Durum sunucuda `clients.json`'a yazılır; sunucu kapatılıp açılsa veya PC çevrimdışı olsa da uyarı kaybolmaz.
- Uyarı yalnız istemci "şimdiki ve sonraki açılış: açık" ve kanarya `ok` bildirdiğinde kendiliğinden kalkar. Tespit, öğretmen müdahalesi ve düzelme zamanı audit'e yazılır.
- Öğretmenin kendi bilerek yaptığı `freeze off` kırmızı değil gri "Çözük (öğretmen)" görünür; o da UWF açılana kadar kartta kalır.

**Yeniden dondurma (tek tık):** kartta veya şeritte "Yeniden dondur" → onay penceresi iki seçenekle:
- **Şimdi:** `freeze on` + hemen yeniden başlatma (öğrencinin açık çalışması kaybolur). Açılışta kanarya ile doğrulanır.
- **Ders sonunda:** `freeze on` yalnız sonraki açılış için; kart turuncu "sonraki açılışta düzelecek" olur, doğrulanana kadar uyarı kalır.
- Pencere şunu da söyler: "Dondurma kapalıyken yapılan değişiklikler (ör. kurulan program) diske kalıcı yazılmış olabilir; yeniden dondurmak bunları geri almaz." Korumasız geçen açılış sayısı 0 ise ("sonraki açılışta kapalı" aşamasında yakalandıysa) hiçbir şey kalıcı olmamıştır; pencere bunu da belirtir.
- PC çevrimdışıysa (öğrenci servisi kalıcı kapatmış olabilir) düğme "PC'ye ulaşılamıyor — ELab çalışmıyor olabilir" der; uyarı kalır, öğretmen PC başına gidip kontrol eder.

- **Sunucu arayüzü:** her kartta dondurma simgesi (donuk / çözük (öğretmen) / **kapatıldı (izinsiz, kırmızı)** / bakımda / sonraki açılışta değişecek / doğrulanamadı), "Dondur / Çöz / Yeniden dondur" düğmeleri, toplu uygulama, isteğe bağlı otomatik yeniden başlatma.
- **Güvenlik:** çözme ve klasör temizleme yüksek etkili işlem → onay penceresi, `--dry-run`, audit.

### Aşama 3 — Kısıtlamalar: USB depolama engelleme, interneti kapatma ve site engelleme (2026-12-15)

Üçü de **Pro baskısında da çalışır** (Education / UWF gerektirmez); **Aşama 3'te kalır** (2026-12-15 kararı; öne çekilmez). Üçünün de **varsayılanı serbest**: yalnız öğretmen açtığında başlar, öğretmen kapatana kadar sürer. Ortak ilkeler:
- **Ayar sunucuda tutulur**, PC başına / grup / tümü için. İstemci son ayarı `%ProgramData%\ELabIstemci\policy.json`'a yazar (dosya UWF istisna listesinde). Servis **her açılışta, öğrenci oturumu açılmadan önce** USB ve internet ayarlarını bu dosyadan uygular (site engelinde `hosts` dosyası UWF'ye commit edildiği için açılışta yeniden yazılmaz, aşağıda); sunucuya bağlanınca sunucudaki değer yereli ezer (`config`). UWF açıkken yapılan kayıt defteri / WFP değişiklikleri overlay'e gittiği için yeniden başlatmada silinir; bu yüzden USB ve internette her açılışta yeniden uygulama zorunlu.
- **Öğrenci yönetici olduğu için** amaç engellemenin yanında **görmek ve düzeltmek**tir (dondurmadaki gibi): servis USB ve internet ayarlarının yerinde olduğunu 15 sn'de bir denetler; ELab dışında değiştirilmişse hemen geri uygular, kartta uyarı ve audit kaydı oluşturur. Site engellemede (hosts) bu denetim yoktur; dosya UWF'ye commit edildiği için yeniden başlatmada kendiliğinden düzelir (aşağıda). Servis durdurulursa mevcut "istemci kapatıldı" uyarısı çıkar.
- **Önceki durum kaydı:** her kısıtlama ilk açıldığında değiştirdiği ayarların önceki değerlerini `restrict-state.json`'a (ve hosts için `hosts.orijinal`'e) yazar. `freeze setup`'a bağlı değildir, dondurması olmayan PC'de de çalışır.
- **Kaldırmada geri alınır:** ELab hangi yoldan kaldırılırsa kaldırılsın WFP filtreleri, USB ilkesi/sürücü ayarları ve hosts eski haline döner (§10 "Kaldırma"); kalıcı WFP kuralı geride kalmaz.
- Kod: `client/src/restrict/` (`usb`, `internet`, `hosts`); Win32 çağrıları `src/win/` içinde.

#### USB depolama engelleme

**Varsayılan: USB serbest (2026-12-15 kararı).** ELab kurulumda ve normalde USB'ye hiç dokunmaz. Engel **yalnız öğretmen uygulamadan "USB belleği engelle"yi açtığında** başlar ve **öğretmen kapatana kadar** sürer (öğretmen uygulaması kapatılsa, PC yeniden başlatılsa da; servis her açılışta uygular). Öğretmen kapatınca hemen kalkar. Anahtar kartta ve toplu menüde (seçili PC'ler / tümü); kartta engel açıkken küçük USB-yasak simgesi görünür.

**Engellenince ne olur:** öğrenci USB bellek, USB harici disk veya USB kart okuyucu takarsa **Gezgin'de hiç görünmez**, sürücü harfi almaz, dosya açılamaz/kopyalanamaz. Telefonlar dosya aktarımı (MTP) için de görünmez.

**Etkilenmeyenler:** USB klavye, fare, yazıcı, web kamerası, kulaklık/hoparlör, grafik tablet (bunlar depolama sınıfı değil).

**Nasıl (katmanlı, biri atlatılsa diğeri tutar):**
1. **Windows çıkarılabilir depolama ilkesi:** `HKLM\SOFTWARE\Policies\Microsoft\Windows\RemovableStorageDevices` altında "tüm çıkarılabilir depolama: erişimi reddet" (`Deny_All=1`) ve taşınabilir aygıtlar (WPD/MTP) için okuma/yazma reddi. Aygıt bağlansa bile okunamaz, yazılamaz.
2. **USB depolama sürücülerini kapatma:** `USBSTOR` ve `UASPStor` hizmetlerinin başlangıç türü `4` (devre dışı). Yeni takılan bellek sürücü yüklenmediği için birim olarak hiç oluşmaz.
3. **Takılma anında devre dışı bırakma:** servis aygıt eklenme bildirimini dinler (`CM_Register_Notification`); takılan aygıt USB depolama sınıfındaysa (`BusType = USB`, disk / WPD) aygıt örneğini hemen devre dışı bırakır (SetupAPI `DICS_DISABLE`). Sürücü zaten bellekte yüklüyse 2. adımın tek başına yetmeyeceği durum için; pilotta hangisinin gerektiği ölçülür.
4. **Özellik açıldığında takılı olan aygıtlar:** çıkarılır (`CM_Request_Device_EjectW`); açık dosya yüzünden çıkarılamazsa devre dışı bırakılır. Öğretmene "PC-07: takılı USB çıkarıldı" bilgisi gider.

**Kapatınca:** ilke kaldırılır, sürücü başlangıç türleri eski değerine (`3`) döner, devre dışı bırakılan aygıtlar yeniden etkinleştirilir. Önceki değerler `%ProgramData%\ELabIstemci\restrict-state.json`'da tutulur; dosyayı USB engeli **ilk kez açılırken** kısıtlama modülü oluşturur (`freeze setup`'a bağlı değil, Pro'da da çalışır). Takılı bellek görünmezse öğrenci çıkarıp yeniden takar.

**Öğretmenin kendi USB'si (yapılmadı):** kartta "Bu PC'de USB'ye izin ver: 30 dk / ders sonuna kadar". Süre dolunca engel kendiliğinden geri gelir; izin audit'e yazılır.

**Bildirim (yapılmadı):** öğrenci engelli PC'ye USB takınca istemci `restrict_event` gönderir; kartta 10 dk görünen sarı "USB takıldı (engellendi) 10:42" etiketi çıkar. Aygıtın yalnız türü ve markası/modeli gönderilir (seri numarası gönderilmez); geçmiş tutulmaz, audit'te yalnız sayı.

**Kurcalama:** ilke değeri, `USBSTOR`/`UASPStor` başlangıç türü 15 sn'de bir okunur; değişmişse geri yazılır ve kartta turuncu "USB engeli kurcalandı" uyarısı çıkar (`usb_tamper`, okundu sayılana kadar kalır; dondurmadaki kırmızı uyarıdan hafif, çünkü servis kendiliğinden düzeltir). Bir komut veya acil panel işlemi sürerken USB, internet, site ve dondurma denetimi o turda atlanır; yoksa denetçi yeni kaldırılan engeli geri koyabilirdi.

**Engelleyemedikleri (README'de yazılır):** BIOS'tan USB ile önyükleme; telefonla internet paylaşımı (USB ağ kartı, depolama değil; "İnterneti kapat" açıkken o da kapanır); Bluetooth ile dosya gönderme; e-posta/bulut ile dosya taşıma.

**Pilot:** USB bellek, USB harici disk (Windows'un "sabit disk" gösterdiği türden), USB kart okuyucu ve Android telefon (MTP) ile: engelliyken Gezgin'de görünmemeli; klavye/fare/kamera çalışmaya devam etmeli; engel açıkken yeniden başlatınca (UWF açık) engel sürmeli; regedit ile `USBSTOR` değiştirilince 15 sn içinde geri gelmeli ve uyarı çıkmalı; kapatınca bellek yeniden takılınca görünmeli.

#### İnternet erişimini kapatma (yerel ağ açık kalır)

**Ne yapar (2026-12-15 kararı):** öğretmen "İnterneti kapat"ı açınca öğrenci PC'si **dış ağa (WAN, internet) çıkamaz**; **yerel ağ açık kalır**. Yerel ağın kapanması öğretmen PC'siyle bağlantıyı da koparırdı (kilit, mesaj, küçük resim, komutlar çalışmazdı); bu yüzden yalnız internet kapatılır. Bu anahtar yalnız aç/kapat'tır; belirli siteleri engellemek ayrı özelliktir (aşağıda "Site engelleme (hosts dosyası)").

**Varsayılan: internet açık.** ELab normalde ağa dokunmaz. Engel öğretmen açtığında başlar, **öğretmen kapatana kadar** sürer (öğretmen uygulaması kapatılsa, PC yeniden başlatılsa da); kapatınca hemen kalkar. Anahtar kartta ve toplu menüde (seçili PC'ler / tümü); kartta engel açıkken "internet yok" simgesi görünür.

**Açık kalan (yerel) trafik:**
- Loopback (`127.0.0.0/8`, `::1`).
- Özel adres aralıkları: `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, link-local `169.254.0.0/16` / `fe80::/10`, IPv6 ULA `fc00::/7`.
- Yayın ve çok noktaya yayın (WoL aktarma, keşif `discover` UDP 7444, DHCP, ARP/ND).
- Öğretmen PC'sinin adresi, hangi aralıkta olursa olsun (FATİH'te farklı VLAN/alt ağ olabilir, §4) her zaman açık.
- Okulun DNS sunucusu yerel ağdaysa açık (ad çözümü çalışır ama internetteki adrese bağlanılamaz).

**Kapanan:** yukarıdakiler dışındaki tüm çıkış (IPv4 ve IPv6 genel adresler), her ağ kartında: kablolu, Wi-Fi ve telefonla paylaşım (USB/Wi-Fi tethering) dahil.

**Nasıl:** Windows Filtering Platform (WFP) — Windows güvenlik duvarının altyapısı — kullanıcı kipinden (`FwpmFilterAdd0`, sabit GUID'li kendi sağlayıcı ve alt katmanımız; çekirdek sürücüsü yazılmaz). Kurallar aynı alt katmanda açık **ağırlık sırasıyla** eklenir (2026-12-16):
1. **En yüksek ağırlık (`PERMIT`):** Loopback (`127.0.0.0/8`, `::1`) + öğretmen PC adresi (`7443/tcp`, `7444/udp`, `7445/udp`).
2. **Yüksek ağırlık (`BLOCK`):** Tespit edilen veya ayarlardan girilen okul proxy `adres:port`'u (özel IP aralığında olsa bile aşağıdaki yerel ağ iznini ezer).
3. **Orta ağırlık (`PERMIT`):** Özel adres aralıkları (`10/8`, `172.16/12`, `192.168/16`, link-local, ULA) + DHCP / yayın / çok noktaya yayın.
4. **En düşük ağırlık (`BLOCK`):** Kalan tüm giden IPv4 ve IPv6 bağlantıları.

Kurallar oturum içinde servis durdurulmasına karşı kalıcı bayrakla (`FWPM_FILTER_FLAG_PERSISTENT`) eklenir. Kaldırma, `teardown` ve acil durum paneli `restrict-state.json` eksik/bozuk olsa bile ELab'ün sabit GUID'li sağlayıcı/alt katmanını doğrudan temizler.

**Okul proxy'si (FATİH'te olabilir, §4):** servis sistem proxy ayarını ve WPAD/PAC yapılandırmasını okur (Aşama 0 `netcheck` de raporlar) ve 2. sıradaki yüksek ağırlıklı `BLOCK` kuralıyla engeller. Varsayılan ağ geçidinin DHCP/DNS işleri etkilenmez.

**Bakım modu ve güncelleme ile ilişkisi:** `freeze servicing` Windows Update için internet ister; bakım modu süresince engel geçici kalkar, bitince geri gelir. ELab istemci güncellemesi öğretmen PC'sinden (yerel ağ) geldiği için etkilenmez.

**Defender tanımları:** internet kapalıyken Defender tanımları inmez; engel uzun süre (ör. günler boyu) açık kalırsa koruma eski tanımlarla çalışır. Dondurmalı PC'de her açılışta tanımlar zaten overlay'e yeniden indiği için engelin kalkması yeterlidir. README'de not olarak yazılır; kartta engelin kaç saattir açık olduğu görünür.

**Kalıcılık:** UWF açılışta WFP kurallarını da sildiği için servis açılışta `policy.json`'dan yeniden kurar (açılış ile servis başlangıcı arasındaki birkaç saniyelik boşluk kabul edilir; öğrenci oturumu servis hazır olduktan sonra açılır). Öğretmen kapatınca ELab'ün eklediği tüm WFP kuralları silinir.

**Öğrenci ne görür:** tarayıcıda "internet bağlantısı yok" sayfası; engel açıldığında ekran köşesinde bir kez 5 sn'lik bildirim: "İnternet öğretmen tarafından kapatıldı". Yerel ağdaki paylaşımlar ve ELab çalışmaya devam eder.

**Öğretmen ne görür:** kartta "internet kapalı" simgesi. Hangi sitelere girilmeye çalışıldığı izlenmez, kaydedilmez (KVKK).

**Kurcalama:** 15 sn'de bir ELab'ün WFP kurallarının yerinde olduğu denetlenir; eksik veya değişmişse geri kurulur, kartta turuncu "İnternet engeli kurcalandı" (`internet_tamper`).

**Engelleyemedikleri (README'de yazılır):** yerel ağdaki başka bir makine üzerinden internete çıkma (ör. yerel ağda öğrencinin kurduğu proxy; okul ağının sorumluluğu); proxy'nin otomatik bulunamadığı ağda okul proxy'si (pilotta kontrol edilir; bulunamazsa öğretmen proxy adresini ayarlardan elle girer); ELab çalışmayan bir işletim sistemiyle (USB önyükleme) açılış.

**Güvenlik notları:** kural kümesi yalnız ELab'ün kendi WFP sağlayıcı/alt katman kimliği altında tutulur, başka yazılımların (Defender güvenlik duvarı) kurallarına dokunulmaz; öğretmen PC adresi sunucudan imzalı `config` ile gelir, öğrenci tarafında değiştirilemez; açma/kapatma audit'li.

**Pilot:** engel açıkken Chrome/Edge/Firefox'ta internet siteleri açılmamalı, `ping 8.8.8.8` ve IPv6 genel adres başarısız olmalı; öğretmen PC'sinden kilit, mesaj, küçük resim, WoL çalışmaya devam etmeli; yerel ağ paylaşımı açılmalı; okul ağında proxy varsa proxy üzerinden de çıkılamamalı; telefonla paylaşımda da internet olmamalı; öğrenci `netsh`/güvenlik duvarıyla kural silince 15 sn içinde geri gelmeli ve uyarı çıkmalı; yeniden başlatmadan sonra engel sürmeli; kapatınca internet hemen gelmeli; `freeze servicing` sırasında Windows Update inebilmeli.

#### Site engelleme (hosts dosyası)

**Ne yapar (2026-12-15 kararı):** öğretmenin listesindeki sitelere öğrenci PC'lerinden girilemez. Yöntem Windows'un `hosts` dosyası (`C:\Windows\System32\drivers\etc\hosts`): listedeki her ad için `0.0.0.0 ad` ve `:: ad` satırı yazılır, tarayıcı siteye bağlanamaz. Varsayılan **kapalı**; öğretmen açar, öğretmen kapatana kadar sürer.

**Kim yazar:** SYSTEM olarak çalışan servis. Öğrenci oturumundaki yardımcı zaten standart kullanıcı jetonuyla çalışır ve hosts dosyasına dokunmaz.

**Öğretmen listeyi nasıl görür ve yönetir:**
- **Ayarlar → "Engelli siteler" sayfası:** laboratuvarın tek listesi tablo olarak görünür: site adı ve eklendiği tarih. Arama kutusu, "Ekle" (tek satır veya çok satır yapıştırma), satır başına "Sil", "Tümünü temizle" (onaylı). Hazır paket yoktur (2026-12-15 kararı); siteleri öğretmen kendisi girer. hosts joker karakter (`*.`) desteklemediği için alt alan adları ayrı satır olarak girilmelidir (ör. `m.youtube.com`); ekleme penceresi bunu bir satırla hatırlatır. **`www.` eşi otomatik (2026-12-19 öğretmen kararı):** `oyun.com` girilince hosts'a `www.oyun.com` da yazılır, `www.oyun.com` girilince `oyun.com` da (`expand_hosts_names`); listede tek satır görünür.
- **Dışa / içe aktar:** liste düz `.txt` (satır başına bir site) olarak kaydedilir ve başka laboratuvara aktarılır.
- **Uygulama:** kartta ve toplu menüde "Site engelini uygula" anahtarı (seçili PC'ler / tümü). Listedeki değişiklik, engeli açık olan çevrimiçi PC'lere hemen gönderilir; çevrimdışı PC bağlandığında alır.
- **Kartta:** engel açıksa "🚫 12 site" simgesi. PC'nin ayrıntı panelinde o PC'ye **uygulanmış liste sürümü** ve durumu: "Uygulandı (sürüm 7, 10:42)" / "Bekliyor (PC çevrimdışı)" / "Eski sürüm". İstemci her yazmadan sonra uyguladığı sürüm numarasını bildirir.
- **"Kontrol et" düğmesi (isteğe bağlı, otomatik değil):** öğretmen basınca istemci hosts dosyasındaki ELab bölümünü okuyup listeyle karşılaştırır; farklıysa "Öğrenci değiştirmiş — Yeniden yaz" seçeneği çıkar. Periyodik denetim yoktur.
- CLI: `elabctl sites list` (listeyi gösterir), `elabctl sites status [hedef]` (PC başına uygulanan sürüm).

**Nasıl yazılır (UWF ile):**
1. Site engeli o PC'de **ilk kez açılırken** servis hosts dosyasının özgün halini `%ProgramData%\ELabIstemci\hosts.orijinal`'e kaydeder (istisna klasörü, kalıcı). Bu `freeze setup`'a bağlı değildir; dondurması olmayan Pro PC'de de aynı şekilde çalışır. Dosya zaten varsa üzerine yazılmaz.
2. Engel açılınca veya liste değişince servis hosts dosyasını **baştan yazar**: özgün içerik + `# ELab başla` … `# ELab bitir` bölümü. Öğrencinin o oturumda dosyaya eklediği satırlar böylece atılır.
3. UWF açıksa yalnız bu dosya **commit** edilir (`UWF_Volume.CommitFile`): overlay'deki başka hiçbir şey kalıcı olmaz, yeniden başlatma gerekmez. UWF kapalıysa normal yazma zaten kalıcıdır.
4. Windows DNS önbelleği temizlenir (`DnsFlushResolverCache`). **Açık sekmede anında etki (2026-12-19 öğretmen kararı):** yeni engellenen adlar hosts yazılmadan önce çözülür (en çok 128 ad, 3 sn), yazmadan sonra bu IPv4 adreslerine açık TCP bağlantıları `SetTcpEntry(DELETE_TCB)` ile kesilir; sekme yeniden bağlanırken hosts'u okur. Engel açıkken Chrome/Edge'e `QuicAllowed=0` + `DnsOverHttpsMode=off`, Firefox'a `DNSOverHTTPS\Enabled=0` ilkesi yazılır (QUIC/UDP oturumu kesilemez, DoH hosts'u atlar); engel kapanınca yalnız bizim yazdığımız değerler silinir. IPv6 bağlantılar kesilemez (API yok). Aynı CDN adresini paylaşan başka siteler bir kez yeniden bağlanır.
5. Engel kapatılınca dosya yalnız özgün içerikle yazılır ve yine commit edilir.

**Açılışta yeniden yazma ve periyodik denetim yok (2026-12-15 kararı):** commit edilmiş dosya donuk diskin parçasıdır. Öğrenci (yönetici) hosts dosyasını değiştirirse değişiklik overlay'de kalır ve **yeniden başlatınca dosya engelli haline döner**. Dondurma kapalı PC'de öğrencinin değişikliği kalıcı olabilir; öğretmen "Kontrol et" ile görür.

**Kaldırma:** `freeze teardown` ve ELab'ü kaldırma (hangi yoldan olursa olsun), hosts dosyasını `hosts.orijinal` içeriğine döndürür (§10 "Kaldırma").

**Güvenlik notları:** listeye yalnız alan adı girilebilir (harf, rakam, `-`, `.`; Türkçe karakterli ad punycode'a çevrilir; en çok 253 karakter; IP adresi, boşluk, `#`, satır sonu reddedilir). Servis hosts dosyasına yalnız `0.0.0.0` / `::` satırı yazar; böylece listeye sızdırılmış bir girdiyle siteyi başka adrese yönlendirme (ör. sahte banka sayfası) yapılamaz. Liste en çok 5000 satır. Liste değişiklikleri audit'li; MCP listeyi düzenleyemez, yalnız engeli açıp kapatabilir.

**Engelleyemedikleri (README'de yazılır):**
- Okulda tarayıcı **proxy** kullanıyorsa adı PC değil proxy çözer, hosts okunmaz; bu ağlarda site engelleme çalışmaz (Aşama 0 `netcheck` raporlar, kartta uyarı).
- Tarayıcının "güvenli DNS" (DoH) ayarı bazı durumlarda hosts'u atlayabilir; pilotta denenir, gerekirse Chrome/Edge/Firefox ilkesiyle DoH kapatılır.
- VPN, web proxy siteleri, doğrudan IP adresiyle erişim; listede olmayan alt alan adları.
- Defender, Microsoft/Google gibi bazı alan adlarının hosts ile yönlendirilmesini "HostsFileHijack" olarak işaretleyebilir; pilotta denenir.

**Pilot:** engel açıkken listedeki site Chrome/Edge/Firefox'ta açılmamalı; liste değişince 2 dk içinde etkili olmalı; öğrenci hosts'u düzenleyip yeniden başlatınca engel geri gelmeli ve öğrencinin satırları kalmamalı; commit sırasında öğrencinin başka dosyaları kalıcı olmamalı; "Kontrol et" değişikliği göstermeli; kapatınca siteler açılmalı; kartta uygulanan sürüm doğru görünmeli.

### Aşama 4 — Dosya gönderme ve toplama (2026-12-15)

Dosya dağıtımı, toplama ve tek PC dosya aktarımı öğretmenin ders akışına göre tasarlandı.

**Kararlar (2026-12-15):**
- **Aşama 4'te** kalır.
- **Yalnız öğretmen** gönderir ve alır. Öğrenci dosya gönderemez: öğrenci tarafında düğme yoktur, protokolde öğrencinin kendiliğinden dosya gönderebileceği bir mesaj yoktur (aşağıda "Protokol").
- Öğretmen **her klasöre** gönderebilir, **her klasörden** alabilir. `O:` ("Ödevlerim") bu işler için kullanılmaz; varsayılan hedef yoktur, öğretmen klasörü kendisi seçer.
- **Otomatik toplama yoktur:** "X dakikada bir topla" gibi bir özellik yok. Toplamayı her zaman öğretmen başlatır.

#### Klasör yolları
- Öğretmen yolu kısaltmayla ya da tam olarak yazar: `Masaüstü\Sınav`, `Belgeler\Excel`, `İndirilenler`, `D:\Ders`.
- Kısaltmalar **her PC'de o an oturumu açık yerel kullanıcıya göre** çözülür. Öğrenci hesaplarının adı PC'den PC'ye değişse de (ör. `LAB5-OGRENCI01`, `LAB5-OGRENCI02`) `Masaüstü` her PC'de doğru yerel profil yolunu bulur (`WTSQueryUserToken` + `SHGetKnownFolderPath`). **OneDrive kapsam dışıdır** (2026-12-16 kararı). Oturum açık değilse kısaltmalı iş "oturum yok" diye bekler.
- Hedef klasör yoksa oluşturulur.
- **Sistem klasörlerine yazılamaz (2026-12-15 kararı: öğretmen oraya dosya göndermez):** `C:\Windows`, `C:\Program Files`, `C:\Program Files (x86)`, `C:\ProgramData` hedef olarak reddedilir (gönderimde de tek PC penceresinde de). Böylece yanlış tıklama ya da ele geçirilmiş bir yönetim aracı sistem dosyasının üzerine yazamaz.
- **Hiç erişilemeyen yer:** `C:\ProgramData\ELabIstemci\` (istemci anahtarları, `policy.json`): buradan okunamaz da.

#### Tek pencere (2026-12-22 kararı)
Gönderme, toplama ve tek PC aktarımı ayrı pencereler değil, **tek pencerededir** (`server-ui/src/file_manager.rs`):
- Üstte üç iş ayrıdır: **Sınıfa gönder**, **Sınıftan topla**, **Tek bilgisayar**. Alt satır düğmenin ne yapacağını ya da neyin eksik olduğunu yazar; aktarım sürerken hız, miktar ve (göndermede) kalan süre, bitince sonuç görünür.
- **Sınıfa gönder:** solda öğretmen PC'sinin klasörleri gezilir (yanda Masaüstü, Belgeler, İndirilenler ve diskler), altında gönderilecekler listesi durur. İşaretlenen dosya ve klasörler bu listeye girer ve klasör değişse de kalır; Windows Gezgini'nden de sürüklenebilir. Sağa sürüklenen hemen gönderilir. Dosya/klasör seçme penceresi kullanılmaz (2026-12-22 kararı: klasörler pencerenin içinde görünür). Aynı adlı ikinci öğe eklenmez. Boyut sınırı yoktur; süren gönderim "Gönderimi durdur" ile kesilir. Sağda hedef klasör (`Masaüstü` hazır gelir, son kullanılanlar düğme olur, elle yazma yalnız "Başka klasör…" ile açılır) ve PC listesi vardır; her PC'nin yüzdesi, sonucu ya da hata nedeni kendi satırındadır. Kapalı PC'ler tek satırda toplanır.
- **Tek bilgisayar:** solda öğretmen PC'sinin diski (Masaüstü'nde açılır; geri/ileri/yukarı, yol, arama, sıralama, çoklu seçim), sağda o PC'nin diski (klasöre girme, yeni klasör, yeniden adlandırma, silme). Sürükle-bırak iki yönde ve Windows Gezgini'nden sağa çalışır.
- **Sınıftan topla:** solda klasör, kayıt yeri (Windows'un klasör seçme penceresinden), klasörlerin adı (bilgisayar adıyla / öğrenci adıyla, altında örneğiyle), kaydet uyarısı ve kilit seçimi, sağda PC listesi vardır; dosya türü sorulmaz, program ve kısayol dışındaki her dosya alınır (tür süzgeci yalnız `elabctl`'de), atlanan program/kısayol sonuçta not olarak yazar; "İçine bak" bir PC'nin o klasörünü açar.
- Bir PC'de hata olursa "Başarısızlara yeniden gönder" yalnız o PC'lere, yalnız eksik dosyaları gönderir.
- Klasör eşitleme ve uzaktan dosya düzenleme yoktur.

#### 1. Dosya gönder
- Dosya ve/veya klasör seçilir, hedef klasör ve PC'ler belirlenir, "Gönder" denir. Tek seferde en çok 500 dosya; boyut sınırı yoktur (2026-12-23 kararı). Dosyalar belleğe alınmadan 1 MB'lık bloklarla diskten okunur. `Hello`'da `large_files` bildirmeyen eski istemciye 200 MB'tan büyük dosya gönderilmez, güncellenmesi istenir.
- **Durdurma:** "Gönderimi durdur" kalan dosyaları keser; öğrenci PC'si yarım dosyayı siler, tamamlananlar kalır. "Başarısızlara yeniden gönder" yalnız eksikleri yollar.
- **Var olan dosya:** "üzerine yaz / atla / yeni adla kaydet" hedef klasörün altında bir kez seçilir (varsayılan: yeni adla kaydet), hepsine uygulanır. Eski istemci yalnız üzerine yazabildiği için diğer seçeneklerde güncellenmesi istenir. Hedef klasör gönderimden önce boşaltılmaz (2026-12-15 kararı).
- Sunucu son gönderimi (klasör, dosya adları, PC'ler) hatırlar; "Topla" penceresi bunları hazır getirir.
- **Taşıma:** 3 veya daha fazla PC'ye giden 5 MB'tan büyük gönderim `crates/stream` içindeki **blok bazlı güvenilir çok noktaya yayın** kipini kullanır (1–4 MB RaptorQ kaynak blokları, AES-256-GCM, blok bazlı bitmap NACK/tamamlama TLS'ten, en yavaş PC'nin disk yazma hızına göre hız sınırı/backpressure — 1b'deki kayıplı gerçek zamanlı video akışından ayrıdır). Örneğin 15 PC'ye 500 MB ağdan tek kez gider. Daha küçük gönderimler ve çok noktaya yayının çalışmadığı ağ, TLS toplu veri kuyruğundan 16 KB parçalarla gider. Kilit, mesaj gibi komutlar aktarım sürerken bekletilmez.
- **Ekran yayınıyla aynı anda:** öğretmen ekranı yayınlanırken çok noktaya yayınla dosya da gönderilirse yayın önceliklidir; dosya aktarımı kalan banda göre hız sınırıyla (pacing) gider, yayın takılmaz.
- Her dosya SHA-256 ile doğrulanır. Dosya geldikçe aynı klasörde geçici adla diske yazılır, doğrulanınca yeniden adlandırılır; yarım dosya kalmaz.
- `.exe .msi .bat .cmd .ps1 .vbs .js .lnk .scr` gönderilirken onay penceresi çıkar.

#### 2. Topla
Kayıtlı "ödev işlemi" tanımı yoktur (2026-12-15 kararı); her toplamada pencere doldurulur, son gönderimin değerleri hazır gelir.
- Araç çubuğunda "Topla" penceresi:
  - **Öğrenci PC'sindeki klasör** (ör. `Masaüstü\Sınav`; son gönderimin klasörü hazır gelir).
  - **Toplanacak dosyalar:** `*.*` / `*.docx;*.xlsx` / "son gönderilen dosyalar".
  - **Öğretmen PC'sindeki kayıt yeri:** varsayılan `Belgeler\ELab\Toplanan`.
  - **Klasör adlandırma:** PC adına göre / öğrencinin klasörüne göre (aşağıda).
  - PC'ler: seçili / tümü.
- İki seçenek:
  - **"Önce kaydet uyarısı"** (varsayılan açık): öğrencilere "Çalışmanı kaydet, 30 sn sonra toplanacak" mesajı gider, geri sayım biter, sonra toplanır. Word'de açık kalmış kaydedilmemiş değişikliğin kaybolmaması için.
  - **"Topladıktan sonra kilitle":** sınav sonu için.
- **"Topladıktan sonra öğrenciden sil"** seçeneği vardır, varsayılanı kapalıdır. Açılırsa bir dosya yalnız öğretmen PC'ye ulaşıp SHA-256 ile doğrulandıktan sonra silinir; doğrulanmayan dosya öğrencide kalır.
- Toplanan dosyaların içeriği hiçbir yerde açılmaz, yalnız kopyalanır.

#### Toplananların adlandırılması
Her toplama, kaynak klasörün adıyla (ör. `Sınav`, `Excel`) ve **tarih-saatli ayrı klasöre** iner; hiçbir dosyanın üzerine yazılmaz, aynı PC'yi kullanan şubeler karışmaz. Seçenek (Topla'da "Klasörler"): **"Bilgisayar adıyla"** veya **"Öğrenci adıyla"**.

Bilgisayar adıyla:
```
Toplanan\Excel\2026-12-15 10.40\
   PC-01\tablo.xlsx
   PC-02\tablo.xlsx
   _liste.csv
```

Öğrenci adıyla: öğrenci, seçilen klasörün içinde kendi adıyla bir klasör açar (`Masaüstü\Sınav\Ahmet Yılmaz\cevap.docx`); toplamada bu ad klasörleri doğrudan alınır, araya PC adı girmez:
```
Toplanan\Sınav\2026-12-15 10.40\
   Ahmet Yılmaz\cevap.docx
   Ayşe Kaya\cevap.docx
   _adsız\PC-05\cevap.docx
   _liste.csv
```

| Durum | Ne olur |
|---|---|
| İki PC'de aynı ad | `Ahmet (PC-03)` ve `Ahmet (PC-07)` diye ayrı klasörler |
| Öğrenci ad klasörü açmamış, dosyayı doğrudan `Sınav`'a koymuş | `_adsız\<PC adı>\` altına iner, sonuç listesinde sarı uyarı |
| Bir PC'de birden fazla ad klasörü | Hepsi ayrı alınır; `_liste.csv` aynı PC'den geldiklerini gösterir |
| Klasör boş veya yok | Listede "boş" |
| Başkasının adıyla klasör açılmış | Engellenemez; `_liste.csv` her klasörün hangi PC'den geldiğini gösterir |

- `_liste.csv` her satırda klasör adı, PC adı, dosya sayısı, toplam boyut ve toplama saatini içerir. Bu dosya Excel'de Türkçe karakterleri doğru göstermek için UTF-8 BOM'lu yazılır. CSV formül enjeksiyonuna karşı `=`, `+`, `-`, `@` ile başlayan hücrelerin başına `'` eklenir (öğrencinin yazdığı klasör adları bu dosyaya girer).
- Ad klasörünü her zaman öğrenci kendisi açar; açılışta yazılan ad toplamada kullanılmaz (yoklama yok, 2026-12-15 kararı).

**Sonuç listesi:** her PC için ✓ dosya sayısı ve boyutu / boş / çevrimdışı / oturum yok / sınır aşıldı / açık dosya okunamadı / hata. Liste CSV olarak dışa aktarılabilir.

#### 3. Tek PC ile dosya aktarımı
- Dosyalar penceresinde hedef olarak PC seçilir. **Bütün disk** gezilebilir (kapalı yerler yukarıda; sistem klasörleri listede de görünmez). İki yönlü sürükle-bırak, yeni klasör, yeniden adlandırma, silme.
- Silme onaylıdır ve **kalıcıdır**: servis SYSTEM olarak çalıştığı için öğrencinin Geri Dönüşüm Kutusu'na taşınmaz. Yeniden adlandırma var olan bir öğenin üzerine yazmaz. Sürücü kökü, profil kökü ile Masaüstü/Belgeler/İndirilenler klasörlerinin kendisi değiştirilemez.
- Gizli ve sistem dosyaları ile bağlantılar (junction/symlink) gösterilmez.
- Öğrenciye yalnız ekran kenarındaki gösterge görünür: "Öğretmen dosyalarına erişiyor".

#### Dondurma ve diğer özelliklerle ilişki
- **Donuk birim uyarısı:** hedef ya da kaynak klasör donuk bir birimdeyse (C: her zaman donuk) pencerede sarı uyarı: "Bu klasör donuk; PC yeniden başlarsa gönderilen dosyalar da öğrencinin çalışması da silinir. Ders bitmeden topla."
- **Toplanmamış gönderim uyarısı:** dosya gönderilmiş ama o klasör o PC'lerden toplanmamışken öğretmen "Yeniden başlat", "Kapat" ya da dondurma işlemi seçerse uyarı: "`Masaüstü\Excel` henüz toplanmadı — Önce topla / Yine de devam et".
- **Çevrimdışı PC:** gönderim ve toplama işi kuyrukta bekler, PC bağlanınca tamamlanır; sonuç listesinde "bekliyor". Bekleyen iş gün sonunda düşer. PC arada yeniden başlamışsa (donuk birimde dosyalar silinmiş olabilir) sonuç listesi "PC yeniden başlatıldı" uyarısını gösterir.
- **Kilitli PC:** gönderme ve toplama kilitliyken de çalışır.
- **Açık dosya:** paylaşımlı okumayla açılmaya çalışılır; yazma kilidi yüzünden okunamıyorsa sonuç listesinde "açık dosya, alınamadı" görünür.
- **İnternet kapalı / USB engeli:** etkilenmez (yerel ağ ve ELab bağlantısı).

#### Protokol
- `fx_put` (S→İ): iş kimliği, hedef yol, dosya listesi (göreli ad, boyut, SHA-256), seçenekler. Ardından `fx_data` parçaları (S→İ). İstemci `fx_result` ile dosya başına sonucu bildirir.
- `fx_get` (S→İ): iş kimliği, kaynak yol, desen, adlandırma biçimi, sınırlar. İstemci önce `fx_manifest` (dosya listesi, boyut, SHA-256), sonra `fx_data` parçaları (İ→S) gönderir.
- `fx_list` / `fx_listing` (S→İ / İ→S): tek PC görünümünde klasör içeriği (en çok 2000 öğe). `fx_op` (S→İ): yeni klasör, yeniden adlandır, sil; cevabı da `fx_listing` ile gelir. Yalnız `server-ui` içinden açılır (`server-core/src/browse.rs`); REST ve MCP yolu yoktur. Her değişiklik, gezinme ise PC başına 10 dakikada bir audit'e yazılır.
- **Öğrenci kendiliğinden gönderemez:** sunucu İ→S yönündeki `fx_manifest` / `fx_data` çerçevelerini yalnız kendi açtığı ve hâlâ açık olan bir `fx_get` iş kimliğine bağlıysa, `fx_manifest`'te bildirilen dosyalar ve boyutlar için kabul eder. İş kimliği yoksa, iş kapanmışsa, boyut bildirileni ya da sınırı aşıyorsa bağlantı düşürülür ve audit'e yazılır.
- Aynı anda en çok 4 PC'den toplanır (öğretmen PC'sinin belleğini, diskini ve ağı tıkamamak için); kalanlar sırayla. 30 sn kaydetme geri sayımı ve ardından kilit bütün PC'lerde aynı anda çalışır.

#### Kim okur, kim yazar
- **Kullanıcı klasörlerinde** (masaüstü, belgeler, profilin içi) okuma ve yazma **öğrencinin yetkisiyle** yapılır: servis, oturumdaki kullanıcının jetonunu (`WTSQueryUserToken`) alıp o kullanıcının kimliğine bürünür (`ImpersonateLoggedOnUser`), işi bitince bırakır. Böylece dosyaların sahibi öğrenci olur, öğrenci dosyayı açıp düzenleyebilir.
- **Profil dışındaki klasörlerde** (ör. `D:\`) veya oturum yokken servis (SYSTEM) yapar. Sistem klasörleri yukarıdaki kural gereği zaten reddedilir.
- **Her iki durumda da yönlendirme denetimi:** öğrenci yönetici olduğu için hedef klasörü junction veya sembolik bağlantıyla başka yere (ör. `C:\Windows\System32` ya da `C:\ProgramData\ELabIstemci`) yönlendirebilir. Bu yüzden yol parça parça açılır; sembolik bağlantı (`IO_REPARSE_TAG_SYMLINK`) ve junction/bağlama noktası (`IO_REPARSE_TAG_MOUNT_POINT`) reddedilir, açılan dosyanın gerçek yolu (`GetFinalPathNameByHandle`) istenen hedef kök içinde doğrulanır; farklıysa işlem reddedilir ve audit'e yazılır.

#### Güvenlik (OWASP)
- **A01 / yol geçişi:**
  - Öğretmen PC'sine gelen her göreli ad, ayrıştırılmadan önce denetlenir: `..`, mutlak yol, sürücü harfi, `:` (ADS), `CON`/`NUL`/`COM1` gibi ayrılmış adlar, denetim karakterleri reddedilir; ad 255 karakteri, tam yol 32 767 karakteri aşamaz.
  - Dosyalar yalnız o toplamanın tarih-saatli klasörünün içine yazılır.
  - Öğrencinin yazdığı ad klasörleri temizlenir: yasak karakterler atılır, baştaki/sondaki boşluk ve nokta silinir, en çok 100 karakter; temizlenince boş kalan ad `_adsız` olur. Türkçe karakterler korunur.
- **A08 / güvenilmeyen dosya:** öğrenciden gelen her dosya öğretmen PC'ye yazıldıktan hemen sonra NTFS Alternate Data Stream olarak **`Zone.Identifier`** (`[ZoneTransfer]\r\nZoneId=3`, Mark-of-the-Web) eklenir: Office korumalı görünümde açar, SmartScreen uyarır ve Defender gerçek zamanlı koruması dosyayı doğrudan tarar (yavaş senkron COM `IAttachmentExecute` darboğazı olmadan). `.exe .msi .bat .cmd .ps1 .vbs .js .lnk .scr .hta .dll` ile `.url .scf .library-ms .pif .com .wsf .reg .jar .iso` gibi çalıştırılabilir, kısayol ve disk görüntüsü türleri (tam liste: `validate.rs`) ve `desktop.ini` toplamada varsayılan olarak alınmaz (Topla penceresinden açılabilir, uyarıyla).
- **A04 / kaynak tüketimi:** göndermede boyut sınırı yoktur; öğrenci PC'si yazmadan önce boş alanı, donuk birimde 64 MB ve üstü için ayrıca UWF overlay'inde 1024 MB pay kalacağını denetler, yetmezse o PC nedeniyle reddeder. Toplamada PC başına en çok 200 MB ve 500 dosya, işlem başına en çok 4 GB; sınır dolunca kalan PC'ler sonuç listesinde "toplanamadı" görünür. Öğretmen diskinde boş alan ön denetimi **henüz yazılmadı** (yazma hatası dosya başına bildirilir). `fx_manifest`'te bildirilenden fazla gelen veri bağlantıyı düşürür.
- **Bütünlük:** her dosya SHA-256 ile doğrulanır; doğrulanmayan dosya atılır, sonuç listesinde "bozuk" görünür.
- **MCP:** dosya göndermek ve toplamak MCP'ye kapalıdır (kayıtlı ödev işlemi olmadığı için ajana yol vermek gerekirdi; 2026-12-15). Öğrenci dosyaları dışarıdaki bir yapay zekâya aktarılmaz. `elabctl files` ve REST yalnız öğretmen token'ıyla çalışır. Her gönderim, toplama, silme ve tek PC işlemi audit'e yazılır (dosya adları ve sayılar; içerik değil).

#### Pilot
Okulda (bu PC'de değil):
- 15 PC'ye 500 MB gönderimde süre ve bant; çok noktaya yayın kapalı ağda tek tek gönderime düşme.
- Farklı kullanıcı adlı PC'lerde (`LAB5-OGRENCI01` …) `Masaüstü` kısaltmasının doğru yerel profil yoluna gitmesi.
- Öğrenci klasörüne göre toplamada aynı ad, adsız dosya ve boş klasör durumları.
- Word'de açık dosya ile "önce kaydet uyarısı → topla".
- Öğrencinin `Masaüstü\Sınav`'ı `C:\Windows\System32`'ye junction yapması → işlem reddedilmeli.
- Sahte istemciyle istenmemiş `fx_data` gönderme → bağlantı düşmeli, audit kaydı oluşmalı.
- Donuk birim ve toplanmamış gönderim uyarılarının çıkması.
- `C:\Windows`'a gönderim ve tek PC penceresinde `Program Files`'a yazma → reddedilmeli.

### Aşama 3–5 (özet)
- **3 Kısıtlama:** interneti kapatma (yerel ağ açık), site engelleme (hosts), USB depolama engelleme ve web kamerası kapatma (ayrıntısı yukarıda "Aşama 3 — Kısıtlamalar"; kamera henüz tasarlanmadı). Program engelleme şimdilik yok (2026-12-15 kararı).
- **4 Ders araçları:** dosya gönderme ve toplama (ayrıntısı yukarıda "Aşama 4 — Dosya gönderme ve toplama"; `O:` kullanılmaz). Yoklama, kısa sınav, anket ve sohbet yok (2026-12-15 kararı).
- **5 Yönetim:** donanım/yazılım envanteri, toplu komut/kurulum. Sınav modu / politika profilleri yok (2026-12-15 kararı).

### Sınıf yönetimi özellikleri (2026-12-15)

Sınıf yönetiminde beklenen ve ELab'de henüz olmayan özellikler aşağıdaki aşamalara eklendi.

| Özellik | Ne yapar | Aşama |
|---|---|---|
| **Oda düzeni** | Kartlar sınıftaki fiziksel yerleşime göre sürükle-bırak dizilir, düzen kaydedilir | **1a** |
| **Ön plandaki uygulama simgesi** | Her kartta öğrencinin o an açık olan programının/sitenin simgesi ve adı (yalnız anlık, geçmiş tutulmaz) | **1a** |
| **Kilit işareti** | Kilit ekranının ortasında büyük kilit simgesi + "Bilgisayar öğretmen tarafından kilitlendi"; ayrı karartma modu yok | **1a** (kilit penceresinin görünümü) |
| **Süreli / bağlantılı mesaj** | Mesaj X sn sonra kendiliğinden kapanır; içindeki web bağlantısı tıklanabilir | **1a** |
| **Hızlı başlat** | Seçili PC'lerde bir programı veya web sayfasını tek tıkla aç / kapat *(kodda, 2026-12-23, §8)* | 1b |
| **Ses kapat** | Öğrenci PC'lerinin sesini kapat/aç *(kodda, 2026-12-23, §8)* | 1b |
| **Çift monitör** | Küçük resim ve anlık görüntüde tüm monitörler | 1b |
| **Öğrenci ekranını sınıfa göster** | Bir öğrencinin ekranı tüm sınıfa yayınlanır | 1b |
| **Ekran üzerine çizim** | Öğretmen yayını sırasında ok, kalem, vurgulayıcı | 1b |
| **İnterneti kapat** | Tek tıkla dış ağ (WAN) erişimini kes; yerel ağ ve ELab çalışmaya devam eder (§13 "İnternet erişimini kapatma") | 3 |
| **USB depolama engelleme** | USB bellek/disk/telefon (MTP) Gezgin'de görünmez; klavye/fare etkilenmez; takılınca öğretmene bildirim | 3 |
| **Yasaklı site listesi** | Öğretmenin listesindeki sitelere girilemez (hosts dosyası); liste Ayarlar → "Engelli siteler"de | 3 |
| **Web kamerası kapatma** | Sınıf PC'lerinde kamera devre dışı | 3 |
| **Öğrenci araç çubuğu** | Ders başlığı, hedefler (kalan süre ve izinli site listesi yok, aşağıdaki "Alınmayanlar") | 4 |
| **Dosya dağıtımı** | Seçili PC'lere istenen klasöre dosya/klasör gönder; büyük dosya çok noktaya yayınla tek seferde | 4 |
| **Dosya toplama** | Seçilen klasörü topla; PC adına veya öğrencinin ad klasörüne göre, önce kaydet uyarısı (kayıtlı ödev işlemi yok) (§13 "Aşama 4 — Dosya gönderme ve toplama") | 4 |
| **Dosya aktarımı (tek PC)** | Öğretmen ↔ bir öğrenci PC'si arasında iki bölmeli dosya penceresi, bütün disk | 4 |
| **Grup çalışması** | PC'leri gruplara ayır, işlemleri yalnız bir gruba uygula *(2026-12-23'te yazıldı, 2027-01-02'de kaldırıldı, §8)* | 5 |
| **Teknik görünüm** | Süreçler/servisler, Defender ve güvenlik duvarı durumu, USB bellek takılı mı | 5 |
| **Uzaktan komut** | Seçili PC'lerde PowerShell komutu (yalnız öğretmen arayüzü/CLI; MCP'ye kapalı, audit'li) | 5 |

**Alınmayanlar ve nedeni:**

| Özellik | Neden alınmadı |
|---|---|
| Klavye izleme (yazılanları kaydetme, kelime vurgulama) | Keylogger; KVKK ile çelişir ve planın "keylogger yok" ilkesine aykırı |
| Uygulama ve web geçmişi kaydı (öğrenci başına) | Kişisel veri birikimi; yalnız anlık görünüm alındı |
| İzinli site listesi ("yalnız bunlar", beyaz liste) | DNS süzgeci ve proxy gerektirir; yasaklı site listesi hosts ile alındı (2026-12-15), izinli liste alınmadı |
| Sohbet, sohbet kaydı, öğrenci günlüğü | Öğretmen kararıyla yok (2026-12-15) |
| Yoklama (gelen/gelmeyen listesi, şube/numara alanları) | Öğretmen kararıyla yok (2026-12-15). Açılışta ad sorulur (2027-01-02 kararı) ama saklanmaz |
| Kısa sınav, otomatik puanlama, anket | Öğretmen kararıyla yok (2026-12-15) |
| Sınav modu / politika profilleri | Öğretmen kararıyla yok (2026-12-15); kısıtlamalar ve dosya toplama ayrı ayrı kullanılır |
| Yasaklı program listesi (uygulama engelleme) | Şimdilik yok (2026-12-15 kararı); ileride istenirse Aşama 3'e eklenir |
| Öğrenci parola sıfırlama | Kişisel hesap yok, tek ortak öğrenci hesabı parolasız |
| Otomatik ödev toplama (X dakikada bir) | Öğretmen kararıyla alınmadı (2026-12-15); toplamayı hep öğretmen başlatır, yarım dosyalar toplanmaz |
| Öğrencinin dosya teslim etmesi | Öğretmen kararıyla yok (2026-12-15); öğrenci dosya gönderemez, yalnız öğretmen alır |
| Google Classroom / ClassLink entegrasyonu, Mac/iOS/Android/Chromebook | Kapsam dışı (yalnız Windows, yerel ağ) |
| Yapay zekâ asistanı (AI Copilot) | Uygulamada yapay zekâ yok; dışarıdan MCP ile yönetilebilir (§9) |
| Yazdırma yönetimi (onay, sayfa kotası, aç/kapat) | Gerek yok: öğrenciler yazıcı kullanmıyor (2026-12-15 kararı). ELab yazıcıyla ilgili hiçbir şey yapmaz |
| Yardım isteği düğmesi (Bitirdim / Yardım lazım / Acil) | Öğretmen kararıyla iptal (2026-12-15) |
| Zamanlı ders planı | Öğretmen kararıyla iptal (2026-12-15) |
| Öğrenci ekranında geri sayım (Süre düğmesi) | 0.2.0'da vardı; öğretmen kararıyla kaldırıldı, gerek yok (2026-12-23) |
| Ayrı "ekranı karart" modu | Gerek yok; kilit ekranındaki kilit işareti yeterli (2026-12-15) |
| Ödül yıldızları, duygu durumu sorgusu | Düşük öncelik; ileride istenirse Aşama 4'e eklenir |

---

## 14. Geliştirme ortamı

- Rust stable (`rustup`, `x86_64-pc-windows-msvc`), Visual Studio C++ Build Tools (MSVC bağlayıcısı ve Windows SDK).
- VS Code + `rust-analyzer` + `rune-cli` (`rune dev`, `rune check`, `rune doctor`; `rune-headless` görsel/öğe ağacı testleri).
- Workspace kök `Cargo.toml`: `resolver = "3"`, `rune`, `rune-kit-core` ve `rune-theme-opencode` aynı sabit `dev` commit revizyonunda tutulur.
- `cargo-audit`, `cargo-deny`, `cargo-fuzz` (fuzz için nightly).
- Inno Setup (tek yükleyici: öğretmen + öğrenci).
- Geliştirme PC'sinde derleme, clippy, birim testi ve öğretmen tarafı denemeleri; servis ve istemci denemeleri deneme öğrenci PC'sinde, ölçek ve kurulum okulda (§ başı "Test kuralı").
- Git: repo `github.com/Nuilas/ELab` (herkese açık). Günlük iş `dev` dalında, `main` korumalı ve yalnız PR ile; sürüm etiketleri ve ajan kuralları [docs/GELISTIRME.md](docs/GELISTIRME.md) ve `AGENTS.md`'de.

---

## 15. Açık sorular

Yanıtlanan sorular §0'da. Kalanlar:

1. Diğer okullarda Education anahtarı genelde var mı? Yoksa o okullarda dondurma olmaz (yedek yöntem yok, 2026-12-15). Pilot okulda MAK var.