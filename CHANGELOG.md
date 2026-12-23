# Sürüm notları

ELab güncellenip yeniden açıldığında öğretmene bu notlar gösterilir; GitHub Release metni de buradan çıkar.
Yazım kuralları: [docs/GELISTIRME.md](docs/GELISTIRME.md) → "Sürüm notu".

## [Yayınlanmadı]

## [0.1.1-beta.11] - 2026-12-23

### Eklendi

- Ana ekranda fare tekerleği kartları büyütüp küçültüyor; Shift ile tekerlek sayfayı kaydırıyor.
- Kartlar geniş pencerede eskisinin iki katından fazla büyütülebiliyor.

## [0.1.1-beta.10] - 2026-12-23

### Düzeltildi

- Ana ekrandaki eksi ve artı düğmeleri her basışta kartların boyutunu değiştiriyor; "Sığdır" çıkınca yerleri kaymıyor.

## [0.1.1-beta.9] - 2026-12-23

### Eklendi

- Ana ekran baştan tasarlandı: komutlar üstte, sınıf ortada, seçilen bilgisayarın bilgileri sağda.
- Bilgisayar seçilmediğinde komutlar tüm sınıfa gider; kime gideceği sol üstte her zaman yazar.
- Sınıf, masaların gerçek yerine göre dizilebiliyor; bilgisayarlar sürüklenerek yerleştiriliyor.
- Web sayfası ya da program tüm sınıfta tek tıkla açılıyor; sık kullanılanlar listeye kaydediliyor.
- Öğrencilerin açık programları tek komutla kapatılabiliyor.
- Öğrenci ekranlarında görünen geri sayım başlatılabiliyor.
- Öğrenci bilgisayarlarının sesi topluca kapatılıp açılabiliyor.
- Kilit ekranına özel yazı eklenebiliyor; sık kullanılan yazılar ve mesajlar kaydediliyor.
- Bilgisayarlara ad verilebiliyor, seçilenler grup olarak kaydedilip yeniden seçilebiliyor.
- Rastgele öğrenci seçiliyor ve ekranı istenirse sınıfa gösteriliyor.
- Öğrenci ekranının görüntüsü Belgeler'deki ELab Ekran Görüntüleri klasörüne kaydedilebiliyor.
- Ctrl+K ile komut, bilgisayar ve kayıtlı öğe aranıyor; F1 bütün kısayolları gösteriyor.
- Sınıfı normale döndür komutu yayını, süreyi, kilidi, internet engelini ve sessizi birlikte kaldırıyor.
- Kullanılmayan bilgisayarın kaydı ana ekrandan silinebiliyor.
- ELab ilk açıldığında laboratuvarın adı soruluyor; ad kaydedilince kayıt kodu görünüyor.
- Laboratuvarın adı Ayarlar'dan değiştirilebiliyor.
- Kilit ekranı ve öğretmen mesajı yenilendi: büyük yazı, okunaklı kart ve bağlantı için ayrı düğme.

### Düzeltildi

- Bilgisayarlar her zaman ad sırasıyla diziliyor; PC-2 artık PC-10'dan önce geliyor.
- Kaldırma kodu, süresi dolana kadar ekranda kalıyor.
- Yazılar büyütüldü, koyu temada düğmeler belirginleşti.
- Ayarlar'daki teknik terimler sade Türkçeyle değiştirildi.
- Ayarlar her zaman Genel sekmesiyle açılıyor.
- Ayarlar'daki site engeli anahtarı üstteki düğmeyle aynı durumu gösteriyor; engeli eksik bilgisayarlar adıyla yazılıyor.
- Dosyalar ve Ayarlar pencereleri küçük ekranda taşmıyor.
- Dondurma, çözme ve ödev klasörünü temizleme artık önce onay istiyor.
- Yapay zekâ aracının onay isteği, ne yapılacağını Türkçe yazıyor.
- Öğrenciye gönderilen mesaj, seçilen süre dolunca gerçekten kendiliğinden kapanıyor.

## [0.1.1-beta.8] - 2026-12-23

### Eklendi

- Güncellemeden sonra yeni sürümün notları bir kez gösteriliyor; Ayarlar → Bakım'dan yeniden açılabiliyor.
- Dosyalar penceresi üç sekmeye ayrıldı: Sınıfa gönder, Sınıftan topla ve Tek bilgisayar.
- Sınıfa gönderirken klasörler pencerede geziliyor; farklı klasörlerden seçilenler tek listede birikiyor.
- Dosya gönderirken hız, kalan süre ve her bilgisayarın sonucu görünüyor.
- Toplanan dosyaların kaydedileceği klasör, Windows'un klasör penceresinden seçiliyor.
- Öğrenci güncelleme kartı, her bilgisayarın hangi aşamada olduğunu ve gerçek ilerlemeyi gösteriyor.
- Ana ekrandaki öğrenci ekranları 3 saniyede bir yenileniyor ve daha net görünüyor.
- elabctl komutları sonucu bilgisayar bilgisayar yazıyor; wake --wait bilgisayarlar açılana kadar bekliyor.

