# Sürüm notları

ELab güncellenip yeniden açıldığında öğretmene bu notlar gösterilir; GitHub Release metni de buradan çıkar.
Yazım kuralları: [docs/GELISTIRME.md](docs/GELISTIRME.md) → "Sürüm notu".

## [Yayınlanmadı]

## [0.3.1-beta.5] - 2027-01-02

### Eklendi

- Öğrenci, bilgisayar açılınca adını ve soyadını yazıyor; yazana kadar bu ekran kapanmıyor. Öğrenci bilgisayarında da yeni sürüm gerekir.
- Öğretmen ekranında bilgisayar adının yerine öğrencinin adı görünüyor; sıralama bilgisayar adına göre kalıyor.
- Öğrencinin gördüğü kilit ekranı, acil parola penceresi ve mesaj kartı yeni koyu görünüme geçti.

### Düzeltildi

- Acil parola penceresi, ekran ölçeği %100'den büyük öğrenci bilgisayarında küçük görünmüyor.

## [0.3.1-beta.4] - 2027-01-02

### Eklendi

- Ana ekran yenilendi: solda sınıfın durumu ve tek tıkla açılan sayfa ve programlar, üstte komutlar, ortada öğrenci ekranları var.
- Öğrenci ekranlarının boyutu alttaki çubukla, çubuğun üstünde fare tekerleğiyle ya da Ctrl ile tekerlekle akıcı biçimde ayarlanıyor.
- Öğrenci ekranı sağ tık menüsündeki “Büyüt” ile büyüyor; ok tuşlarıyla önceki ve sonraki bilgisayara geçiliyor.
- Liste görünümünde internet, USB bellek, site engeli ve ses her bilgisayar için ayrı açılıp kapatılabiliyor.
- Liste, sütun başlığına tıklayınca o sütuna göre sıralanıyor.
- Sol menünün genişliği kenarından çekilerek ayarlanıyor ve menü tümüyle gizlenebiliyor.
- Bildirimler ve yapay zekâ onayı pencerenin üst ortasında görünüyor; onay için kalan süre yazıyor.

### Düzeltildi

- Ayarlar ve Dosyalar ayrı pencere yerine ana ekranda açılıyor.
- Öğretmen sesi kapatınca öğrenci ses tuşlarıyla, ayarlardan ya da kulaklık takarak sesi yeniden açamıyor.
- Ses aygıtı olmayan ya da bağlantısı gidip gelen bilgisayarda ses anahtarı artık kendiliğinden açık konuma dönmüyor.
- Fare tekerleği öğrenci ekranlarının boyutunu değiştirmek yerine sayfayı kaydırıyor.

### Çıkarıldı

- Bilgisayar grupları, rastgele öğrenci seçme ve “Normale dön” kaldırıldı.
- Sağdaki ayrıntı paneli kaldırıldı; bilgisayarın bilgileri sağ tık menüsündeki “Bilgiler” penceresinde.

## [0.3.1-beta.3] - 2027-01-01

### Düzeltildi

- Öğretmen uygulaması her açılışta güvenilir biçimde ekranı kaplayarak (büyütülmüş) başlıyor.

## [0.3.1-beta.2] - 2027-01-01

### Düzeltildi

- Yapay zekâ aracının çalıştırdığı komut, onay isteğinde ve işlem kayıtlarında programı ve argümanlarıyla görünüyor.
- Süresi dolan komut başlattığı programlarla birlikte kapatılıyor; öğrenci bilgisayarı sonraki komutları beklemede bırakmıyor.
- Ekran yayınında slayt veya sayfa değiştikten sonra önceki görüntünün kısa süre geri gelmesi ve yeni katılan öğrencide eski görüntünün kalması düzeltildi.
- Ekran yayınında çok ayrıntılı bir sayfaya geçince öğrenci ekranında oluşabilen bozuk görüntü düzeltildi.
- Ekran yayınında görüntü öğrenci ekranına bir kare daha erken ulaşıyor; öğretmenin yaptığı değişiklik daha az gecikmeyle görünüyor.
- Ekran yayınında öğretmen yazarken veya fareyi gezdirirken öğrenci ekranındaki yazı artık bulanıklaşmıyor.
- Ekran yayınında görüntü netleşirken oluşan kısa takılma kaldırıldı; ekrandaki değişiklik beklemeden gönderiliyor.
- Ekran yayınında sayfa değişirken küçük ağ anahtarlarında (switch) görüntünün donmasına yol açan paket kaybı azaltıldı.
- Ekran yayınında ağda paket kaybolunca görüntü artık donmuyor; kaybolan parçalar öğrenci bilgisayarında onarılıyor.
- Ekran yayınında kaydırılan yazılar ve hareketli görüntüler daha net, gecikme daha düşük.
- Ekran yayınında kaydırma durunca yazı iki kat çabuk tam netleşiyor.
- Ekran yayını ekran kartı kullanan öğrenci bilgisayarlarında daha çabuk çözülüp gösteriliyor.
- Ekran yayınında fare imleci metin, artı veya el gibi başka bir biçime geçince öğrenci ekranında kaybolmuyor.

