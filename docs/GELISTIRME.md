# ELab — Geliştirme, dallar ve sürüm çıkarma

Bu belge insan geliştiriciler **ve** yapay zekâ ajanları içindir. Ajanlara özel değişmez kurallar
[`AGENTS.md`](../AGENTS.md)'dedir; ikisi çelişirse `AGENTS.md` geçerlidir.

## 1. Neden bu yapı?

Okullardaki ELab'lar GitHub'daki **kararlı** sürümü kendiliğinden indirir. Yani `main`'e giren her
hatalı kod, birkaç gün içinde tüm okullardaki öğretmen ve öğrenci PC'lerine ulaşır. Bu yüzden:

- Günlük geliştirme **`dev`** dalında yapılır; `dev`'e yapılan push hiçbir okula gitmez.
- Okulda denemek için **ön sürüm** (beta) çıkarılır; bunu yalnız ELab'ında *Test* kanalı seçili lab alır.
- Denenen kod PR ile `main`'e girer, ardından **kararlı sürüm** etiketlenir ve herkese gider.

```
 feature/... ──PR──►  dev  ──────────────PR (CI yeşil)──────────►  main
                       │                                            │
              v0.3.0-beta.1 etiketi                          v0.3.0 etiketi
                       │                                            │
             GitHub ön sürüm (pre-release)                 GitHub Release (latest)
                       │                                            │
             yalnız "Test" kanalı (pilot lab)             tüm okullar ("Kararlı" kanal)
```

## 2. Dallar

| Dal | Amaç | Kural |
|---|---|---|
| `dev` | Varsayılan dal; günlük iş | Doğrudan push serbest (tek geliştirici). Her push'ta CI koşar |
| `main` | Okullara giden kararlı kod | **Korumalı:** doğrudan push yok, yalnız PR; CI (`verify`) yeşil olmalı; zorla push ve silme kapalı |
| `feature/<konu>` | İsteğe bağlı, büyük işler | `dev`'den açılır, `dev`'e PR ile döner |
| `hotfix/<konu>` | Okullardaki acil hata | `main`'den açılır, `main`'e PR → kararlı etiket → `dev`'e de birleştirilir |

## 3. Güncelleme kanalları

| Kanal | Ne alır | Kim kullanır |
|---|---|---|
| **Kararlı** (varsayılan) | Yalnız normal Release'ler (`vX.Y.Z`) | Tüm okullar |
| **Test** | Ön sürümler (`vX.Y.Z-beta.N`) + normal Release'ler | Geliştiricinin pilot labı |

- Kanal öğretmen PC'de **Ayarlar → Güncelleme ve yedek** sekmesindeki Sürüm kartından seçilir. Öğrenci PC'leri kanal seçmez; bağlı oldukları ELab'ın sürümünü alır.
- Sıralama SemVer'dir: `0.3.0-beta.1 < 0.3.0-beta.2 < 0.3.0`. Test kanalındaki lab, beta'dan aynı numaralı kararlı sürüme kendiliğinden geçer.
- Test kanalından Kararlı'ya dönülünce son kararlı sürüm, numarası küçük olsa da iner ve kurulur (`0.3.0-beta.2` → `0.2.1`); öğrenci PC'leri de öğretmenin sürümünü izler. Kararlıdan eski kararlıya, betadan eski betaya inilmez. Test kanalı yalnız daha yeni sürüm verir.
- Bu dönüşün alt sınırı `SWITCH_FLOOR`'dur (`crates/update/src/lib.rs`, şimdi `0.2.0`). Güvenlik açığı kapatan her kararlı sürümde o sürüme yükseltilir; yoksa kanal değiştirmek açığı geri getirir.
- Dönüşün bozulmaması için yeni sürümün yazdığı veri dosyalarını son kararlı sürüm okuyabilmelidir: alan eklenir, var olan alanın anlamı ya da türü değiştirilmez.
- `0.2.0` bu kuralı bilmez: öğretmen PC `0.2.0`'a dönerse öğrenci PC'leri betada kalır ve bir sonraki kararlı sürümde eşitlenir.

## 4. Sürüm numarası

- Tek kaynak: kök `Cargo.toml` → `[workspace.package] version`. `installer/ELab.iss` içindeki `MyAppVersion` aynı olmalı (CI denetler).
- Etiket sürümle **birebir** aynı olmalı: `version = "0.3.0-beta.1"` → etiket `v0.3.0-beta.1`. Uymazsa `release.yml` durur (yoksa istemci kurulumdan sonra eski sürümü bildirip sonsuz güncelleme döngüsüne girer).
- Her sürümün `CHANGELOG.md` içinde notu olmalı (§13). Yoksa CI testi ve `release.yml` durur.
- Protokol kırılırsa `proto` içindeki `PROTOCOL_VERSION` artırılır; sunucu bir önceki protokoldeki istemcileri kabul etmeye devam eder (plan §8.1).