### Düzeltildi

- Yayında ve uzaktan izlemede ELab'ın işlemci ve bellek kullanımı azaltıldı.
- Kilitleme, mesaj ve güç komutları, yanıt vermeyen bir bilgisayar yüzünden artık gecikmiyor.
- Ekran kilitliyken yazılanlar arkadaki programa gitmiyor.
- Acil durum paneli tam ekran yayın sırasında da açılıyor.
- Bilgisayar yeniden başlayınca kartta eski ekran görüntüsü kalmıyor.
- "Toplayınca kilitle" seçeneğinden sonra bilgisayarlar kartta kilitli görünüyor.
- Başarısızlara yeniden gönderirken bir bilgisayarın hatası diğerlerini durdurmuyor.
- Uyandırılamayan bilgisayarlar adıyla bildiriliyor.
- Denetim kaydı, komut gönderildiğinde kaç bilgisayarın kapalı olduğunu da yazıyor.
- Dosyalar penceresinin kenarlığı açık temada da görünüyor.

### Çıkarıldı

- Dosya toplarken dosya türü seçimi.
- elabctl show start komutunun etkisiz --low-bandwidth seçeneği.

## [0.1.1-beta.7] - 2026-12-22

### Eklendi

- Dosyalar penceresi: sınıfa dosya gönderme, sınıftan toplama ve tek bilgisayarın klasörlerinde gezinme.

### Düzeltildi

- Dosya seçeneklerinde iki kez görünen etiketler düzeltildi.

### Çıkarıldı

- Eski Dosya Gönder ve Topla ekranı; yerini Dosyalar penceresi aldı.

## [0.1.1-beta.6] - 2026-12-22

### Eklendi

- Dondurma kurulumunda D: gibi ek disklerin dondurulup dondurulmayacağı arayüzden soruluyor.
- Yapay zekâ aracının kısıtlama kaldıran işlemleri öğretmen onayı istiyor.
- Öğrenci bilgisayarları yalnız kendi öğretmeninin imzaladığı yayını gösteriyor.

### Düzeltildi

- Yanıt vermeyen bir bilgisayar diğerlerine giden komutları bekletmiyor.
- Engelli site listesindeki değişiklik açık bilgisayarlara hemen uygulanıyor.
- Yeni yayına alınmayan bilgisayarda eski yayın ekranda kalmıyor.
- Kilit ve mesajın öğrenci ekranında gerçekten göründüğü doğrulanıyor.
- Başarısız güncellemeden sonra öğrenci ekranı güncelleme ekranında takılı kalmıyor.
- Dosya toplamaya bilgisayar ve boyut sınırı kondu.

## [0.1.1-beta.5] - 2026-12-22

### Eklendi

- Yayın düğmesi üç seçenek sunuyor: Yayınla, Uygulamayı göster ve Ekranı göster.
- Yayın dondurulabiliyor: tepsi menüsünden ya da Ctrl+Shift+F8 ile.

### Düzeltildi

- Güncelleme indirilirken yüzde artık ilerliyor.
- Yayını durdurunca ELab kapanmıyor.
- Donuk ve hareketsiz görüntüdeki yazılar öğrenci ekranında net görünüyor.
- Uzaktan izleme penceresindeki yazılar okunuyor.

## [0.1.1-beta.4] - 2026-12-22

### Düzeltildi

- Ekran kartı yayını kodlayamazsa yayın işlemciyle sürüyor.
- Kaydı iptal edilen öğrencinin ekranı yayınlanıyorsa yayın duruyor.
- Uzun dosya ve site listeleri eksiksiz gidiyor, hatalar ekranda gösteriliyor.

## [0.1.1-beta.3] - 2026-12-21

### Eklendi

- Ayarlar'a yayın seçenekleri geldi: 30 veya 60 kare ve gönderim yöntemi.
- Yayın, destekleyen bilgisayarlarda ekran kartıyla kodlanıp çözülüyor.

### Düzeltildi

- Güncelle düğmesi indirme ve kurulum durumunu anında gösteriyor.

## [0.1.1-beta.2] - 2026-12-21

### Eklendi

- Sürüm kartı sadeleşti; Güncelle düğmesi güncellemenin durumuna göre değişiyor.

## [0.1.1-beta.1] - 2026-12-21

### Eklendi

- Öğrenci kurulumu, ağdaki açık laboratuvarı kendiliğinden buluyor.

### Düzeltildi

- Uzaktan açma, birden çok ağ bağdaştırıcısı olan öğretmen bilgisayarında da çalışıyor.
- Sunucu başlatılamazsa nedeni ekranda gösteriliyor.