## [0.3.1-beta.1] - 2027-01-01

### Düzeltildi

- Ekran yayınında kareler ekran yenilemesi beklenmeden çiziliyor.
- Yayın imzalamada yığınsız mesaj ve H.264 birleştirmede yeniden kullanılan tampon eklendi.

## [0.3.0] - 2027-01-01

### Eklendi

- Öğrencilere her boyutta dosya gönderilebiliyor ve süren gönderim durdurulabiliyor.
- Öğretmen ekran yayını sırasında öğrenci bilgisayarlarının ve monitörlerinin uykuya geçmesi engelleniyor.
- Uzaktan kontrolde öğretmenin panosundaki metin ve kod Ctrl+V ile doğrudan öğrenciye yapıştırılabiliyor.
- Ayarlar MCP sekmesi ve sabit argümanlı mTLS komut çalıştırma eklendi.

### Düzeltildi

- Öğrenci ekran yayını D3D11 NV12 GPU hattı ve yavaş DXVA otomatik CPU çözme geçişiyle 60 FPS akıcı hale getirildi.
- H.264 yayında düşen kare sonrası video alanındaki bozulmalar IDR keyframe bekleme kapısıyla giderildi.
- Öğretmen ekran yayınında fare imleci öğrenci bilgisayarlarında görünüyor ve 30/60 FPS geçişi canlı uygulanıyor.
- Uzaktan kontrolde yönetici yetkili pencerelere tıklama ve güncel bilgisayar adı gösterimi düzeltildi.
- Kurulum sihirbazında varsayılan rol Öğrenci Bilgisayarı yapıldı; MCP kimlik doğrulama ve token gizleme düzeltildi.
- Uykudan uyanan öğrenci bilgisayarı yeniden bağlanıyor; geniş ağlarda uyandırma paketi gerçek ağ adresine gönderiliyor.

### Çıkarıldı

- Bir bilgisayarı izlerken veya kontrol ederken üstte çıkan durum şeridi ve KVKK ekran görüntüsü anahtarı kaldırıldı.

## [0.3.0-beta.20] - 2027-01-01

### Düzeltildi

- Yavaş DXVA sürücülerinde (GT 730 vb.) 60 FPS takılmasını önlemek için kare süresi 14 ms üstünde kaldığında otomatik CPU H.264 çözmeye geçiş eklendi.

## [0.3.0-beta.19] - 2027-01-01

### Eklendi

- H.264 çözücü teşhis satırına ProcessInput ve toplam kare işleme süresi eklendi.

## [0.3.0-beta.18] - 2027-01-01

### Düzeltildi

- H.264 boru hattında NV12 yükleme kilidi dışarı alındı ve kuyruk eşiği yükseltilerek 60 FPS yayında kare düşmesi ve takılma giderildi.

## [0.3.0-beta.17] - 2027-01-01

### Eklendi

- Öğrenci ağ ve boru hattı kuyruklarında H.264 kare düşüşünü sayan geçici teşhis sayaçları eklendi.

## [0.3.0-beta.16] - 2027-01-01

### Düzeltildi

- H.264 çözücü örnek süresi 60 FPS ile hizalandı ve teşhis satırına giriş/çıkış kare hızı ile bekleme sayaçları eklendi.

## [0.3.0-beta.15] - 2027-01-01

### Eklendi

- Öğrenci ekran yayını H.264 karelerini CPU dönüşümü olmadan doğrudan D3D11 VideoProcessor NV12 hattından GPU üzerinde çiziyor.

### Düzeltildi

- Öğretmen ekran yayınında (DXGI, GDI ve ekran/pencere yakalama) öğretmenin fare imleci öğrenci bilgisayarlarında görünüyor.

