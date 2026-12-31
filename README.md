<a id="top"></a>
# Duydaş

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/logo-dark.svg">
  <img src="docs/images/logo-light.svg" alt="Duydaş" width="96" height="96">
</picture>

Open-source community chat and voice for the desktop, written in Rust. Early development.

[![CI](https://github.com/IACBI/duydas/actions/workflows/ci.yml/badge.svg)](https://github.com/IACBI/duydas/actions/workflows/ci.yml)
[![CodeQL](https://github.com/IACBI/duydas/actions/workflows/codeql.yml/badge.svg)](https://github.com/IACBI/duydas/actions/workflows/codeql.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**Read this in:** [English](#english) · [Türkçe](#turkce)

---
<a id="english"></a>
## English

### Overview

![Duydaş on Windows: the channels on the left, the messages of one of them on the right](docs/images/app-en.png)

Duydaş is a desktop app for community chat and voice, with a server that you host yourself. It aims for a fast start, little memory, the same behavior on Windows, macOS and Linux, and privacy as a requirement rather than a setting.

The project is in **Phase 4 (voice beta)**. You can host a server and chat with others in its channels, by text and in calls. Calls are new and have not been tried on the internet between real homes yet. There are no releases yet, so you build both the app and the server from source.

The platform, rendering, text and UI layers are written in this repository, without third-party crates ([ADR 0021](docs/adr/0021-in-house-implementation.md)). Only three libraries come from outside, as source code kept in the repository: the Opus codec, Mbed TLS for cryptography, and the part of libsodium that hashes passwords on the server. See [the components](docs/components.md) and [the architecture](docs/architecture.md). The reasons behind the decisions are in the [decision records](docs/adr/README.md).

Still planned ([roadmap](docs/architecture.md#roadmap)): end-to-end encrypted direct messages, and signed releases with verified updates.

### Features

**Messages**

- Channels with their history; new messages arrive as they are written.
- The app opens with the last messages even without a network, and sends what you wrote once the connection is back.
- Replies, reactions with one of twelve emoji, and deleting your own messages.
- Up to ten files per message, chosen in the system's dialog or dropped on the window. PNG pictures are shown in the conversation.
- Search in one channel or all of yours, also in Turkish and Japanese.
- Notices of new messages while you are in another window, with names and text, only a count, or turned off. On macOS there is only the number at the Dock icon so far.

**Calls**

- Each channel can have a call. You see who is there before you join, and who speaks once you are in.
- Mute yourself, choose your microphone and speakers, and set a volume for each person that only you hear.
- Push-to-talk, also while you use another program.
- Noise suppression and echo cancellation.
- Calls also work in networks that block UDP. Voice is encrypted between each app and the server; the server itself could listen.

**Communities and moderation**

- Those whose role allows it make channels, add people to them and invite others with a code.
- Roles that say who may do what. Administrators make and change them.
- Those whose role allows it can delete others' messages, remove or ban people, and read the record of who did what.

**Account and security**

- Sign in or make an account on a server. The session is kept in your system's store for secrets.
- Two-step sign-in with an authenticator app (set up with a QR code), and recovery codes.
- Changing the password signs out all your other devices.
- The messages kept on your device are encrypted, and signing out makes them unreadable.

**Look and languages**

- A quiet main screen in one of [five themes](docs/adr/0129-themes.md), each light and dark, which follow the system or your own choice. One of them has high contrast.
- Icons, a colored disc with a first letter for each person, smooth scrolling, a logo that moves and a moving background on the sign-in screen. [Motion stops](docs/adr/0123-the-logo-moves.md) on a battery and where the system asks for less of it, and you can turn it off.
- English, Turkish and Japanese, with dates, numbers and casing to match (`istanbul` → `İSTANBUL`).
- Enter does not send while you are composing with an input method, so it can confirm Japanese input. This is [still to be tested](docs/adr/0015-spike-text-and-ime.md) with real input methods.

![Six of the ten looks: Amber, Sea, Forest, Lavender twice, and High contrast](docs/images/themes.png)

**Accessibility**

- [Screen reader support](docs/adr/0042-accessibility.md) on Windows, macOS and Linux (Narrator, NVDA, VoiceOver, Orca): reading headings, controls and the message history, writing, sending and changing the language. It has been tested through UI Automation, NSAccessibility and AT-SPI, not yet by listening with a screen reader.

**Speed and size**

- On Windows 11 the first frame came 37 ms after launch in December 2026 (median of 11 runs on a quiet computer), the app uses 8 MB of private memory before anyone signs in, and its executable is 3.7 MB ([measurements](docs/performance.md)).

### Requirements

- Stable Rust, selected by `rust-toolchain.toml`. The minimum supported version is 1.98.
- A C compiler, for the Opus codec, Mbed TLS and libsodium: Visual Studio's C++ build tools on Windows (Rust's MSVC toolchain needs them anyway), the Xcode Command Line Tools on macOS, or gcc or clang on Linux.
- For the app: Windows 10 version 1703 or later, macOS 11 or later, or a Linux desktop with Wayland or X11. It draws on the CPU, so it needs no graphics driver.
- For the server: PostgreSQL 15 or later and a certificate. [Self-hosting](docs/self-hosting.md) has the details.

### Installation

There are no releases yet. Build from source:

```sh
git clone https://github.com/IACBI/duydas.git
cd duydas
cargo build --release                      # the app
cargo build --release -p duydas-server     # the server
```

### Usage

Start the app:

```sh
cargo run --release
```

It needs a server to sign in to: one that you or someone you know runs. To run your own, follow [Self-hosting](docs/self-hosting.md). The first account is made on the server's command line; after that, those whose role allows it make channels and invite people in the app.

### Configuration

The app's settings page has the language, notifications, the theme, animations, the logo, the microphone and speakers, how you talk in calls, and your account. The server reads its settings from the environment or from a file; they are listed in [Self-hosting](docs/self-hosting.md#settings).

### Contributing

Contributions and translations are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md); translators should read [docs/i18n-guide.md](docs/i18n-guide.md). Report security issues privately as described in [SECURITY.md](SECURITY.md). Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

### License

Licensed under the [Apache License 2.0](LICENSE). Unicode data in `crates/duydas-text` is used under the Unicode License v3; see [NOTICE](NOTICE). Created by 𝓐.𝓒.𝓑.

[⬆ Back to top](#top)

---
<a id="turkce"></a>
## Türkçe

### Genel Bakış

![Windows'ta Duydaş: solda kanallar, sağda bir kanalın mesajları](docs/images/app-tr.png)

Duydaş, topluluklar için yazılı ve sesli sohbet sunan bir masaüstü uygulaması; sunucusunu kendiniz barındırırsınız. Hızlı açılmasını, az bellek kullanmasını ve Windows, macOS ile Linux'ta aynı şekilde çalışmasını hedefliyoruz. Gizlilik bizim için bir ayar değil, tasarım gereksinimi.

Proje şu an **4. aşamada (sesli sohbetin beta sürümü)**. Kendi sunucunuzu kurup kanallarında başkalarıyla yazışabilir, sesli görüşebilirsiniz. Sesli görüşme yeni; internet üzerinden, gerçek ev bağlantıları arasında henüz denenmedi. Yayımlanmış bir sürüm olmadığı için uygulamayı da sunucuyu da kaynak koddan derlemeniz gerekiyor.

Platform, çizim, metin ve arayüz katmanları bu depoda, üçüncü taraf crate kullanmadan yazılıyor ([ADR 0021](docs/adr/0021-in-house-implementation.md)). Dışarıdan yalnızca üç kütüphane geliyor ve kaynak koduyla depoda duruyor: Opus ses kodeği, kriptografi için Mbed TLS ve libsodium'un sunucuda parolaları özetleyen bölümü. Ayrıntılar İngilizce [bileşenler](docs/components.md) ve [mimari](docs/architecture.md) belgelerinde; kararların gerekçeleri de [karar kayıtlarında](docs/adr/README.md).

Henüz yapılmamış, planlanan işler ([yol haritası](docs/architecture.md#roadmap)): uçtan uca şifreli özel mesajlar, imzalı sürümler ve doğrulanan güncellemeler.

### Özellikler

**Mesajlar**

- Kanallar ve geçmişleri; yeni mesajlar yazıldığı anda gelir.
- Uygulama, ağ olmasa da son mesajlarla açılır; yazdıklarınızı bağlantı gelince gönderir.
- Mesajı yanıtlayabilir, on iki emojiden biriyle tepki verebilir, kendi mesajlarınızı silebilirsiniz.
- Bir mesaja en çok on dosya ekleyebilirsiniz; sistemin penceresinden seçin ya da uygulamanın üzerine bırakın. PNG resimler sohbetin içinde görünür.
- Tek bir kanalda ya da bütün kanallarınızda arama yapabilirsiniz; Türkçe ve Japoncada da çalışır.
- Başka bir penceredeyken yeni mesajlar bildirilir. Bildirimde ad ve metin ya da yalnızca mesaj sayısı görünebilir, isterseniz kapatırsınız. macOS'ta şimdilik yalnızca Dock simgesindeki sayı var.

**Sesli görüşme**

- Her kanalın bir görüşmesi olabilir. Katılmadan önce kimlerin orada olduğunu, içerideyken kimin konuştuğunu görürsünüz.
- Mikrofonunuzu kapatabilir, mikrofon ve hoparlör seçebilir, herkesin sesini yalnızca kendiniz için ayrı ayrı ayarlayabilirsiniz.
- Bas-konuş, başka bir programdayken de çalışır.
- Gürültü bastırma ve yankı giderme.
- UDP'yi engelleyen ağlarda da görüşebilirsiniz. Ses, uygulama ile sunucu arasında şifreli; sunucunun kendisi ise dinleyebilir.

**Topluluk ve moderasyon**

- Rolü izin verenler kanal açar, kanala üye ekler ve davet kodu oluşturur.
- Kimin ne yapabileceğini roller belirler. Rolleri yöneticiler oluşturup değiştirir.
- Rolü izin verenler başkalarının mesajlarını silebilir, kişileri çıkarabilir ya da yasaklayabilir ve kimin ne yaptığının kaydını okuyabilir.

**Hesap ve güvenlik**

- Bir sunucuya giriş yapar ya da orada hesap açarsınız. Oturum, işletim sisteminizin parola deposunda saklanır.
- Doğrulama uygulamasıyla iki adımlı giriş (QR kodla kurulur) ve kurtarma kodları.
- Parolanızı değiştirince diğer bütün cihazlarınızın oturumu kapanır.
- Cihazınızda tutulan mesajlar şifrelidir; oturumu kapattığınızda artık okunamaz.

**Görünüm ve diller**

- Yalın bir ana ekran ve [beş tema](docs/adr/0129-themes.md). Her temanın açık ve koyu hâli var; seçimi sistem ayarına bırakabilir ya da kendiniz yapabilirsiniz. Temalardan biri yüksek karşıtlıklı.
- Simgeler, herkes için baş harfli renkli bir daire, yumuşak kaydırma, hareket eden bir logo ve giriş ekranında hareketli bir arka plan. Pil kullanılırken ve sistem daha az hareket istediğinde [hareket durur](docs/adr/0123-the-logo-moves.md); animasyonları tümüyle de kapatabilirsiniz.
- İngilizce, Türkçe ve Japonca; tarihler, sayılar ve büyük harfe çevirme de dile göre (`istanbul` → `İSTANBUL`).
- IME ile yazarken Enter mesajı göndermez, böylece Japonca girişi Enter ile onaylayabilirsiniz. [Gerçek giriş yöntemleriyle henüz denenmedi](docs/adr/0015-spike-text-and-ime.md).

![On görünümden altısı: Kehribar, Deniz, Orman, iki kez Lavanta ve Yüksek karşıtlık](docs/images/themes.png)

**Erişilebilirlik**

- Windows, macOS ve Linux'ta [ekran okuyucu desteği](docs/adr/0042-accessibility.md) (Narrator, NVDA, VoiceOver, Orca): başlıkları, denetimleri ve mesaj geçmişini okuyabilir, mesaj yazıp gönderebilir, dili değiştirebilirsiniz. UI Automation, NSAccessibility ve AT-SPI üzerinden test edildi; bir ekran okuyucuyu dinleyerek henüz denenmedi.

**Hız ve boyut**

- Windows 11'de ilk kare, Aralık 2026'da uygulama başlatıldıktan 37 ms sonra ekrana geldi (sakin bir bilgisayarda 11 çalıştırmanın ortancası). Giriş yapılmadan önce uygulama 8 MB özel bellek kullanıyor, çalıştırılabilir dosyası 3,7 MB ([ölçümler](docs/performance.md)).

### Gereksinimler

- Rust'ın stable kanalı; `rust-toolchain.toml` bunu seçer. Desteklenen en düşük sürüm 1.98.
- Opus kodeği, Mbed TLS ve libsodium için bir C derleyicisi: Windows'ta Visual Studio'nun C++ derleme araçları (Rust'ın MSVC araç zinciri bunları zaten istiyor), macOS'te Xcode Command Line Tools, Linux'ta gcc ya da clang.
- Uygulama için: Windows 10 sürüm 1703 veya sonrası, macOS 11 veya sonrası ya da Wayland veya X11 kullanan bir Linux masaüstü. Çizimi işlemci yaptığından ekran kartı sürücüsü gerekmez.
- Sunucu için: PostgreSQL 15 veya sonrası ve bir sertifika. Ayrıntılar [kurulum rehberinde](docs/self-hosting.md).

### Kurulum

Henüz yayımlanmış bir sürüm yok. Kaynaktan derleyin:

```sh
git clone https://github.com/IACBI/duydas.git
cd duydas
cargo build --release                      # the app
cargo build --release -p duydas-server     # the server
```

### Kullanım

Uygulamayı başlatın:

```sh
cargo run --release
```

Giriş yapabilmek için kendinizin ya da bir tanıdığınızın işlettiği bir sunucu gerekir. Kendi sunucunuzu kurmak için [kurulum rehberini](docs/self-hosting.md) izleyin. İlk hesap sunucunun komut satırından açılır; sonrasında rolü izin verenler uygulamadan kanal açıp yeni kişiler davet eder.

### Yapılandırma

Uygulamanın ayarlar sayfasında dil, bildirimler, tema, animasyonlar, logo, mikrofon ve hoparlör, görüşmede nasıl konuşacağınız ve hesabınız bulunur. Sunucu ayarlarını ortam değişkenlerinden ya da bir dosyadan okur; hepsi [kurulum rehberinde](docs/self-hosting.md#settings) listeli.

### Katkı

Katkılara ve çevirilere açığız. Başlamak için [katkı rehberine](CONTRIBUTING.md), çeviri için [yerelleştirme rehberine](docs/i18n-guide.md) bakın. Güvenlik açıklarını [güvenlik politikasında](SECURITY.md) anlatılan özel kanaldan bildirin. Katılan herkes [davranış kurallarına](CODE_OF_CONDUCT.md) uyar.

### Lisans

[Apache Lisansı 2.0](LICENSE) ile lisanslanmıştır. `crates/duydas-text` içindeki Unicode verisi Unicode License v3 ile kullanılıyor; ayrıntılar [NOTICE](NOTICE) dosyasında. Projenin kurucusu 𝓐.𝓒.𝓑.

[⬆ Başa Dön](#top)