## 5. Günlük akış

```powershell
git switch dev
git pull
# ... kod ...
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
# kullanıcı fark edecekse: CHANGELOG.md → [Yayınlanmadı]
git add <dosyalar>
git commit -m "feat(client): Kilit ekranına saat eklendi"
git push
```

CI (`ci.yml`) `dev`'e her push'ta ve her PR'da test + clippy + sürüm tutarlılığı koşturur.
Testler geliştirme PC'sinde **koşturulmaz** (kişisel PC kuralı); sonuçları GitHub Actions'ta görülür:

```powershell
gh run list --branch dev --limit 5
gh run watch
```

## 6. Okulda denemek: ön sürüm (beta)

1. `dev`'de `Cargo.toml` ve `installer/ELab.iss` sürümünü güncelle: `0.3.0-beta.1`. `CHANGELOG.md`'de `[Yayınlanmadı]` başlığını bu sürüme çevir (§13).
2. Commit + push, CI yeşil olsun.
3. Etiketle ve gönder:
   ```powershell
   git tag -a v0.3.0-beta.1 -m "v0.3.0-beta.1"
   git push origin v0.3.0-beta.1
   ```
4. `release.yml` **onay beklemeden** derler ve ön sürümü yayınlar (beta yalnız Test kanalındaki laba gider).
5. Çıkan Release **ön sürüm** olarak işaretlenir. Pilot labdaki ELab (Test kanalı) 24 saat içinde ya da **Ayarlar → Güncelleme ve yedek → Şimdi kontrol et** ile hemen indirir; üst barda "Yeniden başlat" çıkar.
6. Okul saha testi kontrol listesi: `README.md` → "Okul Saha Testi". Sorun çıkarsa düzelt → `beta.2`.

## 7. Herkese dağıtmak: kararlı sürüm

1. `dev`'de sürümü `0.3.0` yap (beta eki yok), `CHANGELOG.md`'de beta başlıklarını tek `[0.3.0]` başlığında birleştir (§13), commit + push.
2. PR aç ve birleştir:
   ```powershell
   gh pr create --base main --head dev --title "Sürüm 0.3.0" --body "Değişiklikler: ..."
   gh pr checks --watch
   gh pr merge --merge
   ```
3. `main`'i çek, etiketle:
   ```powershell
   git switch main
   git pull
   git tag -a v0.3.0 -m "v0.3.0"
   git push origin v0.3.0
   git switch dev
   ```
4. `release.yml` önce **`release-stable` onayı** bekler: GitHub → Actions → çalışma → *Review deployments* → `release-stable` → onayla. Onaydan sonra derlenir. Release "latest" olur; tüm okullar 24 saat içinde alır.

> Kararlı etiket (`vX.Y.Z`) yalnız `main`'deki bir commit'e konabilir; `release.yml` etiketlenen commit
> `origin/main` geçmişinde değilse durur. Beta etiketi her daldan konabilir.

## 8. Acil düzeltme (hotfix)

```powershell
git switch main
git pull
git switch -c hotfix/kilit-ekrani
# düzelt, sürümü 0.3.1 yap, CHANGELOG.md'ye [0.3.1] başlığını ekle
git push -u origin hotfix/kilit-ekrani
gh pr create --base main --title "Düzeltme 0.3.1" --body "..."
# birleştikten sonra:
git switch main
git pull
git tag -a v0.3.1 -m "v0.3.1"
git push origin v0.3.1
git switch dev
git merge main
git push
```

## 9. Kötü bir kararlı sürüm çıktıysa

- Kararlı kanaldaki okullar **eski sürüme inmez**; düzeltme yeni bir sürüm numarasıyla çıkar (`0.3.1`).
- Release silinmez; açıklamasına uyarı eklenir. Henüz dağılmadıysa Release taslağa çekilebilir:
  `gh release edit v0.3.0 --draft` (latest bir önceki kararlıya döner, yeni indirme durur).
- Öğrenci PC'lerinde başarısız güncelleme kendiliğinden geri alınır (plan §8.1); sunucu tarafında yeni Setup çalışmazsa eski kurulum yerinde kalır.

## 10. İmza anahtarları