## [0.3.0-beta.14] - 2027-01-01

### Eklendi

- Öğrenci ekran yayını H.264 karelerini CPU dönüşümü olmadan doğrudan D3D11 VideoProcessor NV12 hattından GPU üzerinde çiziyor.

## [0.3.0-beta.13] - 2027-01-01

### Eklendi

- Öğrenci ekran yayını H.264 karelerini CPU dönüşümü olmadan doğrudan D3D11 VideoProcessor NV12 hattından GPU üzerinde çiziyor.

## [0.3.0-beta.12] - 2027-01-01

### Eklendi

- Öğrenci ekran yayını H.264 karelerini CPU dönüşümü olmadan doğrudan D3D11 VideoProcessor NV12 hattından GPU üzerinde çiziyor.

## [0.3.0-beta.11] - 2027-01-01

### Eklendi

- Öğrenci ekran yayını H.264 karelerini CPU dönüşümü olmadan doğrudan D3D11 VideoProcessor NV12 hattından GPU üzerinde çiziyor.

## [0.3.0-beta.10] - 2027-01-01

### Eklendi

- Öğrenci istemcisine H.264 çözme ve renk dönüştürme süresini ölçen geçici teşhis sayacı eklendi.

## [0.3.0-beta.9] - 2027-01-01

### Eklendi

- Öğretmen ekran yayını sırasında öğrenci bilgisayarlarının ve monitörlerinin uykuya geçmesi engelleniyor; yayın bitince normal uyku süresine dönülüyor.

### Çıkarıldı

- Ayarlar Genel ve MCP sekmelerindeki Ekran görüntüsü (KVKK) anahtarı kaldırıldı; yerel MCP ekran görüntüsü doğrudan açık.

### Düzeltildi

- H.264 yayında düşen kare sonrası video alanındaki bozulmalar IDR keyframe bekleme kapısıyla giderildi; MCP exec çıktıları 3500 karaktere kadar korunuyor.
- MCP exec izni açıkken komutlar öğretmen onayı beklemeden doğrudan çalışıyor.
- Yayın sürerken Ayarlar'dan 30 FPS / 60 FPS geçişi artık o anki yayına anında uygulanıyor.
- Kurulum sihirbazında (setup) varsayılan rol seçimi Öğrenci Bilgisayarı yapıldı.
- Ayarlar MCP sekmesinde token yalnız Göster açıldığında görünür yapıldı ve kimlik doğrulama yalnız Authorization Bearer başlığıyla sadeleştirildi.

## [0.3.0-beta.7] - 2027-01-01

### Düzeltildi

- HTTP MCP sunucusunun iç REST çağrılarında oluşan 401 yetki hatası düzeltildi.

## [0.3.0-beta.6] - 2027-01-01

### Çıkarıldı

- Bir bilgisayarı izlerken ya da kontrol ederken üstte çıkan durum şeridi kaldırıldı (görüntü kesilirse uyarı yine gösterilir).

### Düzeltildi

- Uzaktan kontrolde yönetici yetkili pencerelere (Aygıt Yöneticisi, Görev Yöneticisi vb.) tıklama ve yazma çalışıyor.
- Adı değiştirilen öğrenci bilgisayarının yeni adı öğretmen uygulamasında güncel olarak görünüyor.
- Uygulama ilk açıldığında ekranı kaplayarak (büyütülmüş) ve varsayılan olarak açık temayla başlıyor.

## [0.3.0-beta.5] - 2026-12-31

### Eklendi

- Ayarlar'a MCP sekmesi eklendi; HTTP MCP sunucusunun adresi, portu, token şifresi ve izinleri ayarlanabiliyor.
- mTLS üzerinden sabit argümanlı komut çalıştırma eklendi; MCP üzerinden açık olsa bile her komut öğretmen onayı ister.

## [0.3.0-beta.4] - 2026-12-31

### Eklendi

- Öğrenci bilgisayarı uzaktan kontrol edilirken öğretmenin panosundaki metin ve kod Ctrl+V ile doğrudan öğrenciye yapıştırılabiliyor.

### Düzeltildi

- Geniş ağlarda (örneğin /21) uyandırma paketi gerçek ağ adresine gönderiliyor ve geçici boş ağ bilgileri eski kaydı silmiyor.

## [0.3.0-beta.2] - 2026-12-31

### Düzeltildi

