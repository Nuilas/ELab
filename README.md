# ELab

Okul bilgisayar laboratuvarları için geliştirilen, yerel ağda çalışan, hafif, ücretsiz ve açık kaynak (**GPL-3.0-or-later**) sınıf yönetim aracı.

## Mimari ve Aşamalar
- **Dil:** Rust (MSVC `x86_64-pc-windows-msvc`).
- **Sunucu Arayüzü:** [anomalyco/rune](https://github.com/anomalyco/rune) (`rune` + `rune-kit-core`, `rune-theme-opencode`, sabitlenmiş `dev` commit `rev`).
- **Desteklenen OS:** Windows 11 (24H2, 25H2, 26H2+) ve Windows 10 (22H2), x64.
- **Kapsam ve kararlar:** [plan.md](plan.md) (özellikle §13 kararlar) ve [roadmap.md](roadmap.md).

## Yayınlanan İkililer (6)
`build.ps1 -SkipTests` çıktısı `dist/` klasörüne yazılır; `SHA256SUMS` her başarılı derlemede yeniden üretilir.

| İkili | Rol | Ne yapar |
|---|---|---|
| `ELab.exe` | Öğretmen | Rune masaüstü arayüzü; hub, REST API (`127.0.0.1:7080`), mTLS sunucusu (`7443/tcp`) ve ekran yayını göndericisi (`7445/udp`) aynı süreçte |
| `elab-client.exe` | Öğrenci | Windows servisi (Session 0) + oturum yardımcısı; kilit, dondurma, kısıtlamalar, ekran |
| `elab-updater.exe` | Öğretmen | Güncelleyici servisi `ELabGuncelleyici`: GitHub yoklama, imza doğrulama, kurulum |
| `elabctl.exe` | Öğretmen/otomasyon | CLI (`--json`, `--dry-run`, çıkış kodları `0/1/2/3/4`) ve `elabctl mcp` (stdio JSON-RPC 2.0) |
| `netcheck.exe` | Aşama 0 | Okul ağı ve donanım envanteri (port, çok noktaya yayın, güvenlik duvarı) |
| `epkg.exe` | Yayın | Güncelleme paketi imzalama/doğrulama (`keygen`, `sign`, `verify`) |

`installer/ELab.iss` (Inno Setup) tek kurulum dosyası üretir: `ELab-Setup.exe`. Öğretmen ve öğrenci rolleri aynı pakette bileşen olarak seçilir.

## Ağ ve Portlar
| Port | Yön | Amaç |
|---|---|---|
| `7443/tcp` | öğrenci → öğretmen | mTLS oturumu (ALPN `elab-v1`, kayıt için `elab-enroll`) |
| `7445/udp` | öğretmen → öğrenci | AES-256-GCM ekran yayını; güvenlik duvarı kuralı **yalnız yerel alt ağ** (`remoteip=LocalSubnet`) |
| `7080/tcp` | yalnız `127.0.0.1` | REST API + MCP onay kuyruğu |

İnternete açılan port yoktur. İnternet erişimi kapatıldığında WFP kuralları yalnız öğretmenin gerçek yerel IP'sine izin verir.

## Ana Ekran
Hiçbir bilgisayar seçili değilken her komut **tüm sınıfa** gider; seçince ya da soldan süzünce yalnız onlara. Kaç bilgisayarın seçili olduğu altta yazar.

| İş | Nasıl |
|---|---|
| Büyütme | Ekrana sağ tıkla → **Büyüt**; `←` `→` ile öncekine ve sonrakine geç, `Esc` küçültür. Çift tık uzaktan kontrolü açar |
| Seçme | Ekrana tıkla; birden çoğu için köşedeki kutu, `Ctrl` ya da `Shift` ile tıklama veya boş yerden sürükleme; `Esc` bırakır |
| Ekran boyutu | Alttaki sürgü, **−** / **+**, sürgünün üstünde tekerlek ya da `Ctrl` + tekerlek; **Sığdır** hepsini gösterir |
| Kilitleme | **Kilitle**; yanındaki okla kilit ekranına özel yazı |
| Sayfa ya da program açma | Sol menüde **Tek tıkla aç**; **+** ile yenisi açılır ve listeye kaydedilir |
| Açık programları kapatma | **Güç** menüsü |
| İnternet, USB bellek, site engeli, ses | Sağ üstteki anahtarlar; **Liste** görünümünde her bilgisayar için ayrı |
| Oda düzeni | `Ctrl+K` → **Oda**, sonra altta **Yerleşimi düzenle** → ekranları sürükle |
| Tek bilgisayar | Sağ tık: izleme, kontrol, dosyalar, ekranı sınıfa gösterme ve kaydetme, ad verme, bilgiler |
| Öğrenci adı | Öğrenci bilgisayar açılınca adını ve soyadını yazar; ekranlarda bilgisayar adının yerine bu görünür, sıralama bilgisayar adına göre kalır. Yazılmamışsa bilgisayar adı görünür |
| Arama | `Ctrl+K` her komutu ve bilgisayarı bulur, `F1` kısayolları gösterir |

Yayın altta süresiyle durur; sorunlar sol menüde sayılır. Sayfa/program açma ve ses öğrenci programının da güncel olmasını ister.

## Ekran Yayını
**Ekranımı göster** yayını hemen başlatır, yanındaki ok öbür seçenekleri açar; yayın sürerken düğme **Yayını bitir** olur.

| Seçenek | Ne yapar |
|---|---|
| **Ana ekranım** | Ana ekranı hemen paylaşır |
| **Yalnız bir pencere** | Açık pencereleri önizlemeleriyle listeler, yalnız seçilen pencereyi paylaşır (Windows 10 1903+) |
| **Başka bir ekran** | Tek ekran varsa hemen başlar; birden fazlaysa ekranların o anki görüntüsüyle seçim penceresi açılır |

- **Hedef:** seçili PC'ler; seçim yoksa tüm sınıf. Bir öğrencinin ekranını sınıfa göstermek için ekranı büyütüp **Sınıfa göster** düğmesine basılır.
- **Pencere küçültülürse** öğrencide son görüntü kalır; **kapatılırsa** (veya seçilen ekran çıkarılırsa) yayın yaklaşık 2 sn içinde durur.
- **Gizlilik:** paylaşılan pencerenin üstüne gelen başka pencereler öğrenciye gitmez; ELab'ın kendi pencereleri listede çıkmaz. "Ana ekranım" ve "Başka bir ekran" ise o ekrandaki her şeyi, bildirimler dahil gösterir.
- **Sınır:** uygulamanın ayrı pencerede açtığı menü ve iletişim kutuları öğrencide görünmeyebilir; gerekiyorsa "Başka bir ekran" kullanın.
- **Ayarlar → Yayın Seçenekleri:** 30/60 FPS ve gönderim yöntemi. "Otomatik" 1–6 PC'de tek tek (unicast), 7+ PC'de çok noktaya (multicast) gönderir.
- REST ve CLI yalnız ana ekranı yayınlar; pencere/ekran seçimi yalnız arayüzdedir.

**Yayını dondurma:** öğrenciler sabit bir kareyi görürken öğretmen bilgisayarında çalışmaya devam eder.
- **`Ctrl+Shift+F8`** her programdayken çalışır: dondurur, tekrar basınca canlıya döner.
- **Tepsi menüsü** (yalnız yayın sürerken): "Yayını Dondur"; donukken "Yayına Devam Et" ve donuk kareyi o anki ekranla değiştiren "Yeni Donuk Kare".
- Görüntü yaklaşık 1 sn değişmezse (donuk kare, slayt, belge) kayıpsız gönderilir ve yazılar netleşir. Hareketli görüntü H.264 olduğu için küçük yazılar o sırada yumuşak kalabilir.
- Tepsi menüsü ve Windows'un gizli simgeler paneli öğrencilere görünmez: açıkken ve kapandıktan sonraki 0,4 sn boyunca son kare gönderilir.
- Donukken paylaşılan pencere kapanırsa kare kalır; devam edilince yayın durur. Yeni yayın her zaman canlı başlar.

**İzle / Kontrol et penceresi** yayından ayrı bir görüntüdür: öğrenci PC'si kendi ekranını yeniden sıkıştırıp gönderir. Yayının gerçek kalitesi öğrencinin kendi ekranından değerlendirilmelidir.
- Pencere, öğretmenin ekranına sığıyorsa öğrenci ekranıyla aynı piksel boyutunda açılır; küçültülürse yazılar da küçülür.
- Öğrenci ekranı yaklaşık 0,5 sn sakin kalınca görüntü kayıpsız gönderilir; yazı yazma gibi küçük değişiklikler kayıpsız devam eder.

## Güncelleme (otomatik, GitHub'dan)
- Öğretmen PC'deki **ELabGuncelleyici** servisi GitHub Releases'ı açılıştan 30 dk sonra ve günde bir yoklar; yeni sürümü indirir, Ed25519 imzasını doğrular ve hazır bekletir.
- En üst barda **"↻ ELab X hazır — Yeniden başlat"** düğmesi çıkar. Tıklayınca kurulum UAC sormadan yapılır ve ELab yeni sürümle açılır (10–20 sn; bilgisayar yeniden başlamaz).
- Güncellemeden sonraki ilk açılışta **"ELab güncellendi"** penceresi yeni sürümde eklenenleri, düzeltilenleri ve çıkarılanları bir kez gösterir. Sonradan: **Ayarlar → Güncelleme ve yedek → Sürüm notları**.
- Öğretmen ELab'ı güncellenince öğrenci PC'leri **kendiliğinden ve yeniden başlatmadan** güncellenir: yeni `elab-client.exe` yerine konur, dondurma açıksa `uwfmgr file commit` ile kalıcı yapılır; 2 dk içinde bağlanmazsa eski sürüme dönülür. Öğrencinin açık çalışması etkilenmez.
- **Ayarlar → Güncelleme ve yedek → Sürüm kartı:** kurulu ve GitHub'daki son sürüm, sürüm notları, öğrenci PC'lerinin sürüm dağılımı, "Şimdi kontrol et", kanal seçimi (**Kararlı** / **Test**). Test sürümündeyken Kararlı seçilirse son kararlı sürüm, numarası küçük olsa da iner ve "Kararlı sürüme geç" ile kurulur; öğrenci PC'leri de onu izler. En eski dönüş `0.2.0`'dır.
- GitHub'a yalnız sürüm sorgusu gider; okul, PC veya öğrenci bilgisi gönderilmez. Öğrenci PC'leri internete çıkmaz, paketi öğretmen PC'sinden alır.

**Güvenlik (fail-closed):** paketler (`.epkg`) yalnız GitHub Actions'ta Ed25519 ile imzalanır; açık anahtar derleme anında exe'lere gömülür. Gömülü anahtar olmayan (yerel) derleme hiçbir güncellemeyi kabul etmez. Bileşen takası (istemci↔sunucu), bozuk paket ve sürüm geri düşürme reddedilir; tek istisna, test sürümünden imzalı bir kararlı sürüme dönüştür.

> **İlk kurulum:** GitHub'dan çıkan ilk sürüm her PC'ye bir kez elle kurulur (`ELab-Setup.exe`); sonrası otomatiktir.

Dallar, ön sürümler ve sürüm çıkarma: [docs/GELISTIRME.md](docs/GELISTIRME.md). Sürüm notları: [CHANGELOG.md](CHANGELOG.md).

## Acil Durum Paneli
Öğrenci ekranında kilit açma için yerel panel: **`Ctrl+Shift+F7`** (kilitliyken ve tam ekran yayında da çalışır).
- Parola **en az 10 karakter**, Argon2id (PHC) olarak saklanır; düz metin hiçbir yerde tutulmaz.
- Parola yalnız sunucudan yayınlanan PHC özetiyle **çevrimdışı** doğrulanır.
- Ayar: `elabctl emergency-password --password-stdin` (parola süreç listesinde görünmesin diye argüman kabul edilmez) veya arayüzdeki Ayarlar kartı.
- **Kaldırma kodu** PC'ye özel sırdan türetilir ve 10 dakikalık pencerede geçerlidir; REST/MCP'ye açılmaz.

## Dondurma (UWF) ve Kurtarma
- Dondurma **yalnız UWF** (`Client-UnifiedWriteFilter` / `uwfmgr.exe`) ile çalışır; Pro, Pro Education ve Home'da UWF desteği yoktur → dondurma çalışmaz, uygulamanın geri kalanı çalışır (plan §13).

### Desteklenen Windows Sürümleri ve Farkları

| Windows | UWF (`uwfmgr.exe`) | Not |
|---|---|---|
| **Windows 11** | **Var** | Education, Enterprise, Enterprise LTSC, IoT Enterprise, IoT Enterprise LTSC |
| **Windows 10** | **Var** | Education, Enterprise, Enterprise LTSC, IoT Enterprise, IoT Enterprise LTSC |
| **Windows 8 / 8.1** | Standartta yok | Yalnız **Embedded 8 / 8.1 Industry** (Pro / Enterprise); normal 8/8.1 sürümlerinde yok |
| **Windows 7** | Yok | Yalnız **Embedded Standard 7 / POSReady 7**'de eski **EWF / FBWF** vardı (`uwfmgr.exe` yok) |

| Sürüm (Win 10 / 11) | Ağırlık / Gereksinim | Mağaza / Copilot / Ek Uygulamalar | Destek ve Güncelleme | BT Lab Uygunluğu |
|---|---|---|---|---|
| **IoT Enterprise LTSC** *(Win10 21H2 / Win11 24H2)* | **En hafif** (en düşük RAM/disk/arka plan servisi; Win11 24H2'de TPM/CPU esnekliği) | Yok (yalnız çekirdek işletim sistemi) | **10 yıl** güvenlik güncellemesi (Win10: Oca 2032, Win11: Eki 2034); özellik güncellemesi yok | Eski/orta donanım için en iyi teknik tercih (OEM/ticari lisans gerekir) |
| **Enterprise LTSC** *(Win10 21H2 / Win11 24H2)* | **Çok hafif** (IoT LTSC ile aynı sade taban) | Yok | **5 yıl** güvenlik güncellemesi; özellik güncellemesi yok | Çok iyi (toplu lisans gerekir) |
| **Education** *(Win10 / Win11)* | Orta (standart Win10/11 ile aynı) | Var (GPO ile kapatılabilir) | Yıllık özellik güncellemesi (~36 ay) | **MEB / okul lisansı açısından en pratik tercih** |
| **Enterprise** *(Win10 / Win11)* | Orta (Education ile aynı) | Var | Yıllık özellik güncellemesi (~36 ay) | Education ile pratikte aynı; kurumsal lisans |

> Normal Windows 10 (Education/Enterprise) genel desteği Ekim 2025'te sona erdi; Win10 tarafında güncel destek yalnız **LTSC / IoT LTSC** sürümlerinde devam eder. Dosya sistemi olarak **NTFS** ve **FAT** tam desteklidir (**exFAT**'te dosya istisnası ve commit sınırlıdır).

- `C:\` her zaman korunur; ek iç birimler kurulumda tek tek sorulur, USB diskler atlanır.
- Overlay **Disk** tipinde **8 GB**; eşikler **%70 (5734 MB)** ve **%90 (7372 MB)**. Dolarsa zorla yeniden başlatma yapılmaz, yalnız uyarı gösterilir.
- Hazırda bekletme ve Hızlı Başlatma kapatılır (kapatmanın gerçek olması için).
- Durum **WMI** üzerinden okunur (`root\standardcimv2\embedded`: `UWF_Filter`, `UWF_Overlay`, `UWF_OverlayConfig`); Türkçe Windows'ta `uwfmgr` metnine bağımlı değildir.

**Kurtarma prosedürü (dondurma açılmıyorsa):**
1. Öğretmen arayüzünden `Dondurma → Kapat` (`elabctl freeze off --host PC-01`).
2. Önyükleme sırasında `Shift` basılı tutup gelişmiş başlatma → Komut İstemi → `uwfmgr filter disable`, yeniden başlat.
3. UWF sürücüsü önyüklemeyi engelliyorsa kurtarma USB'sinden önyükle ve `uwfmgr filter disable` (gerekirse `uwfmgr servicing enable`) çalıştır.
4. Son çare: kurtarma ortamında filtre sürücüsünü devre dışı bırak (`dism /image:D:\ /disable-feature:Client-UnifiedWriteFilter`).
5. Dondurma çözüldükten sonra `elabctl freeze teardown --host PC-01` ile WFP/hosts/USB/Winlogon kalıntılarını temizle.

## BitLocker ve Öğrenci Yönetici Sınırı (dürüst not)
- Kurulum **BitLocker'ı sorulmadan çözer** ve **VSS gölge kopyalarını siler** (plan §13 kararı). Gerekçe: UWF ile BitLocker birlikte kurtarma anahtarı döngüsüne girebiliyor, gölge kopyalar overlay'i şişiriyor.
- Öğrenci hesabının mevcut türüne dokunulmaz (yönetici kalabilir, plan §6); UWF `C:\`'yi yeniden başlatmada sıfırlar. Fiziksel erişimi olan bir öğrenci USB'den önyükleyebilir — bunu **Secure Boot + BIOS parolası + USB depolama engeli** ile kurum ayarlarında kapatmak gerekir; yazılım tek başına fiziksel saldırıyı engelleyemez.
- Disk şifrelenmemişse sökülerek okunabilir; kurum politikası şifreleme gerektiriyorsa BitLocker'ı UWF'yi kapatarak ayrı bir imajda kullanın.

## Geliştirme ve Doğrulama (geliştirme PC'sinde)
Geliştirme bilgisayarı kişisel PC'dir: servis, UWF, disk, hesap veya ağ denemesi yapılmaz. İzinli olanlar:

```powershell
cargo check --workspace
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
# cargo test yalnız GitHub Actions'ta (CI) koşar
powershell -File build.ps1 -SkipTests      # dist/ + SHA256SUMS
```

`build.ps1` derleme başarısızsa **hata verir ve `dist/`'e hiçbir şey kopyalamaz** (sahte başarı yok). `ci.yml` `dev`/`main` push'larında ve her PR'da test, clippy, Rune `rev` tutarlılığı ve `cargo deny` (açık, lisans, kaynak) denetimini çalıştırır.

## Okul Saha Testi Kontrol Listesi
> Bu adımlar **yalnız okul laboratuvarında** yapılır (geliştirme PC'sinde çalıştırılmaz).

**A. Kurulum ve kayıt**
1. `ELab-Setup.exe` öğretmen PC'sine kurulur (bileşen: Öğretmen) → `ELab.exe` açılır, CA üretilir ve laboratuvarın adı sorulur. Ad kaydedilmeden kayıt kodu görünmemeli.
2. Öğrenci PC'sine aynı paket (bileşen: Öğrenci) kurulur → `elab-client.exe service` servisi başlar.
3. Kod ad kaydedilince ekranda görünür (sonradan: Ayarlar → Bilgisayarlar ya da `elabctl enroll on`), öğrenci PC'si kaydolur; `elabctl hosts` PC'yi **çevrimiçi** gösterir.
4. Eski kayıtlı PC'ler **yeniden kaydedilir** (iş 7): eski kayıtlarda `cert_sha256` ve kaldırma sırrı yoktur.

**B. mTLS ve temel kontroller**
5. `elabctl info`, `elabctl hosts`, `elabctl bench lock --all` → PC başına süre ve p50/p95 mantıklı; ölçümden sonra ekranlar açık, önceden kilitli PC kilitli kalmalı.
6. `elabctl lock --all` (kilitliyken yazılanlar arkadaki programa geçmemeli) / `unlock`, `message --text "..." --all`, `power reboot --all`.
7. `Ctrl+Shift+F7` acil panosu, kilitliyken ve tam ekran yayında da: doğru parola açar, yanlış parola reddeder (çevrimdışı Argon2id).
8. `elabctl emergency-password --password-stdin` → tüm PC'lere yayılır.

**C. Dondurma ve O:**
9. `elabctl freeze setup --all --dondur D: --folder-size 1GB` → UWF kurulur, O: oluşur; yeniden başlatma sonrası canary temiz. Arayüzden: `UWF Kur` → `D:` varsa satırda sorulur → yeniden başlatma → `Kurulumu tamamla`.
10. Dondurulmuş PC'de `C:\`'ye dosya yaz → yeniden başlat → dosya **gitmiş** olmalı (canary).
11. `elabctl freeze volumes --all --acik D:`, `freeze exclude --add --path C:\Veri`, `freeze commit --path C:\Veri`.
12. `elabctl freeze teardown --host PC-01` → WFP/hosts/USB/Winlogon temiz.

**D. Kısıtlamalar**
13. `usb block --all` → USB bellek görünmez; `usb unblock --all` geri açar.
14. `internet off --all` → yalnız öğretmen IP'sine erişim; `internet on --all` geri açar.
15. `sites add <alan>` + `sites on --all` → hosts engeli; `sites export yedek.json` / `sites import yedek.json`. Engel açıkken `sites add` ile eklenen alan hemen etkili olmalı.

**E. Ekran yayını, uzaktan kontrol ve dosya**
16. `show start --all` → öğrenci ekranında öğretmen ekranı (7445/udp, yerel alt ağ).
    - Arayüzde **Ekranımı göster ▾ → Başka bir ekran**: iki ekranlı öğretmen PC'sinde ikinci ekran seçilir, doğru ekran görünür.
    - **Ekranımı göster ▾ → Yalnız bir pencere**: pencere boyutlandırılır, üstüne başka pencere getirilir (sızmamalı), küçültülür (son görüntü kalmalı), kapatılır (yayın durmalı).
    - Yayın sürerken bir öğrencinin ekranı yayınlanır: o öğrencide eski yayın kapanmalı, diğerleri onun masaüstünü görmeli.
    - Yayın sürerken `Ctrl+Shift+F8` ve tepsi menüsüyle dondurma, "Yeni Donuk Kare", devam etme: tepsi menüsü öğrencide görünmemeli; donukken yeniden başlatılan PC de sabit kareyi almalı.
17. Öğretmen arayüzünden `İzle` / `Kontrol et` → ayrı izleme/kontrol penceresi, öğrencide kırmızı `"Öğretmen bu ekranı kontrol ediyor / izliyor"` şeridi.
18. **Dosyalar** sayfası:
    - Tüm sınıf: klasörler solda gezilir, iki ayrı klasörden dosya ve klasör işaretlenip gönderilir; Windows Gezgini'nden sürükleme de denenir; birkaç GB'lık bir dosya gönderilir (dondurma açıkken yer yetmezse o PC nedenini yazmalı), "Gönderimi durdur" denince öğrencide yarım dosya kalmamalı; bir PC kapalıyken denenir, açılınca yalnız ona yeniden gönderilir. Aynı dosya "Yeni adla kaydet / Üzerine yaz / Atla" ile tekrar gönderilir.
    - Tüm sınıf: kaydet uyarısı açıkken ve kapalıyken 5'ten fazla PC'den toplanır; "Alınanları aç" doğru klasörü açar.
    - Tek PC: diskinde gezilir, dosya iki yöne sürüklenir, klasör oluşturulur, adı değiştirilir, silinir. Öğrencide "Öğretmen dosyalarına erişiyor" görünür. `C:\Windows` ve `C:\Program Files` listede olmamalı.
    - Windows Gezgini'nden sağ bölmeye dosya bırakılır.
19. `files send` / `files collect` → `Zone.Identifier` (MOTW) ve SHA-256 doğrulaması; 100'den fazla dosyayla da denenir (gönderme: en çok 500 dosya, boyut sınırı yok; toplama: 500 dosya, PC başına 200 MB, toplam 4 GB, aynı anda 4 PC).
20. Güncelleme (Test kanalı, `vX.Y.Z-beta.N`): öğretmen ELab'ı "Yeniden başlat" ile güncellenir; dondurulmuş öğrenci PC'leri yeniden başlamadan yeni sürüme geçer, PC yeniden başlatılınca da yeni sürüm kalır; bozuk sürümde geri alma çalışır. Ardından kanal Kararlı yapılır: "Kararlı sürüme geç" önce öğretmen ELab'ını, sonra öğrenci PC'lerini son kararlı sürüme indirmeli; kayıtlı PC'ler ve ayarlar yerinde kalmalı.

**F. Ders araçları** (öğrenci programı da yeni sürüm olmalı)
21. **Tek tıkla aç → +**: web sayfası, `Excel` gibi bir program adı ve kayıtlı bir öğe; olmayan program adı kartta hata göstermeli. **Programları kapat**: kaydedilmemiş belge varken program öğrenciye sormalı.
22. **Ses** kapalıyken öğrenci ses tuşu, ses ayarı ya da kulaklıkla sesi açamamalı; bağlantı kesilip gelince yeniden kapanmalı; özel yazıyla kilit; süreli mesajın kendiliğinden kapanması.
23. **Oda görünümü**: yerleşim düzenlenir, ELab kapatılıp açılınca aynı kalmalı.
24. **Liste**: tek bilgisayarın internet, USB, site engeli ve ses anahtarı yalnız onu değiştirmeli; kapalı bilgisayarda anahtar olmamalı.
25. **Ad Soyad ekranı**: PC açılınca çıkmalı; `Alt+F4`, Windows tuşu, `Alt+Tab`, `Ctrl+Alt+Del` → Görev Yöneticisi ile geçilememeli, başlangıçta açılan programlar üstüne çıkmamalı; yazılan ad öğretmende birkaç saniyede görünmeli, sıra değişmemeli. Ekran açıkken kilit, yayın, mesaj ve `Ctrl+Shift+F7` denenir. Yeniden başlatınca yine sormalı, güncellemeden sonra sormamalı.

**G. Kaldırma**
26. Kaldırma kodu ile `elab-client.exe uninstall` → servis silinir, hosts/USB/Winlogon geri döner, kalan dosyalar temizlenir.

## Güvenlik ve KVKK Notları
- Öğrencinin açılışta yazdığı ad soyad yalnız ders sırasında öğretmenin ekranında görünür; diske, yedeğe ve kayıtlara yazılmaz, bilgisayar kapanınca silinir.
- Öğrenciler oturum açmaz; yoklama, klavye kaydı (keylogger), pencere başlığı veya web geçmişi tutulmaz.
- Ekran akışı AES-256-GCM ile şifrelenir; anahtar her oturumda 32 rastgele bayttır, UDP TTL=1 (yönlendiriciyi geçmez). Paketleri öğretmen ayrıca Ed25519 ile imzalar; aynı anahtarı bilen bir öğrenci sahte görüntü yayınlayamaz. Eski istemciler güncellenene kadar yayını göremez.
- REST API yalnız `127.0.0.1`'i dinler; yönetim işlemleri Admin token'ı ister. MCP araçları **izin listesi** (`MCP_ALLOWED_ACTIONS`) ile sınırlıdır; yasak listesi yaklaşımı kullanılmaz. Kısıtlama kaldıran işlemler ve 10 dakikada 3'ten fazla PC'ye giden işlemler öğretmen onayı bekler.
- İlk sürümler kod imzasızdır; indirmeleri yalnız GitHub Releases'tan yapıp `SHA256SUMS` ve GitHub derleme kanıtı (`gh attestation verify`) ile doğrulayın.
- Dondurma (UWF) yalnız Windows Education / Enterprise / IoT Enterprise baskılarında çalışır (Pro'da yoktur). KMS etkinleştirmesi kullanan okullar 180 günlük yenileme süresini UWF ile birlikte dikkate almalıdır.

## Lisans
GPL-3.0-or-later.