- Güncelleme paketleri (`.epkg`) Ed25519 ile **yalnız GitHub Actions'ta** imzalanır.
- `release` ortamının iki secret'ı vardır: `ELAB_UPDATE_PUBKEY_HEX` (exe'lere gömülür) ve `ELAB_UPDATE_SIGNING_KEY_HEX` (imza).
- Özel anahtar hiçbir diske, sohbete veya kayda yazılmaz; yalnız `gh secret set ... --env release` ile GitHub'a girilir.
- Anahtar değişirse eski sürümler yeni paketleri reddeder: tüm PC'lere yeni `ELab-Setup.exe` bir kez elle kurulmalıdır. Bu yüzden anahtar ancak sızma şüphesinde değiştirilir.
- Yerel (`build.ps1`) derlemelerde anahtar gömülü değildir; bu derlemeler hiçbir güncellemeyi kabul etmez (fail-closed). Okullara yalnız GitHub Releases'tan indirilen kurulum kurulur.

## 11. GitHub ayarları (bir kez yapıldı)

| Ayar | Değer |
|---|---|
| Görünürlük | Herkese açık |
| Varsayılan dal | `dev` |
| `main` koruması | PR zorunlu, `verify` kontrolü zorunlu, zorla push / silme kapalı |
| Ortam `release` | İmza secret'ları burada; onay yok, yalnız `v*` etiketleri |
| Ortam `release-stable` | Secret yok; yalnız kararlı etiketlerde elle onay (repo sahibi). Beta etiketlerinde bu iş atlanır |
| Actions | `GITHUB_TOKEN` varsayılan salt okunur; `release.yml` kendi izinlerini ister |

## 12. Yapay zekâ ajanları sistemi nasıl kullanır?

Birden çok ajan (Claude Code, Codex, OpenCode, Gemini vb.) aynı repoda çalışabilir. Kurallar:

1. **Önce oku:** `AGENTS.md` (değişmezler), `plan.md` §0 (kararlar), değiştireceğin modülün kodu. Kapanmış kararlar yeniden tartışılmaz.
2. **Dal:** ajanlar yalnız `dev`'de (veya kendi `feature/<ajan>-<konu>` dalında) çalışır. `main`'e push, PR birleştirme, **etiket (tag) atma ve kararlı sürüm (`release-stable`) onayı yalnız insan** (repo sahibi) tarafından yapılır.
3. **Kişisel PC kuralı:** geliştirme PC'sinde yalnız `cargo check`, `cargo clippy`, `cargo build`, `build.ps1 -SkipTests`. `cargo test`, kurulum, servis, UWF/ağ denemesi, ELab ikililerini çalıştırma yok. Test sonucu CI'dan okunur (`gh run view --log-failed`).
4. **Doğrulama kapısı:** her teslimden önce `cargo clippy --workspace --all-targets --offline --locked -- -D warnings` → 0 hata, 0 uyarı. Kanıtı (komut + çıktı özeti) raporla.
5. **Commit:** küçük ve tek amaçlı, Conventional Commits (`feat(client): ...`, `fix(server-ui): ...`, `docs: ...`). Yalnız kendi değiştirdiğin dosyaları stage et (`git add <yol>`; `git add -A` yok). Başka bir ajanın yarım işine dokunma. Başlık ve gövde aşağıdaki "Commit mesajı" kuralına uyar. Kullanıcının fark edeceği değişiklik aynı commit'te `CHANGELOG.md`'ye de yazılır (§13).
6. **Gizli bilgi:** repo herkese açık. Kod, belge veya commit mesajına parola, token, imza anahtarı, okul adı, öğretmen/öğrenci kişisel bilgisi, iç IP adresi yazılmaz.
7. **Güncelleme yoluna dokunurken:** imza doğrulaması, sürüm geri düşürme reddi (tek istisna §3'teki Test → Kararlı dönüşü), sabit komut kümesi (pipe) ve "sahte başarı yok" kuralları zayıflatılmaz (AGENTS.md §4). Yeni bir güncelleme özelliği okulda Test kanalıyla denenmeden kararlıya alınmaz.
8. **Ortak çalışma:** aynı dosyada iki ajan aynı anda yazmaz. İşe başlamadan `git status` ve `git log -5` ile durumu gör; başkasının değiştirdiği dosyayı yeniden oku.
9. **Bitince:** ne değişti, nasıl doğrulandı, okulda neyin test edilmesi gerektiği kısa bir notla rapor edilir. İnsan beta etiketini atar ve okulda dener.

### Commit mesajı

Biçim: `<tür>(<kapsam>): <Başlık>`

1. **Emir kipi yok.** Başlık `yap`, `ekle`, `düzelt`, `gider`, `kapat` gibi bir emirle bitmez. Yapılan iş geçmiş zamanla yazılır: `eklendi`, `düzeltildi`, `kaldırıldı`, `güncellendi`.
2. **Sürüm commit'i** yalnız sürümü yazar: `chore(release): Sürüm 0.1.1-beta.6`.
3. Başlık tek başına anlaşılır: hangi özellikte neyin değiştiğini söyler. "Hatalar düzeltildi", "güncellemeler" gibi belirsiz başlık yazılmaz.
4. Başlık en çok 72 karakterdir, büyük harfle başlar, sonunda nokta olmaz, Türkçe karakterler tam yazılır.
5. Neden gerekiyorsa boş satırdan sonra 1–3 tam cümleyle gövdeye yazılır. Güvenlik düzeltmesinde saldırı ayrıntısı verilmez (repo herkese açık).

| Yanlış | Doğru |
|---|---|
| `chore(release): Sürümü 0.1.1-beta.5 yap` | `chore(release): Sürüm 0.1.1-beta.5` |
| `fix(files): Toplama sınırlarını uygula` | `fix(files): Dosya toplamaya PC ve boyut sınırı eklendi` |
| `fix(update): Başarısız güncelleme ve denetimden temiz çık` | `fix(update): Başarısız güncellemede ekranın takılı kalması düzeltildi` |
| `docs: Yayın menüsünü belgele` | `docs: Yayın menüsü belgelere eklendi` |

## 13. Sürüm notu (`CHANGELOG.md`)

ELab güncellenip yeniden açıldığında öğretmene **"ELab güncellendi"** penceresi bir kez açılır ve yeni sürümde
nelerin eklendiğini, düzeltildiğini ve çıkarıldığını gösterir. Metin `CHANGELOG.md`'den gelir; aynı metin GitHub
Release açıklaması ve Ayarlar → Güncelleme ve yedek'teki Sürüm kartı olur. Başka bir yere sürüm notu yazılmaz.

```markdown
## [Yayınlanmadı]

### Eklendi

- Dosya gönderirken kalan süre görünüyor.

## [0.3.0-beta.1] - 2027-01-15

### Düzeltildi

- Yayını durdurunca ELab kapanmıyor.
```

**Her değişiklikte**

1. Değişikliği yapan kişi ya da ajan, notu **aynı commit'te** `[Yayınlanmadı]` altına yazar.
2. Yalnız üç bölüm vardır; boş bölüm yazılmaz:

   | Bölüm | Ne yazılır |
   |---|---|
   | `### Eklendi` | Yeni özellik, yeni seçenek, eskisinden farklı çalışan davranış |
   | `### Düzeltildi` | Giderilen hata, hızlanma, okunurluk |
   | `### Çıkarıldı` | Kaldırılan ekran, seçenek, komut |

3. Not öğretmene yazılır: ekranda ne göreceğini söyler. Dosya, işlev, crate adı ve İngilizce terim geçmez.
4. Her madde tek kısa cümledir (en çok 160 karakter) ve düz metindir: kod işareti, kalın yazı, bağlantı kullanılmaz.
5. Öğretmenin fark etmeyeceği iş (test, CI, belge, iç düzenleme) yazılmaz.
6. Güvenlik düzeltmesinde saldırının nasıl yapıldığı yazılmaz; okul, kişi ve iç IP bilgisi geçmez.

**Sürüm çıkarken**

1. `## [Yayınlanmadı]` başlığı `## [<sürüm>] - YYYY-AA-GG` olur, üstüne boş bir `## [Yayınlanmadı]` açılır. Bu değişiklik `chore(release)` commit'ine girer.
2. Kararlı sürümde o sürümün beta başlıkları tek `## [X.Y.Z]` başlığında birleştirilir. Yalnız betada ortaya çıkıp betada düzelen hatalar silinir; okullar onları hiç görmedi.
3. En yeni sürüm en üstte durur. Yayınlanmış sürümün notu sonradan değiştirilmez.

**Denetim:** `this_version_has_release_notes` testi biçim hatasında ya da sürümün notu yoksa CI'ı durdurur.
`release.yml` aynı dosyadan `epkg notes` ile Release metnini üretir; not yoksa sürüm yayınlanmaz.

| Yanlış | Doğru |
|---|---|
| `file_manager.rs refactor edildi` | (yazılmaz) |
| `Hatalar düzeltildi` | `Yayını durdurunca ELab kapanmıyor.` |
| `Thumb interval 15 sn → 3 sn` | `Ana ekrandaki öğrenci ekranları 3 saniyede bir yenileniyor.` |