- Uykudan uyanan öğrenci bilgisayarı yeniden bağlanıp tekrar çevrimiçi oluyor.

### Çıkarıldı

- Ayarlar menüsünde dışarı taşan "Aktif" yazısı; süren güncelleme Güncelleme ve yedek sayfasında görünüyor.

## [0.3.0-beta.1] - 2026-12-24

### Eklendi

- Öğrencilere her boyutta dosya gönderilebiliyor; öğrenci bilgisayarları da güncellenince 200 MB'tan büyükler gider.
- Süren dosya gönderimi "Gönderimi durdur" düğmesiyle kesilebiliyor.
- Test sürümünden Kararlı sürüme, sürüm numarası küçük olsa da dönülebiliyor; öğrenci bilgisayarları da birlikte geçiyor.

### Düzeltildi

- Toplanan dosyaların klasör adı seçeneği anlaşılır oldu: bilgisayar adıyla ya da öğrenci adıyla.
- Ayarlar simgesi yenilendi.

### Çıkarıldı

- Süre düğmesi ve öğrenci ekranındaki geri sayım.
- İnternet kapatılınca kartların üstünde çıkan bildirim; durum İnternet düğmesinde yazıyor.
- Sol üstte komutun kime gideceğini yazan kutu; seçilen bilgisayarlar kartlarda ve sağ panelde görünüyor.
- Dosya gönderirken dosya başına 64 MB ve toplam 200 MB sınırı.

## [0.2.0] - 2026-12-23

### Eklendi

- Ana ekran baştan tasarlandı: komutlar üstte, sınıf ortada, seçilen bilgisayarın bilgileri sağda.
- Bilgisayar seçilmediğinde komutlar tüm sınıfa gider; kime gideceği sol üstte her zaman yazar.
- Kartlar fare tekerleğiyle ya da eksi ve artı düğmeleriyle büyütülüp küçültülüyor; Shift ile tekerlek sayfayı kaydırıyor.
- Ana ekrandaki öğrenci ekranları 3 saniyede bir yenileniyor ve daha net görünüyor.
- Sınıf, masaların gerçek yerine göre dizilebiliyor; bilgisayarlar sürüklenerek yerleştiriliyor.
- Web sayfası ya da program tüm sınıfta tek tıkla açılıyor; sık kullanılanlar listeye kaydediliyor.
- Öğrencilerin açık programları tek komutla kapatılabiliyor.
- Öğrenci ekranlarında görünen geri sayım başlatılabiliyor.
- Öğrenci bilgisayarlarının sesi topluca kapatılıp açılabiliyor.
- Kilit ekranına özel yazı eklenebiliyor; sık kullanılan yazılar ve mesajlar kaydediliyor.
- Kilit ekranı ve öğretmen mesajı yenilendi: büyük yazı, okunaklı kart ve bağlantı için ayrı düğme.
- Bilgisayarlara ad verilebiliyor, seçilenler grup olarak kaydedilip yeniden seçilebiliyor.
- Rastgele öğrenci seçiliyor ve ekranı istenirse sınıfa gösteriliyor.
- Öğrenci ekranının görüntüsü Belgeler'deki ELab Ekran Görüntüleri klasörüne kaydedilebiliyor.
- Sınıfı normale döndür komutu yayını, süreyi, kilidi, internet engelini ve sessizi birlikte kaldırıyor.
- Ctrl+K ile komut, bilgisayar ve kayıtlı öğe aranıyor; F1 bütün kısayolları gösteriyor.
- Yayın düğmesi üç seçenek sunuyor: Yayınla, Uygulamayı göster ve Ekranı göster.
- Yayın dondurulabiliyor: tepsi menüsünden ya da Ctrl+Shift+F8 ile.
- Ayarlar'a yayın seçenekleri geldi: 30 veya 60 kare ve gönderim yöntemi.
- Yayın, destekleyen bilgisayarlarda ekran kartıyla kodlanıp çözülüyor.
- Öğrenci bilgisayarları yalnız kendi öğretmeninin imzaladığı yayını gösteriyor.
- Dosyalar penceresi: sınıfa dosya gönderme, sınıftan toplama ve tek bilgisayarın klasörlerinde gezinme.
- Sınıfa gönderirken klasörler pencerede geziliyor; farklı klasörlerden seçilenler tek listede birikiyor.
- Dosya gönderirken hız, kalan süre ve her bilgisayarın sonucu görünüyor.
- Toplanan dosyaların kaydedileceği klasör, Windows'un klasör penceresinden seçiliyor.
- ELab ilk açıldığında laboratuvarın adı soruluyor; ad sonradan Ayarlar'dan değiştirilebiliyor.
- Öğrenci kurulumu, ağdaki açık laboratuvarı kendiliğinden buluyor.
- Kullanılmayan bilgisayarın kaydı ana ekrandan silinebiliyor.
- Dondurma kurulumunda D: gibi ek disklerin dondurulup dondurulmayacağı arayüzden soruluyor.
- Yapay zekâ aracının kısıtlama kaldıran işlemleri öğretmen onayı istiyor.
- Güncellemeden sonra yeni sürümün notları bir kez gösteriliyor; Ayarlar → Güncelleme ve yedek'ten yeniden açılabiliyor.
- Öğrenci güncelleme kartı, her bilgisayarın hangi aşamada olduğunu ve gerçek ilerlemeyi gösteriyor.
- Sürüm kartı sadeleşti; Güncelle düğmesi güncellemenin durumuna göre değişiyor.
- elabctl komutları sonucu bilgisayar bilgisayar yazıyor; wake --wait bilgisayarlar açılana kadar bekliyor.

