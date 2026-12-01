# Uzaktan Kontrol

Telefondan Windows bilgisayarı yönetmek ve oyun akışı izlemek için tek dosyalık (Rust) sunucu
ve Android uygulaması. Bağlantı Tailscale üzerinden kurulur; sunucu internete açılmaz.

## İndir

| | |
|---|---|
| Windows | [uzaktan-kontrol.exe](https://github.com/mondieuu/uzaktan-kontrol/releases/latest/download/uzaktan-kontrol.exe) |
| Android | [uzaktan-kontrol.apk](https://github.com/mondieuu/uzaktan-kontrol/releases/latest/download/uzaktan-kontrol.apk) |
| Özetler | [SHA256SUMS.txt](https://github.com/mondieuu/uzaktan-kontrol/releases/latest/download/SHA256SUMS.txt) |

İki uygulama da her açılışta bu depodaki son sürüme bakar ve yenisi varsa kendini günceller.

## Özellikler

- **Oyun akışı:** ekran GPU'dan çıkmadan donanım H.264 ile kodlanır (DXGI Desktop Duplication →
  GPU'da renk dönüşümü → Media Foundation donanım kodlayıcı), telefonda donanımla çözülür.
  120 kare/sn'ye kadar, ayarlanabilir çözünürlük ve bit hızı.
- **Ses:** bilgisayarda çalan ses kayıpsız (48 kHz stereo PCM) telefona aktarılır.
- **Uzak masaüstü:** dokunmatik yüzey / doğrudan dokunma, klavye, kısayollar, oyun modunda ham fare.
- **Terminal, dosyalar, pano, güç işlemleri.**
- **Güvenlik:** Argon2id parola, oturum çerezi, deneme sınırı, yalnızca Tailscale adresinde dinleme.

## Kurulum

1. Bilgisayara ve telefona [Tailscale](https://tailscale.com/download) kurup aynı hesapla giriş yapın.
2. Oyun akışı için Tailscale yönetim panelinde **DNS → HTTPS Certificates** ayarını açın
   (telefon tarayıcısı donanım video çözücüsüne yalnızca HTTPS'te izin verir).
3. Bilgisayarda `uzaktan-kontrol.exe --tailscale` çalıştırın, ilk açılışta parola belirleyin.
4. Telefonda APK'yi kurun ve program penceresinde yazan `https://…ts.net:8766` adresini girin.

Ayrıntılar: [OKUBENI.md](OKUBENI.md)

## Derleme

```
cargo build --release          # Windows exe (Rust + MSVC)
bash android/build.sh 1.1.0    # APK (Android SDK build-tools + JDK 17)
```

Yeni sürüm yayınlamak için `Yayinla.bat 1.2.0`: etiket gönderilince GitHub Actions exe ve APK'yi
derleyip sürüm olarak yayınlar.
