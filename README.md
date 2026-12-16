# GitHub Manager

Android için Rust ile yazılmış, tamamen yerel (native) bir GitHub yöneticisi. WebView, JavaScript veya Kotlin/Java arayüz kodu yoktur: arayüz `egui`/`eframe` ile OpenGL ES üzerinde, tüm GitHub işlemleri Rust içinden HTTPS ile çalışır. Yalnızca pano, bildirim ve ön plan servisi için küçük bir Java köprüsü vardır.

## Özellikler

- **GitHub hesabı ile giriş**
  - OAuth **Device Flow** (şifre uygulamaya girilmez, onay tarayıcıda verilir)
  - Alternatif olarak kişisel erişim token'ı (PAT) ile giriş
- **Repo yönetimi**
  - Hesabındaki repoları listeleme, arama ve Public/Private filtresi
  - Yönetici olduğun repoları seçip **toplu silme** (geri alınamaz; `SIL` yazılarak onaylanır)
- **Geliştirme reposundan public repoya yayınlama**
  - Kaynak (private development) repo ve hedef (public) repo seçimi
  - Kaynak ve hedef dal adları
  - Uygulamadan girilen **commit başlığı ve açıklaması**
  - Yayın öncesi **değişiklik önizlemesi** (ekleme / değişiklik / silme / aynı kalan)
  - Kaynak daldaki tüm dosyaların hedef repoya **tek commit** olarak kopyalanması
  - Hedef repoda olup kaynakta olmayan dosyalar silinir; hedef repo kaynakla birebir eşitlenir
  - Hedef dal yoksa, hedefin varsayılan dalından yeni dal oluşturulur
  - Commit bağlantısını tarayıcıda açma
  - Yayınlama arka planda çalışır: uygulamadan çıksan bile ön plan servisi işlemi sürdürür
  - İlerleme ve sonuç Android bildirimlerinde gösterilir; bildirime dokununca uygulama açılır
- **Güvenlik**
  - Hedef repo **public** olmalıdır; private repo hedef olarak seçilemez
  - Silme işlemi ayrı bir onay penceresi ve `SIL` yazımı ister
  - Token yalnızca uygulamanın özel alanında saklanır (Android `SharedPreferences`, `MODE_PRIVATE`); çıkışta silinir
  - Token hiçbir zaman loglanmaz

## Ekran görüntüsü / APK

GitHub Actions her `main` push'unda, pull request'te ve manuel çalıştırmada imzalı release APK üretir:

1. GitHub'da **Actions → Android APK → son çalışma** sayfasını aç.
2. **Artifacts** bölümünden `GitHubManager-APK-<run_number>` dosyasını indir.
3. APK'yı Android 8.0 (API 26) veya üzeri bir cihaza kur.

APK yalnızca `arm64-v8a` (64-bit) içerir.

## Giriş için OAuth uygulaması

Device Flow için bir GitHub OAuth App Client ID gerekir. Client ID gizli değildir; uygulamaya gömülebilir veya giriş ekranına yapıştırılabilir.

1. GitHub → **Settings → Developer settings → OAuth Apps → New OAuth App**.
2. Herhangi bir isim ve homepage URL gir (callback URL Device Flow için kullanılmaz).
3. **Enable Device Flow** seçeneğini işaretle ve uygulamayı oluştur.
4. **Client ID**'yi kopyala.
5. İki seçenekten birini kullan:
   - **Uygulamaya göm:** Repoda **Settings → Secrets and variables → Actions → Variables → New repository variable** ile `GITHUB_CLIENT_ID` değişkenini ekle. Sonraki APK derlemesinde Client ID uygulamaya gömülür.
   - **Uygulamada gir:** APK'yı açıp giriş ekranındaki *OAuth App Client ID* alanına yapıştır.

Alternatif olarak giriş ekranından **PAT** ile giriş yapabilirsin. Classic token için izinler: `repo`, `delete_repo`, `read:user`. Fine-grained token'lar repo silmeyi desteklemeyebilir; bu durumda silme hatası açıkça gösterilir.

Uygulama şu OAuth izinlerini ister: `repo delete_repo read:user`.

## Kullanım

### Toplu silme

1. **Repolar** sekmesinde repoları yenile.
2. Silmek istediğin repoları işaretle. Yalnızca `admin` yetkin olan repolar seçilebilir.
3. **Seçilen repoları sil** → onay penceresinde `SIL` yaz → **Kalıcı olarak sil**.
4. Sonuçlar **Toplu Sil** sekmesinde başarılı/başarısız olarak listelenir.

### Geliştirmeden public'e yayınlama

1. **Senkronize** sekmesinde kaynak (geliştirme) ve hedef (public) repoları seç. Hedef listede yalnızca public repolar seçilebilir.
2. Kaynak ve hedef dal adlarını kontrol et.
3. Commit başlığını (zorunlu) ve açıklamayı (isteğe bağlı) gir.
4. İstersen **Değişiklikleri önizle** ile ne değişeceğini gör.
5. **Commit'le ve public repoya gönder** → onay penceresinde **Yayınla**.

Yayınlama, GitHub Git Data API ile çalışır:

1. Kaynak dalın commit'i ve tüm dosya ağacı okunur.
2. Hedef dalın ağacıyla karşılaştırılır; yalnızca eklenen/değişen dosyaların blob'ları hedef repoya yüklenir.
3. Kaynak ağacından sıfırdan yeni bir tree oluşturulur (hedefteki fazla dosyalar bu sayede kalkar).
4. Başlık + açıklama ile yeni bir commit yazılır.
5. Hedef dal hızlı ileri sarılır (`force: false`); dal yoksa oluşturulur. Bu sırada dal başka biri tarafından değiştirilirse işlem güvenli biçimde hata verir.