### Düzeltildi

- Yayında ve uzaktan izlemede ELab'ın işlemci ve bellek kullanımı azaltıldı.
- Hareketsiz görüntüdeki yazılar öğrenci ekranında net görünüyor; uzaktan izleme penceresindeki yazılar okunuyor.
- Yanıt vermeyen bir bilgisayar, diğerlerine giden kilit, mesaj ve güç komutlarını bekletmiyor.
- Ekran kilitliyken yazılanlar arkadaki programa gitmiyor.
- Kilit ve mesajın öğrenci ekranında gerçekten göründüğü doğrulanıyor.
- Öğrenciye gönderilen mesaj, seçilen süre dolunca gerçekten kendiliğinden kapanıyor.
- Acil durum paneli tam ekran yayın sırasında da açılıyor.
- Yeni yayına alınmayan bilgisayarda eski yayın ekranda kalmıyor.
- Kaydı iptal edilen öğrencinin ekranı yayınlanıyorsa yayın duruyor.
- Bilgisayar yeniden başlayınca kartta eski ekran görüntüsü kalmıyor.
- Bilgisayarlar her zaman ad sırasıyla diziliyor; PC-2 artık PC-10'dan önce geliyor.
- "Toplayınca kilitle" seçeneğinden sonra bilgisayarlar kartta kilitli görünüyor.
- Dosya toplamaya bilgisayar ve boyut sınırı kondu.
- Uzun dosya ve site listeleri eksiksiz gidiyor, hatalar ekranda gösteriliyor.
- Engelli site listesindeki değişiklik açık bilgisayarlara hemen uygulanıyor.
- Ayarlar'daki site engeli anahtarı gerçek durumu gösteriyor; engeli eksik bilgisayarlar adıyla yazılıyor.
- Dondurma, çözme ve ödev klasörünü temizleme artık önce onay istiyor.
- Yapay zekâ aracının onay isteği, ne yapılacağını Türkçe yazıyor.
- Güncelleme indirilirken yüzde ilerliyor; Güncelle düğmesi kurulum durumunu anında gösteriyor.
- Başarısız güncellemeden sonra öğrenci ekranı güncelleme ekranında takılı kalmıyor.
- Uzaktan açma, birden çok ağ bağdaştırıcısı olan öğretmen bilgisayarında da çalışıyor.
- Uyandırılamayan bilgisayarlar adıyla bildiriliyor.
- Kaldırma kodu, süresi dolana kadar ekranda kalıyor.
- Sunucu başlatılamazsa nedeni ekranda gösteriliyor.
- Denetim kaydı, komut gönderildiğinde kaç bilgisayarın kapalı olduğunu da yazıyor.
- Yazılar büyütüldü, koyu temada düğmeler belirginleşti.
- Ayarlar her zaman Genel sekmesiyle açılıyor; teknik terimler sade Türkçeyle değiştirildi.
- Ayarlar penceresi küçük ekranda taşmıyor.

### Çıkarıldı

- Eski Dosya Gönder ve Topla ekranı; yerini Dosyalar penceresi aldı.
- Dosya toplarken dosya türü seçimi.
- elabctl show start komutunun etkisiz --low-bandwidth seçeneği.
