# Uzaktan Kontrol

Telefonun tarayıcısından bu bilgisayarı yönetmek için tek dosyalık (Rust) sunucu.

## Başlatma

| Dosya | Ne yapar |
|---|---|
| `Baslat.bat` | Tailscale üzerinden erişim için başlatır; yalnızca Tailscale adresinde dinler, adresi ve QR kodunu gösterir |
| `Baslat-Ag.bat` | Yerel ağ için başlatır (`http://<bilgisayar-IP>:8765`) |
| `Baslat-Tunel.bat` | Alternatif: Cloudflare hızlı tüneliyle başlatır |
| `Parola-Degistir.bat` | Parolayı belirler veya değiştirir |
| `Derle.bat` | Kaynak koddan yeniden derler |

İlk çalıştırmada en az 12 karakterlik bir parola belirlemeniz istenir. Parola yalnızca
Argon2id özeti olarak `veri\parola.hash` içinde saklanır.

## Oyun akışı ve ses

- **Oyun modu** düğmesi tam ekran ve yatay moda geçer; parmak hareketi oyunlara ham fare
  hareketi olarak gider (kamera kontrolü). Çıkmak için sol üstteki `☰ Çık`.
- **Ses** düğmesi bilgisayarda çalan sesi telefona getirir.
- Oyun akışı (donanım H.264, 120 kare/sn'ye kadar) yalnızca **HTTPS adresinde** çalışır:
  Tailscale yönetim panelinde DNS → *HTTPS Certificates* açık olmalı ve telefonda
  `https://…ts.net:8766` adresi kullanılmalıdır. `http://` adresinde uyumlu mod (JPEG) çalışır.
- Kare hızı, çözünürlük ve bit hızı **Diğer → Ekran** bölümünden ayarlanır. Mobil veride
  8–15 Mbit, aynı ağda 40–60 Mbit önerilir.
- Kısıtlar: bazı oyunların tam ekran (exclusive fullscreen) modu yakalanamaz; oyunu
  "çerçevesiz pencere" modunda çalıştırın. Sanal oyun kolu yoktur; girdi fare ve klavyedir.

## Güncellemeler

Program her açılışta GitHub'daki son sürüme bakar, yenisi varsa indirip özetini doğrular ve
kendini günceller (`--no-update` ile kapatılır). Android uygulaması da açılışta aynı denetimi
yapar; Android ilk güncellemede kurulum onayı ister.

## Telefonda kullanım

- **Ekran** — canlı görüntü. *Dokunmatik yüzey* modunda parmak imleci sürükler, dokunma = sol tık,
  uzun basma veya iki parmakla dokunma = sağ tık, iki parmakla kaydırma = tekerlek,
  çift dokunup sürükleme = sürükle-bırak. *Doğrudan dokunma* modunda dokunduğunuz yere tıklar.
  `1×/2×/3×` yakınlaştırır, `Klavye` telefon klavyesini açar.
- **Terminal** — PowerShell komutları (her komut en fazla 120 sn; `cd` kalıcıdır).
- **Dosyalar** — gezinme, indirme, yükleme, klasör oluşturma, silme (Geri Dönüşüm Kutusu'na).
- **Diğer** — monitör ve kalite seçimi, ses/medya tuşları, pano, güç işlemleri, çıkış.

Tarayıcı menüsünden "Ana ekrana ekle" ile uygulama gibi açılır.

## İnternetten erişim

1. **Tailscale (kurulu, önerilen):** telefona da Tailscale uygulamasını kurup bilgisayardaki
   hesapla giriş yapın, `Baslat.bat` ile başlatın, telefonda ekranda yazan adresi açın.
   Adres sabittir, trafik şifrelidir ve sunucu internete ya da yerel ağa açılmaz.
2. **Cloudflare hızlı tünel:** `winget install Cloudflare.cloudflared` ile kurun, `Baslat-Tunel.bat`
   ile başlatın. Hesap gerekmez ama adres her yeniden başlatmada değişir ve herkese açık bir
   adrestir; tek koruma parolanızdır.

## Sınırlar

- Kilit ekranı ve yönetici onayı (UAC) pencereleri Windows tarafından korunur; görüntülenemez
  ve kontrol edilemez. Bilgisayarı uzaktan kilitlerseniz ekranı tekrar açamazsınız.
- Yönetici olarak çalışan pencerelere girdi göndermek için programı da yönetici olarak başlatın.
- Bilgisayar uykudaysa veya kapalıysa bağlanılamaz.
- `--lan` ile düz HTTP kullanılır; güvenmediğiniz ağlarda yalnızca Tailscale veya tünel üzerinden bağlanın.
- 2 saniyede bir giriş denemesine izin verilir; 10 hatalı denemeden sonra 10 dakika kilitlenir.