Cihazda klonlama gerekmez; tüm işlem GitHub API üzerinden yapılır.

Yayın başladığında Android bir ön plan servisi başlatır. Uygulama arka plana geçse veya ekran kapansa bile işlem sürer. Bildirimde dosya ilerlemesi güncellenir; işlem bitince başarılı ya da başarısız sonuç ayrı bir bildirimle gösterilir. Bildirime dokunmak uygulamayı açar. İlk yayında Android bildirim izni isteyebilir.

Android'de panodan yapıştırmak için bir metin alanına yaklaşık yarım saniye basılı tutun; alan odaklandığında sistem panosundaki metin imleç konumuna yapıştırılır. Ayrı bir yapıştırma düğmesi yoktur.

## Sınırlar

- Hedef repo public olmalıdır.
- Kaynak veya hedef ağaç listesi GitHub API tarafından `truncated` dönerse (çok büyük repolar) eksik kopya oluşmaması için işlem durdurulur.
- GitHub API tek blob için 100 MB sınırı koyar; uygulama 95 MB üzerindeki dosyalarda hata verir.
- Dal koruma kuralları (required review, branch protection) doğrudan ref güncellemesini engellerse GitHub hatası gösterilir.
- Büyük repolarda her değişen dosya 2 API isteği kullanır; saatlik GitHub API limiti aşımı hata olarak gösterilir.
- Yalnızca `github.com` desteklenir (GitHub Enterprise Server yok).

## GitHub Actions ile APK derleme ve imzalama

İş akışı: [`.github/workflows/android-apk.yml`](.github/workflows/android-apk.yml)

- Her çalıştırmada Rust, Android SDK, Build-Tools 36.0.0 ve NDK 29.0.14206865 kurulur.
- `cargo apk2 build --release --target aarch64-linux-android` ile imzalı release APK üretilir.
- APK, `apksigner verify` ve `aapt2 dump badging` ile doğrulanır; ardından artifact olarak yüklenir.

### İmzalama anahtarları (önerilen)

Depoda yalnızca geliştirme/test için kullanılan, herkese açık bir `android/keystore/dev.keystore` vardır (şifre: `githubmanager-dev`). Bu anahtarla imzalanan APK'yı mağazada yayınlamayın.

Kendi production anahtarınla imzalamak için:

```bash
keytool -genkeypair -v -keystore release.keystore -storetype PKCS12 \
  -storepass "GUCLU_BIR_SIFRE" -alias githubmanager \
  -keyalg RSA -keysize 4096 -validity 10000
base64 -w0 release.keystore > release.keystore.b64
```

Sonra GitHub deposunda **Settings → Secrets and variables → Actions → Secrets** altına iki secret ekle:

| Secret | Değer |
| --- | --- |
| `ANDROID_KEYSTORE_BASE64` | `release.keystore.b64` dosyasının içeriği |
| `ANDROID_KEYSTORE_PASSWORD` | Keystore şifresi |

Notlar:

- `cargo-apk2` apksigner'ı yalnızca keystore şifresiyle çağırır. Bu yüzden **anahtar şifresi ile keystore şifresi aynı olmalı** ve keystore'da tek anahtar bulunmalı (PKCS12'de varsayılan davranış).
- Secret tanımlıysa iş akışı onu kullanır. Tanımlı değilse geliştirme keystore'una düşer ve çalışma günlüğüne uyarı yazar.
- Production anahtarını yedekle. Aynı paket adıyla güncelleme yükleyebilmek için aynı anahtar gerekir.

## Yerel geliştirme

Gereksinimler: Rust (stable, en az 1.85), Android SDK + NDK (yalnızca APK için).

```bash
# Masaüstünde arayüzü çalıştırma (aynı Rust kodu)
cargo run --manifest-path desktop/Cargo.toml

# Kontroller
cargo check
cargo test --lib
```

Android derlemesi:

```bash
rustup target add aarch64-linux-android
cargo install cargo-apk2 --version 1.6.0
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_ROOT="$ANDROID_HOME/ndk/29.0.14206865"
export CARGO_APK_RELEASE_KEYSTORE="$PWD/android/keystore/dev.keystore"
export CARGO_APK_RELEASE_KEYSTORE_PASSWORD="githubmanager-dev"
cargo apk2 build --release --target aarch64-linux-android
```

APK çıktısı: `target/release/apk/GitHubManager.apk`.

## Proje yapısı

| Dosya | Görev |
| --- | --- |
| `src/app.rs` | egui arayüzü: giriş, repolar, senkronizasyon, toplu silme, modaller |
| `src/github.rs` | GitHub REST istemcisi, OAuth Device Flow, veri tipleri |
| `src/sync.rs` | Ağaç karşılaştırma, blob/tree/commit/ref işlemleriyle yayınlama |
| `src/platform/android.rs` | JNI: tarayıcı açma, pano, bildirim, özel `SharedPreferences` ile durum saklama |
| `src/platform/desktop.rs` | Masaüstü geliştirme karşılıkları |
| `android/java/` | Pano, bildirim ve ön plan servisi için küçük Java köprüsü (arayüz yok) |
| `src/lib.rs`, `desktop/` | Android (`android_main`) ve masaüstü giriş noktası |
| `android/res/` | Uygulama simgeleri |
| `.github/workflows/android-apk.yml` | İmzalı APK derleme iş akışı |

## Lisans

MIT — bkz. [LICENSE](LICENSE).
